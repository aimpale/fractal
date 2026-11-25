//! One bounded run of the real Codex -> official dsh -> same-thread Codex path.
//!
//! The owner process holds the OS lease and DB writer.  The Codex app-server is a
//! host-owned child with one dynamic tool.  The dsh worker is a separate
//! host-owned child whose native loop/auth remain its own.  The result return is
//! a separate event reflex gated on confirmed primary idle/no permission and
//! current continuation rights.

use crate::authority::Owner;
use crate::codex::{self, CodexConfig, CodexEvent, CodexSession};
use crate::dsh::{self, DshCollected, DshConfig, DshEvent, DshWorker};
use crate::evidence::{EventDraft, bound_result, truncate_utf8};
use crate::ids::{new_id, now_ms, sha256_hex};
use crate::model::*;
use crate::scheduler;
use crate::store::ControlError;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// One exact addressed recipient row for a worker result. Pure so the
/// production path and the tests share one rule: the recipient is the frozen
/// addressed primary and its bound thread, never the focused tab, a fresh
/// thread, or a title match.
pub(crate) fn addressed_recipient(
    primary: &AddressedPrimary,
    binding: Option<&NativeBinding>,
    work: &Work,
    revision: &Revision,
    grant: &Grant,
) -> Option<AddressedRecipient> {
    let binding = binding?;
    if primary.logical_session_id.trim().is_empty()
        || primary.native_thread_id.trim().is_empty()
        || binding.connection_id.trim().is_empty()
        || binding.thread_id != primary.native_thread_id
    {
        return None;
    }
    Some(AddressedRecipient {
        recipient_id: primary.logical_session_id.clone(),
        logical_session_id: primary.logical_session_id.clone(),
        target_connection: binding.connection_id.clone(),
        target_thread: binding.thread_id.clone(),
        recipient_work_id: work.id.clone(),
        recipient_revision: revision.revision,
        grant_id: grant.id.clone(),
        continuation: grant.continuation,
        visibility: delivery_visibility::RESULT.into(),
    })
}

#[derive(Clone, Debug)]
pub struct RuntimeConfig {
    pub codex: CodexConfig,
    pub dsh: DshConfig,
    pub timeout: Duration,
    pub primary_extra: String,
    pub expected_tokens: Vec<String>,
    pub proof_dir: PathBuf,
    /// General non-invoice work path.  The old synthetic invoice proof path is
    /// selected only when this is false.
    pub general: bool,
    /// Selected logical primary. None keeps the private Codex harness.
    pub addressed: Option<AddressedPrimary>,
    /// Trusted host Stop request.  This is a native attempt stop, not a revoke:
    /// it never revokes the work or grant and never authorizes an automatic
    /// retry of a possibly-sent effect.
    pub stop: Option<Arc<AtomicBool>>,
}

/// Distinguishes a host Stop observation from a revocation.  The variants
/// describe only facts already observed when the request is first seen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StopDisposition {
    NotRequested,
    BeforeAttempt,
    AttemptNotStarted,
    WorkerLive,
    WorkerFinished,
    ReturnPossiblySent,
}

fn classify_stop(
    requested: bool,
    attempt_present: bool,
    worker_started: bool,
    worker_finalized: bool,
    possibly_sent_return: bool,
) -> StopDisposition {
    if !requested {
        return StopDisposition::NotRequested;
    }
    if possibly_sent_return {
        return StopDisposition::ReturnPossiblySent;
    }
    if !attempt_present {
        return StopDisposition::BeforeAttempt;
    }
    if !worker_started {
        return StopDisposition::AttemptNotStarted;
    }
    if !worker_finalized {
        return StopDisposition::WorkerLive;
    }
    StopDisposition::WorkerFinished
}

/// A direct general outcome is only the completed initial primary turn with no
/// delegation attempt and no return effect.  A model-invented or rejected tool
/// call is not a direct outcome even when no assignment was created.
fn is_direct_initial_outcome(
    general: bool,
    initial_status: Option<&str>,
    tool_call_seen: bool,
    assignment_present: bool,
    other_return_effect_present: bool,
) -> bool {
    general
        && initial_status == Some("completed")
        && !tool_call_seen
        && !assignment_present
        && !other_return_effect_present
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WorkerEnd {
    /// The worker's stdout closed and its process exit was observed.
    Natural,
    /// The bounded run deadline fired.
    Timeout,
    /// The owner is shutting down and terminates its own worker.
    OwnerStop,
    /// A recorded revoke stopped the worker; native cancellation remains separate.
    Revoked,
}

#[derive(Debug)]
pub enum RuntimeError {
    Preflight(String),
}

impl std::fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Preflight(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for RuntimeError {}

struct RunState {
    binding: Option<NativeBinding>,
    connection_id: Option<String>,
    init_response: Option<Value>,
    initial_turn: Option<String>,
    initial_response_turn: Option<String>,
    initial_done: bool,
    initial_status: Option<String>,
    active_turn: Option<String>,
    thread_idle: bool,
    thread_status: String,
    active_flags: Vec<String>,
    idle_after_terminal: bool,
    idle_query_confirmed: bool,
    idle_probe_id: Option<i64>,
    idle_probe_at: Option<Instant>,
    pending_permission: bool,
    turn_texts: BTreeMap<String, String>,
    assignment_id: Option<String>,
    attempt_id: Option<String>,
    task: Option<String>,
    tool_call_seen_ms: Option<i64>,
    assignment_ack_ms: Option<i64>,
    worker_started: bool,
    worker: Option<DshWorker>,
    worker_collected: DshCollected,
    worker_finalized: bool,
    worker_exit_code: Option<i32>,
    worker_started_at: Option<Instant>,
    worker_exit_seen: Option<Instant>,
    result_id: Option<String>,
    notification_id: Option<String>,
    return_request_id: Option<i64>,
    return_requested_at: Option<Instant>,
    return_turn: Option<String>,
    return_response_turn: Option<String>,
    notification_accepted: bool,
    notification_observed: bool,
    continuation_id: Option<String>,
    continuation_done: bool,
    delivered_while_idle: bool,
    revoked: bool,
    stop_requested: bool,
    stop_disposition: Option<StopDisposition>,
    fatal: Option<String>,
    diagnostics: Vec<String>,
    denials: Vec<String>,
    permission_denied_events: usize,
    kill_primary_requested: bool,
}

pub struct Runtime<'a> {
    owner: &'a mut Owner,
    work: Work,
    revision: Revision,
    grant: Grant,
    config: RuntimeConfig,
    codex: Option<CodexSession>,
    state: RunState,
    started: Instant,
    returned_unknown: bool,
}

impl<'a> Runtime<'a> {
    pub fn new(
        owner: &'a mut Owner,
        work_id: &str,
        config: RuntimeConfig,
    ) -> Result<Self, RuntimeError> {
        let work = owner
            .store()
            .load_work(work_id)
            .map_err(|e| RuntimeError::Preflight(e.to_string()))?
            .ok_or_else(|| RuntimeError::Preflight(format!("unknown work {work_id}")))?;
        let revision = owner
            .store()
            .load_current_revision(work_id)
            .map_err(|e| RuntimeError::Preflight(e.to_string()))?
            .ok_or_else(|| RuntimeError::Preflight("work has no revision".into()))?;
        let grant = owner
            .store()
            .load_grant_for_revision(work_id, revision.revision)
            .map_err(|e| RuntimeError::Preflight(e.to_string()))?
            .ok_or_else(|| RuntimeError::Preflight("work has no grant".into()))?;
        if work.revoked_at_ms.is_some() {
            return Err(RuntimeError::Preflight("work is revoked".into()));
        }
        if revision.state != revision_state::OPEN {
            return Err(RuntimeError::Preflight(format!(
                "revision {} is {}",
                revision.revision, revision.state
            )));
        }
        if grant.revoked_at_ms.is_some() {
            return Err(RuntimeError::Preflight("grant is revoked".into()));
        }
        crate::scope::admit(owner.home(), &grant.execution_policy, &config.codex.cwd, &config.dsh.cwd)
            .map_err(RuntimeError::Preflight)?;
        let allowed_root = crate::scope::canonical_directory(Path::new(&grant.execution_policy.project_root))
            .map_err(RuntimeError::Preflight)?;
        for dir in &config.dsh.additional_dirs {
            let dir = crate::scope::canonical_directory(dir).map_err(RuntimeError::Preflight)?;
            if dir != allowed_root && !dir.starts_with(&allowed_root) {
                return Err(RuntimeError::Preflight(
                    "additional writable root is outside the frozen project grant".into(),
                ));
            }
        }
        if grant.destination != "dsh" || grant.execution_policy.filesystem != FilesystemRights::WorkspaceWrite {
            return Err(RuntimeError::Preflight("unsupported_native_worker_rights; no native process launched".into()));
        }
        let frozen_route = owner.store().events_for_work(work_id, 256)
            .map_err(|error| RuntimeError::Preflight(error.to_string()))?
            .into_iter().find_map(|event| {
                if event.kind != "config.route" || event.producer != "control/cli" || !event.observed { return None; }
                let refs: Value = serde_json::from_str(&event.refs_json).ok()?;
                if refs.get("grant_id").and_then(Value::as_str) != Some(grant.id.as_str()) { return None; }
                serde_json::from_str::<Value>(&event.payload_json).ok()
            });
        let frozen_addressed = frozen_route.as_ref().and_then(|route| route.get("logical_session_id")).and_then(Value::as_str).is_some_and(|value| !value.is_empty());
        match (&config.addressed, frozen_route.as_ref()) {
            (Some(primary), Some(route)) if frozen_addressed => {
                if route.get("logical_session_id").and_then(Value::as_str) != Some(primary.logical_session_id.as_str())
                    || route.get("native_thread_id").and_then(Value::as_str) != Some(primary.native_thread_id.as_str())
                    || route.get("primary").and_then(Value::as_str) != Some(primary.provider.as_str())
                    || route.get("producer").and_then(Value::as_str) != Some(primary.producer.as_str())
                    || !(route.get("session_trust").and_then(Value::as_bool) == Some(true)
                        || route.get("explicit_authorization").and_then(Value::as_bool) == Some(true)) {
                    return Err(RuntimeError::Preflight("addressed runtime does not match the frozen authorized primary; no process".into()));
                }
            }
            (Some(_), _) => return Err(RuntimeError::Preflight("addressed runtime has no frozen authorized primary; no process".into())),
            (None, _) if frozen_addressed || grant.scope.starts_with("addressed-return-v1:") =>
                return Err(RuntimeError::Preflight("addressed grant cannot be routed into a fresh private primary; no process".into())),
            _ => {}
        }
        if config.addressed.is_some() {
            let addressed = config.addressed.as_ref().unwrap();
            if config.dsh.permission_mode != "workspace-write" || config.dsh.approval_policy != "never" {
                return Err(RuntimeError::Preflight("native_policy_does_not_match_scoped_grant".into()));
            }
            if addressed.provider != "codex" || addressed.logical_session_id.trim().is_empty() || addressed.native_thread_id.trim().is_empty() {
                return Err(RuntimeError::Preflight("addressed return requires the selected Codex thread; no fresh thread and no process".into()));
            }
        } else if config.dsh.permission_mode != "workspace-write" || config.dsh.approval_policy != "never" || config.codex.sandbox != "read-only" {
            return Err(RuntimeError::Preflight("native_policy_does_not_match_scoped_grant".into()));
        }
        if config.timeout.is_zero() || Instant::now().checked_add(config.timeout).is_none() || config.primary_extra.len() > 16 * 1024 {
            return Err(RuntimeError::Preflight("unsupported_runtime_limits".into()));
        }
        if owner.store().has_primary_intent(work_id, revision.revision).map_err(|e| RuntimeError::Preflight(e.to_string()))? {
            return Err(RuntimeError::Preflight("existing_primary_intent; inspect or explicit new revision required".into()));
        }
        if config.addressed.is_none() {
            config.codex.validate().map_err(RuntimeError::Preflight)?;
        }
        config.dsh.validate().map_err(RuntimeError::Preflight)?;
        Ok(Self {
            owner,
            work,
            revision,
            grant,
            config,
            codex: None,
            state: RunState {
                binding: None,
                connection_id: None,
                init_response: None,
                initial_turn: None,
                initial_response_turn: None,
                initial_done: false,
                initial_status: None,
                active_turn: None,
                thread_idle: false,
                thread_status: "unknown".into(),
                active_flags: Vec::new(),
                idle_after_terminal: false,
                idle_query_confirmed: false,
                idle_probe_id: None,
                idle_probe_at: None,
                pending_permission: false,
                turn_texts: BTreeMap::new(),
                assignment_id: None,
                attempt_id: None,
                task: None,
                tool_call_seen_ms: None,
                assignment_ack_ms: None,
                worker_started: false,
                worker: None,
                worker_collected: DshCollected::default(),
                worker_finalized: false,
                worker_exit_code: None,
                worker_started_at: None,
                worker_exit_seen: None,
                result_id: None,
                notification_id: None,
                return_request_id: None,
                return_requested_at: None,
                return_turn: None,
                return_response_turn: None,
                notification_accepted: false,
                notification_observed: false,
                continuation_id: None,
                continuation_done: false,
                delivered_while_idle: false,
                revoked: false,
                stop_requested: false,
                stop_disposition: None,
                fatal: None,
                diagnostics: Vec::new(),
                denials: Vec::new(),
                permission_denied_events: 0,
                kill_primary_requested: false,
            },
            started: Instant::now(),
            returned_unknown: false,
        })
    }

    pub fn run(mut self) -> RunOutcome {
        if self.config.addressed.is_some() {
            return self.run_addressed();
        }
        // A trusted Stop already present before launch prevents every new
        // native effect.  It is recorded in the same distinct stop shape as a
        // stop observed inside the bounded event loop.
        if self.host_stop_requested() {
            self.handle_stop();
            return self.finish();
        }
        if let Err(e) = self.spawn_and_bind() {
            let _ = self.owner.store_mut().insert_event(EventDraft::host(
                &self.work.id,
                "primary.launch.failed",
                "control/owner",
                codex::ADAPTER_VERSION,
                json!({"work_id": self.work.id, "revision": self.revision.revision}),
                json!({"reason": e, "automatic_retry": false}),
            ));
            self.state.fatal = Some(e);
        }
        if self.state.fatal.is_none() {
            if self.check_stop() {
                return self.finish();
            }
            if let Err(e) = self.start_initial_turn() {
                let _ = self.owner.store_mut().insert_event(EventDraft::host(
                    &self.work.id,
                    "primary.turn.unknown",
                    "control/owner",
                    codex::ADAPTER_VERSION,
                    json!({"work_id": self.work.id, "revision": self.revision.revision}),
                    json!({"reason": e, "possibly_sent": true, "automatic_retry": false}),
                ));
                self.state.fatal = Some(e);
            }
        }
        if self.state.fatal.is_none() {
            self.event_loop();
        }
        self.finish()
    }

    /// Worker-only run. The selected Codex thread is recorded as the return
    /// target and is not started here. The host sends the later turn.
    fn run_addressed(mut self) -> RunOutcome {
        if self.host_stop_requested() {
            self.handle_stop();
            return self.finish();
        }
        let addressed = match self.config.addressed.clone() {
            Some(value) => value,
            None => {
                self.state.fatal = Some("addressed run has no primary".into());
                return self.finish();
            }
        };
        if let Err(error) = self.bind_existing_primary(&addressed) {
            self.state.fatal = Some(error);
            return self.finish();
        }
        if let Err(error) = self.accept_host_delegation() {
            self.state.fatal = Some(error);
            return self.finish();
        }
        if self.state.assignment_id.is_some() && !self.state.worker_finalized {
            self.spawn_worker_if_needed();
        }
        let deadline = self.started + self.config.timeout;
        while Instant::now() < deadline {
            if self.check_stop() || self.state.fatal.is_some() { break; }
            self.check_revoke();
            if self.state.revoked || self.state.fatal.is_some() { break; }
            self.poll_addressed_worker();
            if self.state.worker_finalized { break; }
            std::thread::sleep(Duration::from_millis(15));
        }
        if Instant::now() >= deadline && !self.state.worker_finalized {
            self.timeout_finalize();
        }
        self.finish()
    }

    fn bind_existing_primary(&mut self, addressed: &AddressedPrimary) -> Result<(), String> {
        self.owner.apply_revoke_markers().map_err(|e| format!("revoke marker read failed before binding; no process: {e}"))?;
        let binding = NativeBinding {
            id: new_id("bind"),
            work_id: self.work.id.clone(),
            revision: self.revision.revision,
            adapter: codex::ADAPTER.into(),
            adapter_version: codex::ADAPTER_VERSION.into(),
            connection_id: format!("logical:{}", addressed.logical_session_id),
            thread_id: addressed.native_thread_id.clone(),
            model_reported: None,
            effort_reported: None,
            cwd: self.config.dsh.cwd.display().to_string(),
            created_at_ms: now_ms(),
        };
        self.owner.store_mut().insert_binding(&binding).map_err(|e| format!("cannot record the existing primary thread: {e}"))?;
        self.state.binding = Some(binding);
        self.diag("recorded the selected Codex thread as the return target; no second Codex process");
        Ok(())
    }

    fn accept_host_delegation(&mut self) -> Result<(), String> {
        let binding = self.state.binding.clone().ok_or("missing primary binding")?;
        let task = self.grant.allowed_task.clone();
        let bound = crate::ids::BoundTask { task: task.clone() };
        let call = ToolCall {
            connection_id: binding.connection_id.clone(),
            thread_id: binding.thread_id.clone(),
            turn_id: "host-delegation".into(),
            call_id: format!("host-delegate-{}", self.work.id),
            tool: "fractal_delegate".into(),
            payload: bound.value(),
            payload_hash: bound.hash(),
            task,
        };
        let route = json!({
            "kind": "addressed-return-v1",
            "worker": "dsh",
            "logical_session": binding.connection_id,
            "native_thread": binding.thread_id,
            "fresh_thread": false,
        });
        let epoch = self.owner.epoch();
        match self.owner.store_mut().accept_assignment(&call, &binding, epoch, &route, dsh::ADAPTER_VERSION) {
            Ok(AcceptOutcome::Accepted { assignment, attempt, .. }) => {
                self.state.assignment_id = Some(assignment.id);
                self.state.attempt_id = Some(attempt.id);
                self.state.task = Some(self.grant.allowed_task.clone());
                self.state.assignment_ack_ms = Some(self.started.elapsed().as_millis().min(2_000) as i64);
                Ok(())
            }
            Ok(AcceptOutcome::Existing { assignment, .. }) => {
                self.state.assignment_id = Some(assignment.id.clone());
                if let Ok(Some(attempt)) = self.owner.store().attempt_for_assignment(&assignment.id) {
                    self.state.attempt_id = Some(attempt.id.clone());
                    if attempt.state != attempt_state::PRESEND {
                        self.state.worker_finalized = true;
                        self.diag("existing assignment reused; no second worker effect");
                    }
                }
                self.state.task = Some(self.grant.allowed_task.clone());
                Ok(())
            }
            Ok(AcceptOutcome::Rejected { code, message, .. }) => Err(format!("{code}: {message}")),
            Ok(AcceptOutcome::Conflict { message }) => Err(message),
            Err(error) => Err(error.to_string()),
        }
    }

    fn poll_addressed_worker(&mut self) {
        let mut end = None;
        if let Some(worker) = self.state.worker.as_mut() {
            for _ in 0..16 {
                let Some(event) = worker.next_event(Duration::from_millis(2)) else { break; };
                let eof = matches!(event, DshEvent::Eof);
                let fault = matches!(event, DshEvent::TransportFault(_));
                self.state.worker_collected.observe(event);
                if eof || fault {
                    end = Some(if fault { WorkerEnd::OwnerStop } else { WorkerEnd::Natural });
                    break;
                }
            }
        }
        if let (Some(attempt_id), Some(session_id)) = (
            self.state.attempt_id.clone(),
            self.state.worker_collected.session_id.clone(),
        ) {
            let _ = self.owner.store_mut().set_attempt_session(&attempt_id, &session_id);
        }
        if let Some(end) = end {
            self.finalize_worker(end);
            return;
        }
        let exited = self.state.worker.as_mut().and_then(|worker| worker.try_wait()).is_some();
        if exited && self.state.worker_exit_seen.is_none() {
            self.state.worker_exit_seen = Some(Instant::now());
        }
        if self.state.worker_exit_seen.is_some()
            && self.state.worker.is_some()
            && self.state.worker_exit_seen.map(|at| at.elapsed() > Duration::from_secs(2)).unwrap_or(false)
        {
            self.finalize_worker(WorkerEnd::Natural);
        }
    }

    fn check_effect(&mut self) -> Result<(), String> {
        self.owner.apply_revoke_markers().map_err(|e| e.to_string())?;
        let work = self.owner.store().load_work(&self.work.id).map_err(|e| e.to_string())?.ok_or("work_unavailable")?;
        let revision = self.owner.store().load_current_revision(&self.work.id).map_err(|e| e.to_string())?.ok_or("revision_unavailable")?;
        let grant = self.owner.store().load_grant(&self.grant.id).map_err(|e| e.to_string())?.ok_or("grant_unavailable")?;
        if work.revoked_at_ms.is_some() || revision.revision != self.revision.revision || revision.state != revision_state::OPEN
            || grant.revoked_at_ms.is_some() || grant.execution_policy != self.grant.execution_policy {
            return Err("current_authority_denied".into());
        }
        if self.started.elapsed() >= self.config.timeout { return Err("run_budget_elapsed".into()); }
        crate::scope::admit(self.owner.home(), &grant.execution_policy, &self.config.codex.cwd, &self.config.dsh.cwd)
    }

    fn diag(&mut self, text: impl Into<String>) {
        let text = text.into();
        if !self.state.diagnostics.iter().any(|d| d == &text) {
            self.state.diagnostics.push(truncate_utf8(&text, 1024));
        }
    }

    fn spawn_and_bind(&mut self) -> Result<(), String> {
        self.owner
            .apply_revoke_markers()
            .map_err(|e| format!("revoke marker check failed: {e}"))?;
        self.check_effect()?;
        let connection_id = new_id("conn");
        let epoch = self.owner.epoch();
        self.owner.store_mut().begin_primary_intent(&self.work.id, self.revision.revision, epoch, &connection_id).map_err(|e| e.to_string())?;
        let launch_id = new_id("launch");
        self.owner
            .store_mut()
            .insert_event(EventDraft::host(
                &self.work.id,
                "primary.launch.presend",
                "control/owner",
                codex::ADAPTER_VERSION,
                json!({
                    "work_id": self.work.id,
                    "revision": self.revision.revision,
                    "launch_id": launch_id,
                    "native_connection": connection_id,
                }),
                json!({
                    "possibly_sent": true,
                    "automatic_retry": false,
                    "note": "connection/initialize/thread setup; the model turn has its own presend marker"
                }),
            ))
            .map_err(|e| format!("cannot commit primary launch marker: {e}"))?;
        let session = CodexSession::spawn(&self.config.codex, &connection_id)
            .map_err(|e| format!("Codex spawn failed: {e}"))?;
        let connection = NativeConnection {
            id: connection_id.clone(),
            adapter: codex::ADAPTER.to_string(),
            pid: session.pid(),
            cli_version: None,
            home_reported: None,
            thread_id: None,
            status: "running".to_string(),
            started_at_ms: now_ms(),
            ended_at_ms: None,
        };
        let epoch = self.owner.epoch();
        if let Err(e) = self
            .owner
            .store_mut()
            .record_native_connection(&connection, epoch)
        {
            let mut session = session;
            session.kill();
            return Err(format!("cannot record native connection: {e}"));
        }
        self.state.connection_id = Some(connection_id.clone());
        let spawned_pid = session.pid();
        self.codex = Some(session);
        self.owner
            .store_mut()
            .insert_event(EventDraft::host(
                &self.work.id,
                "primary.launch.started",
                "control/owner",
                codex::ADAPTER_VERSION,
                json!({
                    "work_id": self.work.id,
                    "revision": self.revision.revision,
                    "launch_id": launch_id,
                    "native_connection": connection_id,
                }),
                json!({"pid": spawned_pid}),
            ))
            .map_err(|e| e.to_string())?;
        self.owner
            .store_mut()
            .insert_event(EventDraft::host(
                &self.work.id,
                "native.connection.started",
                "control/owner",
                codex::ADAPTER_VERSION,
                json!({
                    "work_id": self.work.id,
                    "revision": self.revision.revision,
                    "native_connection": connection_id,
                }),
                json!({"adapter": codex::ADAPTER, "pid": self.codex.as_ref().map(|c| c.pid())}),
            ))
            .map_err(|e| e.to_string())?;

        self.check_effect()?;
        self.owner.store_mut().primary_phase(&self.work.id, self.revision.revision, "setup", "presend").map_err(|e| e.to_string())?;
        // initialize
        let init_id = self
            .codex
            .as_mut()
            .ok_or("no Codex session")?
            .send_request("initialize", CodexSession::initialize_params(env!("CARGO_PKG_VERSION")))
            .map_err(|e| format!("initialize write failed: {e}"))?;
        let init_result = self.wait_response(init_id, Duration::from_secs(20), "initialize")?;
        self.state.init_response = Some(init_result.clone());
        if let Some(session) = self.codex.as_mut() {
            session.reported_home = init_result
                .get("codexHome")
                .and_then(Value::as_str)
                .map(str::to_string);
            session.cli_version = init_result
                .get("userAgent")
                .and_then(Value::as_str)
                .map(str::to_string);
            session
                .send_notification("initialized", None)
                .map_err(|e| format!("initialized notification failed: {e}"))?;
        }

        self.check_effect()?;
        self.owner.store_mut().primary_phase(&self.work.id, self.revision.revision, "session", "presend").map_err(|e| e.to_string())?;
        let thread_id = self
            .codex
            .as_mut()
            .ok_or("no Codex session")?
            .send_request("thread/start", CodexSession::thread_start_params(&self.config.codex))
            .map_err(|e| format!("thread/start write failed: {e}"))?;
        let result = self.wait_response(thread_id, Duration::from_secs(30), "thread/start")?;
        let thread = result.get("thread").cloned().unwrap_or(Value::Null);
        let native_thread = thread
            .get("id")
            .and_then(Value::as_str)
            .ok_or("thread/start returned no thread id")?
            .to_string();
        let model_reported = result
            .get("model")
            .and_then(Value::as_str)
            .map(str::to_string);
        let effort_reported = result
            .get("reasoningEffort")
            .and_then(Value::as_str)
            .map(str::to_string);
        let cli_version = thread
            .get("cliVersion")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| self.codex.as_ref().and_then(|c| c.cli_version.clone()));
        let home_reported = self
            .codex
            .as_ref()
            .and_then(|c| c.reported_home.clone());
        let binding = NativeBinding {
            id: new_id("bind"),
            work_id: self.work.id.clone(),
            revision: self.revision.revision,
            adapter: codex::ADAPTER.to_string(),
            adapter_version: cli_version
                .clone()
                .unwrap_or_else(|| "unknown".to_string()),
            connection_id: connection_id.clone(),
            thread_id: native_thread.clone(),
            model_reported: model_reported.clone(),
            effort_reported: effort_reported.clone(),
            cwd: self.config.codex.cwd.display().to_string(),
            created_at_ms: now_ms(),
        };
        self.owner
            .store_mut()
            .insert_binding(&binding)
            .map_err(|e| format!("cannot persist binding: {e}"))?;
        self.owner
            .store_mut()
            .update_native_connection(
                &connection_id,
                Some(&native_thread),
                cli_version.as_deref(),
                home_reported.as_deref(),
                "running",
            )
            .map_err(|e| format!("cannot update native connection: {e}"))?;
        if let (Some(requested), Some(reported)) =
            (self.config.codex.effort.as_deref(), effort_reported.as_deref())
        {
            if requested != reported {
                self.diag(format!(
                    "requested effort {requested:?} differs from thread/start reported {reported:?}; effort is applied per turn, not silently substituted"
                ));
            }
        }
        self.state.binding = Some(binding);
        self.state.thread_idle = thread
            .get("status")
            .and_then(|s| s.get("type"))
            .and_then(Value::as_str)
            == Some("idle");
        self.state.thread_status = thread
            .get("status")
            .and_then(|s| s.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        self.diag(format!(
            "Codex thread bound: connection={connection_id} thread={native_thread} model_reported={:?} effort_reported={:?}",
            model_reported, effort_reported
        ));
        Ok(())
    }

    fn start_initial_turn(&mut self) -> Result<(), String> {
        self.check_effect()?;
        self.owner.store_mut().primary_phase(&self.work.id, self.revision.revision, "input", "presend").map_err(|e| e.to_string())?;
        self.owner
            .apply_revoke_markers()
            .map_err(|e| format!("revoke marker check failed: {e}"))?;
        let binding = self
            .state
            .binding
            .clone()
            .ok_or("no binding before initial turn")?;
        // The host-provided extra text is the only additional criteria for the
        // general prompt; the runtime adds no synthetic expected-token oracle.
        let spec = if self.config.general {
            codex::general_task_spec(&self.grant.allowed_task, &self.config.primary_extra)
        } else {
            codex::task_spec(&self.grant.allowed_task, &self.config.primary_extra)
        };
        let prompt_hash = sha256_hex(spec.as_bytes());
        self.owner
            .store_mut()
            .insert_event(EventDraft::host(
                &self.work.id,
                "primary.turn.presend",
                "control/owner",
                &binding.adapter_version,
                json!({
                    "work_id": self.work.id,
                    "revision": self.revision.revision,
                    "binding_id": binding.id,
                    "native_connection": binding.connection_id,
                    "native_thread": binding.thread_id,
                }),
                json!({
                    "prompt_sha256": prompt_hash,
                    "prompt_bytes": spec.len(),
                    "possibly_sent": true,
                    "automatic_retry": false
                }),
            ))
            .map_err(|e| format!("cannot commit primary presend marker: {e}"))?;
        let id = self
            .codex
            .as_mut()
            .ok_or("no Codex session")?
            .send_request(
                "turn/start",
                CodexSession::turn_text(
                    &binding.thread_id,
                    &spec,
                    self.config.codex.effort.as_deref(),
                ),
            )
            .map_err(|e| format!("primary turn/start write failed (Unknown; no retry): {e}"))?;
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut response_turn: Option<String> = None;
        let mut started_turn: Option<String> = None;
        while Instant::now() < deadline {
            let Some(event) = self
                .codex
                .as_mut()
                .and_then(|c| c.next_event(Duration::from_millis(50)))
            else {
                continue;
            };
            match event {
                CodexEvent::Response { id: rid, result, error } if rid.as_i64() == Some(id) => {
                    if let Some(error) = error {
                        return Err(format!(
                            "primary turn/start rejected: {}",
                            error_message(&error)
                        ));
                    }
                    let result = result.unwrap_or(Value::Null);
                    response_turn = result
                        .get("turn")
                        .and_then(|t| t.get("id"))
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    if response_turn.is_some() && started_turn.is_some() {
                        break;
                    }
                }
                CodexEvent::TurnStarted { thread_id, turn_id } => {
                    if thread_id == binding.thread_id {
                        started_turn = Some(turn_id.clone());
                        self.on_turn_started(&turn_id);
                        if response_turn.is_some() {
                            break;
                        }
                    }
                }
                other => {
                    if let Err(e) = self.handle_codex_background(other) {
                        return Err(e);
                    }
                }
            }
        }
        let turn = match (response_turn.clone(), started_turn) {
            (Some(response), Some(started)) => {
                if response != started {
                    self.diag(format!(
                        "turn/start response id {response} differs from turn/started id {started}; treating as Unknown"
                    ));
                    return Err("turn/start response/notification mismatch; no retry".into());
                }
                started
            }
            (Some(response), None) => {
                self.diag(format!(
                    "turn/start accepted id {response} but turn/started was not observed; treating as Unknown"
                ));
                return Err("primary turn start not confirmed; no retry".into());
            }
            (None, Some(started)) => {
                self.diag(format!(
                    "turn/started id {started} observed without response id; native receipt is partial"
                ));
                started
            }
            (None, None) => {
                return Err("primary turn/start was not confirmed; no retry".into());
            }
        };
        self.state.initial_turn = Some(turn.clone());
        self.state.initial_response_turn = response_turn;
        self.owner
            .store_mut()
            .insert_event(EventDraft::host(
                &self.work.id,
                "primary.turn.started",
                "control/owner",
                &binding.adapter_version,
                json!({
                    "work_id": self.work.id,
                    "revision": self.revision.revision,
                    "binding_id": binding.id,
                    "native_thread": binding.thread_id,
                    "native_turn": turn,
                }),
                json!({"prompt_sha256": prompt_hash, "response_and_notification_agree": true}),
            ))
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn event_loop(&mut self) {
        let deadline = self.started + self.config.timeout;
        let mut last_revoke_check = Instant::now();
        let mut deferred_note: Option<String> = None;
        while Instant::now() < deadline {
            if last_revoke_check.elapsed() >= Duration::from_millis(100) {
                last_revoke_check = Instant::now();
                self.check_revoke();
            }
            if self.state.revoked {
                self.diag("work revoked; no new effects; native cancellation is separate");
                break;
            }
            if self.check_stop() {
                break;
            }
            if self.state.fatal.is_some() || self.state.continuation_done {
                break;
            }

            let mut progressed = false;
            for _ in 0..16 {
                let event = self
                    .codex
                    .as_mut()
                    .and_then(|c| c.next_event(Duration::from_millis(2)));
                let Some(event) = event else { break };
                progressed = true;
                if let Err(e) = self.handle_codex_event(event) {
                    self.state.fatal = Some(e);
                    break;
                }
                if self.state.fatal.is_some() {
                    break;
                }
            }
            if self.state.fatal.is_some() {
                break;
            }
            if self.check_stop() {
                break;
            }
            if self.direct_outcome_observed() {
                self.diag(
                    "general primary completed directly without a delegation attempt; ending bounded run as a direct outcome (not an acceptance or usefulness claim)",
                );
                break;
            }

            if let Some(worker) = self.state.worker.as_mut() {
                for _ in 0..16 {
                    let event = worker.next_event(Duration::from_millis(2));
                    let Some(event) = event else { break };
                    progressed = true;
                    let eof = matches!(event, DshEvent::Eof);
                    let fault = matches!(event, DshEvent::TransportFault(_));
                    self.state.worker_collected.observe(event);
                    if let (Some(attempt_id), Some(session_id)) = (
                        self.state.attempt_id.clone(),
                        self.state.worker_collected.session_id.clone(),
                    ) {
                        let _ = self
                            .owner
                            .store_mut()
                            .set_attempt_session(&attempt_id, &session_id);
                    }
                    if eof || fault {
                        self.finalize_worker(if fault { WorkerEnd::OwnerStop } else { WorkerEnd::Natural });
                        break;
                    }
                }
                if let Some(worker) = self.state.worker.as_mut() {
                    if worker.try_wait().is_some() && self.state.worker_exit_seen.is_none() {
                        self.state.worker_exit_seen = Some(Instant::now());
                    }
                }
                if self.state.worker_exit_seen.is_some()
                    && self.state.worker.is_some()
                    && self
                        .state
                        .worker_exit_seen
                        .map(|at| at.elapsed() > Duration::from_secs(2))
                        .unwrap_or(false)
                {
                    // The reader has had a bounded grace period to drain the
                    // pipe; do not lose a final event after process exit.
                    self.finalize_worker(WorkerEnd::Natural);
                }
            }

            if self.check_stop() {
                break;
            }
            if self.state.assignment_id.is_some()
                && !self.state.worker_started
                && !self.state.worker_finalized
            {
                self.spawn_worker_if_needed();
            }

            if self.check_stop() {
                break;
            }
            self.maybe_probe_idle();
            if self.check_stop() {
                break;
            }
            if let Err(e) = self.maybe_deliver() {
                self.state.fatal = Some(e);
                break;
            }

            if let Some(note) = self.delivery_deferred_note() {
                if deferred_note.as_deref() != Some(note.as_str()) {
                    self.diag(note.clone());
                    deferred_note = Some(note);
                }
            }

            if self.state.continuation_done {
                break;
            }
            if !progressed {
                std::thread::sleep(Duration::from_millis(15));
            }
        }
        if !self.state.stop_requested
            && Instant::now() >= deadline
            && !self.state.continuation_done
        {
            self.timeout_finalize();
        }
    }

    /// Returns true once the run must end for a host Stop.  The flag is trusted
    /// host intent, so it never needs a model turn, token, or native receipt to
    /// take effect.  It is deliberately not a revoke: no work/grant marker is
    /// written and no possibly-sent effect is retried.
    fn host_stop_requested(&self) -> bool {
        self.config
            .stop
            .as_ref()
            .map(|flag| flag.load(Ordering::SeqCst))
            .unwrap_or(false)
    }

    fn check_stop(&mut self) -> bool {
        if self.state.stop_requested {
            return true;
        }
        if self.host_stop_requested() {
            self.handle_stop();
        }
        self.state.stop_requested
    }

    fn handle_stop(&mut self) {
        let possibly_sent_return = self
            .state
            .notification_id
            .as_ref()
            .and_then(|id| self.owner.store().load_notification(id).ok().flatten())
            .map(|n| n.state == notification_state::SENDING)
            .unwrap_or(false);
        let disposition = classify_stop(
            true,
            self.state.attempt_id.is_some(),
            self.state.worker_started,
            self.state.worker_finalized,
            possibly_sent_return,
        );
        self.state.stop_requested = true;
        self.state.stop_disposition = Some(disposition);
        self.diag(format!(
            "host stop requested: disposition={disposition:?}; native attempt stop, not revoke; automatic_retry=false"
        ));
        let version = self
            .state
            .binding
            .as_ref()
            .map(|b| b.adapter_version.clone())
            .unwrap_or_else(|| codex::ADAPTER_VERSION.to_string());
        let _ = self.owner.store_mut().insert_event(EventDraft::host(
            &self.work.id,
            "run.stop.requested",
            "control/owner",
            &version,
            json!({
                "work_id": self.work.id,
                "revision": self.revision.revision,
                "binding_id": self.state.binding.as_ref().map(|b| b.id.clone()),
                "assignment_id": self.state.assignment_id,
                "attempt_id": self.state.attempt_id,
                "native_thread": self.state.binding.as_ref().map(|b| b.thread_id.clone()),
                "native_turn": self.state.active_turn,
            }),
            json!({
                "stop_kind": "host_requested_native_attempt_stop",
                "disposition": format!("{disposition:?}"),
                "work_revoked": false,
                "grant_revoked": false,
                "native_terminal_claimed": false,
                "automatic_retry": false,
            }),
        ));
        if let Some(attempt_id) = self.state.attempt_id.clone() {
            // Required attempt marker.  The store helper's legacy event payload
            // is revoke-shaped, but this stop does not revoke the work or grant.
            let _ = self.owner.store_mut().mark_attempt_cancel_requested(
                &attempt_id,
                "host stop requested; native attempt cancellation requested, native terminal not claimed",
            );
        }
        if let Some(worker) = self.state.worker.as_mut() {
            worker.kill();
            self.diag("owned dsh worker terminated on host stop; native terminal not claimed");
        }
        if let Some(turn) = self.state.active_turn.clone() {
            if let (Some(session), Some(binding)) =
                (self.codex.as_mut(), self.state.binding.as_ref())
            {
                let _ = session.send_request(
                    "turn/interrupt",
                    json!({"threadId": binding.thread_id, "turnId": turn}),
                );
                self.state.kill_primary_requested = true;
                self.diag("requested native interrupt of active primary turn on host stop");
            }
        }
        if let Some(notification_id) = self.state.notification_id.clone() {
            if let Ok(Some(notification)) = self.owner.store().load_notification(&notification_id) {
                if notification.state == notification_state::SENDING {
                    let _ = self.owner.store_mut().mark_notification_unknown(
                        &notification_id,
                        "host stop requested after the possibly-sent marker; native receipt unknown; no retry",
                    );
                    self.returned_unknown = true;
                }
            }
        }
    }

    fn direct_outcome_observed(&self) -> bool {
        is_direct_initial_outcome(
            self.config.general,
            self.state.initial_status.as_deref(),
            self.state.tool_call_seen_ms.is_some(),
            self.state.assignment_id.is_some(),
            self.state.return_request_id.is_some()
                || self.state.notification_id.is_some()
                || self.state.continuation_id.is_some()
                || self.state.worker.is_some(),
        )
    }

    fn check_revoke(&mut self) {
        if self.state.revoked {
            return;
        }
        match self.owner.apply_revoke_markers() {
            Ok(applied) => {
                if !applied.is_empty() {
                    self.diag(format!("revoke applied: {}", applied.join(", ")));
                }
            }
            Err(e) => {
                // Fail closed: an unreadable revoke door cannot authorize a
                // new native effect.
                self.state.fatal =
                    Some(format!("revoke marker read failed; no new native effect: {e}"));
            }
        }
        if let Ok(Some(work)) = self.owner.store().load_work(&self.work.id) {
            if work.revoked_at_ms.is_some() && !self.state.revoked {
                self.state.revoked = true;
                self.diag("work is revoked in the journal");
                self.cancel_after_revoke();
            }
        }
    }

    fn cancel_after_revoke(&mut self) {
        if let Some(attempt_id) = self.state.attempt_id.clone() {
            let _ = self
                .owner
                .store_mut()
                .mark_attempt_cancel_requested(&attempt_id, "revoked; native physical cancellation not claimed");
        }
        if let Some(worker) = self.state.worker.as_mut() {
            worker.kill();
            self.diag("owned dsh worker terminated after revoke; native terminal not claimed");
        }
        if self.state.active_turn.is_some() {
            if let (Some(session), Some(binding), Some(turn)) = (
                self.codex.as_mut(),
                self.state.binding.as_ref(),
                self.state.active_turn.clone(),
            ) {
                let _ = session.send_request(
                    "turn/interrupt",
                    json!({"threadId": binding.thread_id, "turnId": turn}),
                );
                self.state.kill_primary_requested = true;
                self.diag("requested native interrupt of primary turn; revocation already recorded");
            }
        }
        if let Some(notification_id) = self.state.notification_id.clone() {
            if let Ok(Some(notification)) = self.owner.store().load_notification(&notification_id) {
                if notification.state == notification_state::SENDING {
                    let _ = self.owner.store_mut().mark_notification_unknown(
                        &notification_id,
                        "revoked after the possibly-sent marker; native receipt unknown; no retry",
                    );
                    self.returned_unknown = true;
                }
            }
        }
    }

    fn wait_response(
        &mut self,
        id: i64,
        timeout: Duration,
        label: &str,
    ) -> Result<Value, String> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            let event = self
                .codex
                .as_mut()
                .ok_or("no Codex session")?
                .next_event(Duration::from_millis(50));
            let Some(event) = event else {
                continue;
            };
            match event {
                CodexEvent::Response {
                    id: response_id,
                    result,
                    error,
                } if response_id.as_i64() == Some(id) => {
                    if let Some(error) = error {
                        return Err(format!("{label} rejected: {}", error_message(&error)));
                    }
                    return Ok(result.unwrap_or(Value::Null));
                }
                CodexEvent::Eof => {
                    return Err(format!("{label}: Codex stdio ended before response"));
                }
                CodexEvent::ToolCall { request_id, .. } => {
                    if let Some(session) = self.codex.as_mut() {
                        let _ = session.respond_result(
                            &request_id,
                            json!({"contentItems": [{"type": "inputText", "text": "REJECTED: native binding is not ready"}], "success": false}),
                        );
                    }
                }
                CodexEvent::ApprovalRequest {
                    request_id,
                    method,
                    thread_id,
                    turn_id,
                    item_id,
                    reason,
                } => {
                    if let Some(session) = self.codex.as_mut() {
                        let result = if method == "item/permissions/requestApproval" {
                            json!({"permissions": {}, "scope": "turn"})
                        } else {
                            json!({"decision": "decline"})
                        };
                        let _ = session.respond_result(&request_id, result);
                    }
                    self.note_denial(
                        &method,
                        thread_id.as_deref(),
                        turn_id.as_deref(),
                        item_id.as_deref(),
                        reason.as_deref(),
                    );
                }
                CodexEvent::UserInputRequest {
                    request_id,
                    thread_id,
                    turn_id,
                } => {
                    if let Some(session) = self.codex.as_mut() {
                        let _ = session.respond_error(&request_id, -32000, "no human input");
                    }
                    self.note_denial(
                        "item/tool/requestUserInput",
                        thread_id.as_deref(),
                        turn_id.as_deref(),
                        None,
                        Some("no human input; not auto-answered"),
                    );
                }
                other => {
                    if let Err(e) = self.handle_codex_background(other) {
                        return Err(format!("{label}: {e}"));
                    }
                }
            }
        }
        Err(format!("{label}: timed out before native response"))
    }

    fn handle_codex_event(&mut self, event: CodexEvent) -> Result<(), String> {
        match event {
            CodexEvent::Response { id, result, error } => {
                if Some(id.as_i64().unwrap_or(i64::MIN)) == self.state.idle_probe_id {
                    self.state.idle_probe_id = None;
                    self.state.idle_probe_at = Some(Instant::now());
                    if let Some(error) = error {
                        self.diag(format!(
                            "thread/read idle probe rejected: {}",
                            error_message(&error)
                        ));
                        return Ok(());
                    }
                    let result = result.unwrap_or(Value::Null);
                    let thread = result.get("thread").cloned().unwrap_or(Value::Null);
                    let status = thread.get("status").cloned().unwrap_or(Value::Null);
                    let status_type = status
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown");
                    let flags = status
                        .get("activeFlags")
                        .and_then(Value::as_array)
                        .map(|flags| {
                            flags
                                .iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default();
                    self.apply_thread_status(status_type, flags);
                    if status_type == "idle" {
                        self.state.idle_query_confirmed = true;
                        self.state.idle_after_terminal = true;
                    }
                    return Ok(());
                }
                if self.state.return_request_id == Some(id.as_i64().unwrap_or(i64::MIN)) {
                    if let Some(error) = error {
                        self.mark_return_unknown(&format!(
                            "result turn/start rejected: {}",
                            error_message(&error)
                        ));
                        return Err("result turn/start rejected; no retry".into());
                    }
                    let result = result.unwrap_or(Value::Null);
                    let turn = result
                        .get("turn")
                        .and_then(|t| t.get("id"))
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    match turn {
                        Some(turn) => {
                            if Some(turn.clone()) == self.state.active_turn
                                || Some(turn.as_str()) == self.state.initial_turn.as_deref()
                            {
                                self.mark_return_unknown(
                                    "turn/start response reused the active/initial turn (steer); no resend",
                                );
                                return Err(
                                    "result return was steered into an active/initial turn; Unknown"
                                        .into(),
                                );
                            }
                            self.state.return_response_turn = Some(turn);
                        }
                        None => {
                            self.mark_return_unknown("turn/start returned no turn id");
                            return Err("result turn/start returned no turn id; no retry".into());
                        }
                    }
                }
            }
            CodexEvent::TurnStarted { thread_id, turn_id } => {
                self.on_turn_started(&turn_id);
                if let Some(binding) = &self.state.binding {
                    if thread_id != binding.thread_id {
                        return Err("turn/started belongs to a foreign thread".into());
                    }
                }
                if self.state.return_request_id.is_some() && self.state.return_turn.is_none() {
                    self.accept_return_turn(&turn_id)?;
                }
            }
            CodexEvent::TurnCompleted {
                thread_id,
                turn_id,
                status,
                error,
            } => {
                self.on_turn_completed(&thread_id, &turn_id, &status, error);
            }
            CodexEvent::ThreadStatus {
                thread_id,
                status_type,
                active_flags,
            } => {
                if let Some(binding) = &self.state.binding {
                    if thread_id != binding.thread_id {
                        return Ok(());
                    }
                }
                self.apply_thread_status(&status_type, active_flags);
            }
            CodexEvent::ItemCompleted {
                thread_id,
                turn_id,
                item_type,
                item_id,
                name,
                text,
                output_text,
            } => {
                if !private_origin_item_supported(&item_type) {
                    return Err("unsupported_native_activity_in_private_origin".into());
                }
                if let Some(binding) = &self.state.binding {
                    if thread_id != binding.thread_id {
                        return Ok(());
                    }
                }
                if item_type == "agentMessage" {
                    if let Some(text) = text {
                        let entry = self.state.turn_texts.entry(turn_id.clone()).or_default();
                        if !entry.is_empty() {
                            entry.push('\n');
                        }
                        entry.push_str(&truncate_utf8(&text, (16 * 1024usize).saturating_sub(entry.len())));
                    }
                }
                if item_type == "functionCallOutput" {
                    let delivery_id = self
                        .state
                        .notification_id
                        .as_ref()
                        .and_then(|id| self.owner.store().load_notification(id).ok().flatten())
                        .map(|n| n.delivery_id);
                    let matched = name.as_deref() == Some("fractal_result")
                        && delivery_id
                            .as_deref()
                            .map(|id| output_text.as_deref().unwrap_or("").contains(id))
                            .unwrap_or(false);
                    if matched {
                        let observed = if let Some(notification_id) = self.state.notification_id.clone() {
                            self.owner
                                .store_mut()
                                .mark_notification_observed(&notification_id)
                                .unwrap_or(false)
                        } else {
                            false
                        };
                        self.state.notification_observed = observed;
                        if observed {
                            self.owner
                                .store_mut()
                                .insert_event(EventDraft::native(
                                &self.work.id,
                                "return.function_call_output",
                                "control/codex",
                                &self
                                    .state
                                    .binding
                                    .as_ref()
                                    .map(|b| b.adapter_version.clone())
                                    .unwrap_or_default(),
                                json!({
                                    "work_id": self.work.id,
                                    "revision": self.revision.revision,
                                    "assignment_id": self.state.assignment_id,
                                    "notification_id": self.state.notification_id,
                                    "native_thread": thread_id,
                                    "native_turn": turn_id,
                                    "item_id": item_id,
                                }),
                                json!({"output_text_present": output_text.is_some(), "delivery_matched": true}),
                            ))
                            .map_err(|e| e.to_string())?;
                        }
                    }
                }
            }
            CodexEvent::ToolCall { request_id, mut call, .. } => {
                let Some(binding) = self.state.binding.clone() else {
                    let _ = self.codex.as_mut().map(|s| {
                        s.respond_result(
                            &request_id,
                            json!({"contentItems": [{"type": "inputText", "text": "REJECTED: native binding is not ready"}], "success": false}),
                        )
                    });
                    return Ok(());
                };
                call.connection_id = binding.connection_id.clone();
                let seen = now_ms();
                self.state.tool_call_seen_ms = Some(seen);
                if call.thread_id != binding.thread_id {
                    self.reply_tool(&request_id, false, "REJECTED: foreign native thread binding");
                    return Ok(());
                }
                let turn_ok = self.state.initial_turn.as_deref() == Some(call.turn_id.as_str())
                    || self.state.active_turn.as_deref() == Some(call.turn_id.as_str());
                if !turn_ok {
                    self.reply_tool(
                        &request_id,
                        false,
                        "REJECTED: tool call is not bound to the current native turn",
                    );
                    return Ok(());
                }
                if call.call_id.trim().is_empty() {
                    self.reply_tool(&request_id, false, "REJECTED: empty native call id");
                    return Ok(());
                }
                if let Some(reason) = forbidden_argument_field(&call.payload) {
                    self.reply_tool(&request_id, false, &format!("REJECTED: {reason}"));
                    self.owner
                        .store_mut()
                        .insert_event(EventDraft::host(
                            &self.work.id,
                            "authority.expansion_rejected",
                            "control/owner",
                            &binding.adapter_version,
                            json!({
                                "work_id": self.work.id,
                                "revision": self.revision.revision,
                                "native_call": call.call_id,
                                "native_thread": call.thread_id,
                                "native_turn": call.turn_id,
                            }),
                            json!({"reason": reason, "model_arguments_are_data": true}),
                        ))
                        .map_err(|e| e.to_string())?;
                    return Ok(());
                }
                if call.task.trim().is_empty() || call.task.len() > 16 * 1024 {
                    self.reply_tool(
                        &request_id,
                        false,
                        "REJECTED: task must be nonempty and at most 16 KiB",
                    );
                    return Ok(());
                }
                let route = self.config.dsh.route_json();
                let epoch = self.owner.epoch();
                let outcome = self.owner.store_mut().accept_assignment(
                    &call,
                    &binding,
                    epoch,
                    &route,
                    dsh::ADAPTER_VERSION,
                );
                match outcome {
                    Ok(AcceptOutcome::Accepted { assignment, attempt, ack }) => {
                        self.state.assignment_id = Some(assignment.id.clone());
                        self.state.attempt_id = Some(attempt.id.clone());
                        self.state.task = Some(call.task.clone());
                        self.reply_tool(&request_id, true, &ack);
                        self.state.assignment_ack_ms = Some(now_ms().saturating_sub(seen));
                        self.owner
                            .store_mut()
                            .insert_event(EventDraft::host(
                                &self.work.id,
                                "tool.call.ack",
                                "control/owner",
                                &binding.adapter_version,
                                json!({
                                    "work_id": self.work.id,
                                    "revision": self.revision.revision,
                                    "binding_id": binding.id,
                                    "assignment_id": assignment.id,
                                    "attempt_id": attempt.id,
                                    "native_connection": call.connection_id,
                                    "native_thread": call.thread_id,
                                    "native_turn": call.turn_id,
                                    "native_call": call.call_id,
                                }),
                                json!({
                                    "ack_ms": self.state.assignment_ack_ms,
                                    "assignment_state": assignment.state,
                                    "result_waited_for": false
                                }),
                            ))
                            .map_err(|e| e.to_string())?;
                    }
                    Ok(AcceptOutcome::Existing { assignment, ack, reused_call }) => {
                        self.state.assignment_id = Some(assignment.id.clone());
                        if let Ok(Some(attempt)) = self.owner.store().attempt_for_assignment(&assignment.id) {
                            self.state.attempt_id = Some(attempt.id);
                        }
                        self.reply_tool(&request_id, true, &ack);
                        self.state.assignment_ack_ms = Some(now_ms().saturating_sub(seen));
                        self.owner
                            .store_mut()
                            .insert_event(EventDraft::host(
                                &self.work.id,
                                "tool.call.reused",
                                "control/owner",
                                &binding.adapter_version,
                                json!({
                                    "work_id": self.work.id,
                                    "revision": self.revision.revision,
                                    "assignment_id": assignment.id,
                                    "native_call": call.call_id,
                                }),
                                json!({"reused_call": reused_call, "new_effect": false}),
                            ))
                            .map_err(|e| e.to_string())?;
                    }
                    Ok(AcceptOutcome::Conflict { message }) => {
                        self.reply_tool(
                            &request_id,
                            false,
                            &format!("CONFLICT: {message}"),
                        );
                    }
                    Ok(AcceptOutcome::Rejected {
                        code,
                        message,
                        expected_task,
                    }) => {
                        let text = if let Some(expected) = expected_task {
                            format!("REJECTED {code}: {message}\nexpected_task:\n{expected}")
                        } else {
                            format!("REJECTED {code}: {message}")
                        };
                        self.reply_tool(&request_id, false, &text);
                    }
                    Err(e) => {
                        self.reply_tool(
                            &request_id,
                            false,
                            &format!("REJECTED: owner could not accept the assignment: {e}"),
                        );
                    }
                }
            }
            CodexEvent::ApprovalRequest {
                request_id,
                method,
                thread_id,
                turn_id,
                item_id,
                reason,
            } => {
                let result = if method == "item/permissions/requestApproval" {
                    json!({"permissions": {}, "scope": "turn"})
                } else {
                    json!({"decision": "decline"})
                };
                if let Some(session) = self.codex.as_mut() {
                    if let Err(e) = session.respond_result(&request_id, result) {
                        return Err(format!("cannot send explicit denial: {e}"));
                    }
                }
                self.state.pending_permission = true;
                self.state.permission_denied_events += 1;
                self.state.denials.push(format!(
                    "{method} thread={:?} turn={:?} item={:?} reason={:?}",
                    thread_id, turn_id, item_id, reason
                ));
                self.owner
                    .store_mut()
                    .insert_event(EventDraft::host(
                        &self.work.id,
                        "native.permission.denied",
                        "control/owner",
                        &self
                            .state
                            .binding
                            .as_ref()
                            .map(|b| b.adapter_version.clone())
                            .unwrap_or_default(),
                        json!({
                            "work_id": self.work.id,
                            "revision": self.revision.revision,
                            "native_thread": thread_id,
                            "native_turn": turn_id,
                            "item_id": item_id,
                        }),
                        json!({
                            "method": method,
                            "decision": "decline/no additional permissions",
                            "auto_approved": false,
                            "bypassed_by_other_tool": false,
                            "reason": reason,
                        }),
                    ))
                    .map_err(|e| e.to_string())?;
            }
            CodexEvent::UserInputRequest {
                request_id,
                thread_id,
                turn_id,
            } => {
                if let Some(session) = self.codex.as_mut() {
                    let _ = session.respond_error(
                        &request_id,
                        -32000,
                        "no human input is available; the control owner does not auto-answer",
                    );
                }
                self.state.pending_permission = true;
                self.state.permission_denied_events += 1;
                self.state.denials.push(format!(
                    "user_input thread={thread_id:?} turn={turn_id:?} not auto-answered"
                ));
                self.owner
                    .store_mut()
                    .insert_event(EventDraft::host(
                        &self.work.id,
                        "native.user_input.unavailable",
                        "control/owner",
                        env!("CARGO_PKG_VERSION"),
                        json!({"work_id": self.work.id, "native_thread": thread_id, "native_turn": turn_id}),
                        json!({"auto_answered": false, "turn_may_fail": true}),
                    ))
                    .map_err(|e| e.to_string())?;
            }
            CodexEvent::GuardianReview {
                thread_id,
                turn_id,
                review_id,
                status,
            } => {
                let denied = status
                    .as_deref()
                    .map(|s| {
                        let lower = s.to_ascii_lowercase();
                        lower.contains("den") || lower.contains("block") || lower.contains("reject")
                    })
                    .unwrap_or(false);
                if denied {
                    self.state.pending_permission = true;
                    self.state.permission_denied_events += 1;
                    self.state
                        .denials
                        .push(format!("guardian review {review_id:?} status={status:?}"));
                }
                self.owner
                    .store_mut()
                    .insert_event(EventDraft::host(
                        &self.work.id,
                        if denied {
                            "native.auto_review.denied"
                        } else {
                            "native.auto_review.completed"
                        },
                        "control/owner",
                        env!("CARGO_PKG_VERSION"),
                        json!({
                            "work_id": self.work.id,
                            "revision": self.revision.revision,
                            "native_thread": thread_id,
                            "native_turn": turn_id,
                        }),
                        json!({"review_id": review_id, "status": status, "bypass_attempted": false}),
                    ))
                    .map_err(|e| e.to_string())?;
            }
            CodexEvent::Error { message, will_retry } => {
                self.diag(format!(
                    "native error (willRetry={will_retry}): {}",
                    truncate_utf8(&message, 512)
                ));
            }
            CodexEvent::UnsupportedRequest { request_id, method } => {
                if let Some(session) = self.codex.as_mut() {
                    let _ = session.respond_error(
                        &request_id,
                        -32601,
                        "unsupported server request; control owner does not implement it",
                    );
                }
                self.diag(format!("unsupported native server request {method}"));
            }
            CodexEvent::Eof => {
                if self.state.return_request_id.is_some()
                    && !self.state.notification_accepted
                    && !self.returned_unknown
                {
                    self.mark_return_unknown("Codex stdio ended while the return was possibly sent");
                }
                return Err("Codex app-server stdio ended".into());
            }
            CodexEvent::TransportFault(fault) => {
                self.mark_return_unknown("native transport failed; automatic retry forbidden");
                return Err(fault.to_string());
            }
            CodexEvent::Oversized(size) => {
                if self.state.return_request_id.is_some() && !self.state.notification_accepted {
                    self.mark_return_unknown("oversized Codex line during result return");
                }
                return Err(format!("oversized Codex RPC line ({size} bytes)"));
            }
            CodexEvent::Ignored => {}
        }
        Ok(())
    }

    fn handle_codex_background(&mut self, event: CodexEvent) -> Result<(), String> {
        match event {
            CodexEvent::TurnStarted { turn_id, .. } => {
                self.on_turn_started(&turn_id);
                Ok(())
            }
            CodexEvent::TurnCompleted {
                thread_id,
                turn_id,
                status,
                error,
            } => {
                self.on_turn_completed(&thread_id, &turn_id, &status, error);
                Ok(())
            }
            CodexEvent::ThreadStatus {
                status_type,
                active_flags,
                ..
            } => {
                self.apply_thread_status(&status_type, active_flags);
                Ok(())
            }
            CodexEvent::ItemCompleted {
                thread_id,
                turn_id,
                item_type,
                text,
                ..
            } => {
                if let Some(binding) = &self.state.binding {
                    if thread_id != binding.thread_id {
                        return Ok(());
                    }
                }
                if item_type == "agentMessage" {
                    if let Some(text) = text {
                        let entry = self.state.turn_texts.entry(turn_id).or_default();
                        if !entry.is_empty() {
                            entry.push('\n');
                        }
                        entry.push_str(&truncate_utf8(&text, (16 * 1024usize).saturating_sub(entry.len())));
                    }
                }
                Ok(())
            }
            CodexEvent::Error { message, will_retry } => {
                self.diag(format!(
                    "native error (willRetry={will_retry}): {}",
                    truncate_utf8(&message, 512)
                ));
                Ok(())
            }
            CodexEvent::Eof => Err("Codex app-server stdio ended".into()),
            CodexEvent::TransportFault(fault) => Err(fault.to_string()),
            CodexEvent::Oversized(size) => Err(format!("oversized Codex RPC line ({size} bytes)")),
            CodexEvent::ToolCall { request_id, .. } => {
                if let Some(session) = self.codex.as_mut() {
                    let _ = session.respond_result(
                        &request_id,
                        json!({"contentItems": [{"type": "inputText", "text": "REJECTED: binding is not ready"}], "success": false}),
                    );
                }
                Ok(())
            }
            CodexEvent::ApprovalRequest {
                request_id,
                method,
                thread_id,
                turn_id,
                item_id,
                reason,
            } => {
                if let Some(session) = self.codex.as_mut() {
                    let result = if method == "item/permissions/requestApproval" {
                        json!({"permissions": {}, "scope": "turn"})
                    } else {
                        json!({"decision": "decline"})
                    };
                    let _ = session.respond_result(&request_id, result);
                }
                self.note_denial(
                    &method,
                    thread_id.as_deref(),
                    turn_id.as_deref(),
                    item_id.as_deref(),
                    reason.as_deref(),
                );
                Ok(())
            }
            CodexEvent::UserInputRequest {
                request_id,
                thread_id,
                turn_id,
            } => {
                if let Some(session) = self.codex.as_mut() {
                    let _ = session.respond_error(&request_id, -32000, "no human input");
                }
                self.note_denial(
                    "item/tool/requestUserInput",
                    thread_id.as_deref(),
                    turn_id.as_deref(),
                    None,
                    Some("no human input; not auto-answered"),
                );
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn apply_thread_status(&mut self, status_type: &str, active_flags: Vec<String>) {
        self.state.thread_status = status_type.to_string();
        self.state.active_flags = active_flags.clone();
        match status_type {
            "idle" if active_flags.is_empty() => {
                self.state.thread_idle = true;
                self.state.active_flags.clear();
                self.state.pending_permission = false;
                self.state.idle_query_confirmed = true;
                if self.state.initial_done {
                    // This idle status was observed after the primary turn's
                    // terminal notification; it is safe to rely on it.
                    self.state.idle_after_terminal = true;
                }
            }
            "active" => {
                self.state.thread_idle = false;
                self.state.idle_after_terminal = false;
                self.state.idle_query_confirmed = false;
                if !active_flags.is_empty() {
                    self.state.pending_permission = true;
                }
            }
            _ => {
                // systemError/notLoaded/unknown: stay busy and honest.
                self.state.thread_idle = false;
                self.state.idle_after_terminal = false;
                self.state.idle_query_confirmed = false;
            }
        }
    }

    fn on_turn_started(&mut self, turn_id: &str) {
        if self.state.initial_turn.is_some() && self.state.return_request_id.is_none()
            && self.state.initial_turn.as_deref() != Some(turn_id) {
            self.state.fatal = Some("unexpected_native_autoturn; private-origin return unsupported".into());
            return;
        }
        if self.state.active_turn.is_none() {
            self.state.active_turn = Some(turn_id.to_string());
        }
        self.state.thread_idle = false;
        self.state.idle_after_terminal = false;
        self.state.idle_query_confirmed = false;
    }

    fn on_turn_completed(
        &mut self,
        thread_id: &str,
        turn_id: &str,
        status: &str,
        error: Option<String>,
    ) {
        if let Some(binding) = &self.state.binding {
            if thread_id != binding.thread_id {
                return;
            }
        }
        if self.state.active_turn.as_deref() == Some(turn_id) {
            self.state.active_turn = None;
        }
        // A terminal turn is not by itself a confirmed idle thread.  Keep the
        // last reported status/fags and require a subsequent idle status with
        // no permission flags before the return gate can open.
        self.state.thread_idle = false;
        self.state.idle_after_terminal = false;
        self.state.idle_query_confirmed = false;
        if Some(turn_id) == self.state.initial_turn.as_deref() {
            self.state.initial_done = true;
            self.state.initial_status = Some(status.to_string());
            let _ = self.owner.store_mut().primary_phase(&self.work.id, self.revision.revision, "input", if matches!(status,"completed"|"failed"|"interrupted") { "completed" } else { "unknown" });
        }
        if Some(turn_id) == self.state.return_turn.as_deref()
            || (self.state.return_response_turn.as_deref() == Some(turn_id)
                && self.state.return_turn.is_none())
        {
            if self.state.return_turn.is_none() {
                let _ = self.accept_return_turn(turn_id);
            }
            let final_text = self
                .state
                .turn_texts
                .get(turn_id)
                .cloned()
                .unwrap_or_default();
            let state = match status {
                "completed" => "completed",
                "interrupted" => "interrupted",
                "failed" => "failed",
                _ => "unknown",
            };
            if let Some(continuation_id) = self.state.continuation_id.clone() {
                let _ = self.owner.store_mut().finish_continuation(
                    &continuation_id,
                    state,
                    if final_text.is_empty() {
                        None
                    } else {
                        Some(&final_text)
                    },
                );
            }
            self.state.continuation_done = true;
            if status != "completed" {
                self.diag(format!(
                    "continuation turn ended {status}: {}",
                    error.clone().unwrap_or_default()
                ));
            }
        }
        if Some(turn_id) == self.state.initial_turn.as_deref() && status != "completed" {
            self.diag(format!(
                "initial primary turn ended {status}: {}",
                error.unwrap_or_default()
            ));
        }
    }

    fn accept_return_turn(&mut self, turn_id: &str) -> Result<(), String> {
        if self.state.return_turn.is_some() {
            return Ok(());
        }
        let Some(notification_id) = self.state.notification_id.clone() else {
            return Err("cannot accept return turn without notification".into());
        };
        let Some(binding) = self.state.binding.clone() else {
            return Err("cannot accept return turn without binding".into());
        };
        if let Some(response_turn) = self.state.return_response_turn.clone() {
            if response_turn != turn_id {
                self.mark_return_unknown(
                    "turn/start response id differs from the observed turn/started id",
                );
                return Err("return turn id mismatch; Unknown, no resend".into());
            }
        }
        if Some(turn_id) == self.state.initial_turn.as_deref() {
            self.mark_return_unknown(
                "turn/started reused the initial turn id; the return was not a new turn",
            );
            return Err("return reused the initial turn; Unknown, no resend".into());
        }
        self.state.return_turn = Some(turn_id.to_string());
        let accepted = self
            .owner
            .store_mut()
            .mark_notification_accepted(&notification_id)
            .map_err(|e| e.to_string())?;
        if !accepted {
            return Err(
                "late native receipt was not a sending notification; recorded inspect-only, no continuation"
                    .into(),
            );
        }
        self.state.notification_accepted = true;
        let continuation = self
            .owner
            .store_mut()
            .create_continuation(
                &notification_id,
                &binding.thread_id,
                turn_id,
                self.state.initial_turn.as_deref(),
                self.state.initial_turn.as_deref(),
            )
            .map_err(|e| e.to_string())?;
        self.state.continuation_id = Some(continuation.id);
        self.diag(format!(
            "event-reflex return accepted: thread={} turn={} notification={}",
            binding.thread_id, turn_id, notification_id
        ));
        Ok(())
    }

    fn note_denial(
        &mut self,
        method: &str,
        thread_id: Option<&str>,
        turn_id: Option<&str>,
        item_id: Option<&str>,
        reason: Option<&str>,
    ) {
        self.state.pending_permission = true;
        self.state.permission_denied_events += 1;
        self.state.denials.push(format!(
            "{method} thread={thread_id:?} turn={turn_id:?} item={item_id:?} reason={reason:?}"
        ));
        let version = self
            .state
            .binding
            .as_ref()
            .map(|b| b.adapter_version.clone())
            .unwrap_or_default();
        let _ = self.owner.store_mut().insert_event(EventDraft::host(
            &self.work.id,
            "native.permission.denied",
            "control/owner",
            &version,
            json!({
                "work_id": self.work.id,
                "revision": self.revision.revision,
                "native_thread": thread_id,
                "native_turn": turn_id,
                "item_id": item_id,
            }),
            json!({
                "method": method,
                "decision": "decline/no additional permissions",
                "auto_approved": false,
                "bypassed_by_other_tool": false,
                "reason": reason,
                "pending_permission_latched": true,
            }),
        ));
    }

    fn reply_tool(&mut self, request_id: &Value, success: bool, text: &str) {
        if let Some(session) = self.codex.as_mut() {
            let result = json!({
                "contentItems": [{"type": "inputText", "text": truncate_utf8(text, 16 * 1024)}],
                "success": success
            });
            if let Err(e) = session.respond_result(request_id, result) {
                self.diag(format!("tool reply write failed: {e}"));
                self.state.fatal = Some("tool reply could not be written; no worker spawn".into());
            }
        }
    }

    fn spawn_worker_if_needed(&mut self) {
        if self.state.worker_started || self.state.worker_finalized {
            return;
        }
        let Some(assignment_id) = self.state.assignment_id.clone() else {
            return;
        };
        let Some(attempt_id) = self.state.attempt_id.clone() else {
            return;
        };
        let attempt = match self.owner.store().load_attempt(&attempt_id) {
            Ok(Some(attempt)) => attempt,
            Ok(None) => {
                self.diag("worker attempt disappeared");
                self.state.worker_finalized = true;
                return;
            }
            Err(e) => {
                self.diag(format!("cannot load attempt: {e}"));
                return;
            }
        };
        if attempt.state != attempt_state::PRESEND {
            self.state.worker_started = true;
            return;
        }
        // Re-check authority at effect time.  A revoke marker written since the
        // ACK blocks the spawn; the attempt was presend but no process started.
        if let Err(e) = self.owner.apply_revoke_markers() {
            self.state.worker_finalized = true;
            let _ = self.owner.store_mut().finish_attempt(
                &attempt_id,
                attempt_state::CANCELLED,
                None,
                Some("revoke marker read failed; no worker process was started"),
            );
            self.state.fatal = Some(format!(
                "revoke marker read failed before worker spawn; no new native effect: {e}"
            ));
            self.diag("worker not spawned: revoke door unreadable (fail closed)");
            return;
        }
        let work = self.owner.store().load_work(&self.work.id).ok().flatten();
        let rev = self
            .owner
            .store()
            .load_current_revision(&self.work.id)
            .ok()
            .flatten();
        let grant = self
            .owner
            .store()
            .load_grant_for_revision(&self.work.id, self.revision.revision)
            .ok()
            .flatten();
        let allowed = work
            .as_ref()
            .map(|w| w.revoked_at_ms.is_none())
            .unwrap_or(false)
            && rev
                .as_ref()
                .map(|r| r.revision == self.revision.revision && r.state == revision_state::OPEN)
                .unwrap_or(false)
            && grant
                .as_ref()
                .map(|g| g.revoked_at_ms.is_none())
                .unwrap_or(false);
        if !allowed {
            self.state.revoked = true;
            self.state.worker_finalized = true;
            let _ = self.owner.store_mut().finish_attempt(
                &attempt_id,
                attempt_state::CANCELLED,
                None,
                Some("authority gone before worker spawn; no process started"),
            );
            self.diag("worker not spawned: authority revoked/stale before effect");
            return;
        }
        let task = self
            .state
            .task
            .clone()
            .or_else(|| Some(self.grant.allowed_task.clone()));
        let Some(task) = task else {
            self.diag("worker not spawned: no task");
            self.state.worker_finalized = true;
            return;
        };
        if let Err(error) = self.check_effect() {
            self.state.fatal = Some(error); return;
        }
        match DshWorker::spawn(&self.config.dsh) {
            Ok(mut worker) => {
                let pid = worker.pid();
                if let Err(e) = self
                    .owner
                    .store_mut()
                    .record_attempt_started(&attempt_id, pid, None)
                {
                    let _ = worker.kill();
                    self.diag(format!("cannot record worker started: {e}"));
                    self.state.worker_finalized = true;
                    return;
                }
                self.state.worker_started = true;
                self.state.worker_started_at = Some(Instant::now());
                self.diag(format!("dsh worker started pid={pid}"));
                let mut prompt = dsh::worker_prompt_at(&task, &self.config.dsh.cwd);
                if self.config.addressed.is_some() && !self.config.primary_extra.trim().is_empty() {
                    prompt.push_str(&format!("\nSuccess criteria supplied with the same authorized task (no additional permissions):\n{}\n", self.config.primary_extra));
                }
                if let Err(e) = worker.write_prompt(&prompt) {
                    let _ = worker.kill();
                    self.diag(format!("dsh prompt write failed: {e}"));
                    let _ = self.owner.store_mut().finish_attempt(
                        &attempt_id,
                        attempt_state::UNKNOWN,
                        None,
                        Some("worker started but prompt write failed; possibly-sent unknown"),
                    );
                    self.state.worker_started = false;
                    self.state.worker_finalized = true;
                    self.record_worker_failure(
                        &attempt_id,
                        &assignment_id,
                        "worker prompt write failed after spawn; possibly-sent unknown",
                        Some("attempt is Unknown after a possibly-sent prompt write; no automatic continuation"),
                    );
                    return;
                }
                self.state.worker = Some(worker);
            }
            Err(e) => {
                self.diag(format!("dsh worker spawn failed: {e}"));
                self.state.worker_started = false;
                self.state.worker_finalized = true;
                let _ = self.owner.store_mut().finish_attempt(
                    &attempt_id,
                    if e.process_created { attempt_state::UNKNOWN } else { attempt_state::SPAWN_FAILED },
                    None,
                    Some(&e.to_string()),
                );
                self.record_worker_failure(&attempt_id, &assignment_id, &e.to_string(),
                    if e.process_created { Some("native process existed; startup outcome requires inspection") } else { None });
            }
        }
    }

    fn record_worker_failure(
        &mut self,
        attempt_id: &str,
        assignment_id: &str,
        error: &str,
        blocked: Option<&str>,
    ) {
        let _ = error;
        let text = "{\"cause\":\"native_worker_failed\",\"details_excluded\":true}".to_string();
        let result = ResultArtifact {
            id: new_id("res"),
            assignment_id: assignment_id.to_string(),
            work_id: self.work.id.clone(),
            revision: self.revision.revision,
            status: result_state::FAILED.to_string(),
            text: text.clone(),
            bytes: text.len(),
            sha256: sha256_hex(text.as_bytes()),
            reason: "worker failure diagnostic".to_string(),
            produced_at_ms: now_ms(),
        };
        let mut notification = self.new_notification(assignment_id, &result);
        if let Some(reason) = blocked {
            notification.state = notification_state::BLOCKED.to_string();
            notification.last_error = Some(reason.to_string());
        }
        let epoch = self.owner.epoch();
        match self
            .owner
            .store_mut()
            .record_result_and_notification(result, notification, epoch)
        {
            Ok((result, notification)) => {
                self.state.result_id = Some(result.id);
                self.state.notification_id = Some(notification.id);
                self.diag("worker failure result and pending notification committed");
            }
            Err(e) => self.diag(format!("cannot commit worker failure result: {e}")),
        }
        let _ = attempt_id;
    }

    fn finalize_worker(&mut self, end: WorkerEnd) {
        if self.state.worker_finalized {
            return;
        }
        self.state.worker_finalized = true;
        let Some(mut worker) = self.state.worker.take() else {
            return;
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut status = worker.try_wait();
        while status.is_none() && Instant::now() < deadline && end == WorkerEnd::Natural {
            std::thread::sleep(Duration::from_millis(40));
            status = worker.try_wait();
        }
        if status.is_none() {
            worker.kill();
            status = worker.try_wait();
        }
        let exit_code = status.and_then(|s| s.code());
        self.state.worker_exit_code = exit_code;
        let stderr = worker.finish_stderr();
        if stderr.bytes > 0 {
            self.diag(format!(
                "dsh stderr: {} bytes, summary={:?}",
                stderr.bytes, stderr.summary
            ));
        }
        let (state, reason) = self.state.worker_collected.classify(exit_code);
        let attempt_id = self.state.attempt_id.clone().unwrap_or_default();
        if let Some(final_reason) = self.state.worker_collected.final_reason.clone() {
            let _ = self.owner.store_mut().mark_attempt_native_terminal(
                &attempt_id,
                &format!("dsh:final:{final_reason}"),
            );
        }
        let terminal_state = if self.state.worker_collected.transport_fault.is_some() {
            attempt_state::UNKNOWN
        } else { match end {
            WorkerEnd::Natural => attempt_state::EXITED,
            WorkerEnd::Timeout => attempt_state::TIMED_OUT,
            WorkerEnd::OwnerStop => attempt_state::INTERRUPTED,
            WorkerEnd::Revoked => attempt_state::CANCELLED,
        }};
        let _ = self.owner.store_mut().finish_attempt(
            &attempt_id,
            terminal_state,
            exit_code,
            Some(&reason),
        );
        let Some(assignment_id) = self.state.assignment_id.clone() else {
            return;
        };
        let text = self.state.worker_collected.useful_text();
        let reason_text = format!(
            "{reason}; final_reason={:?}; events={}; malformed={}; oversized={}; thinking_dropped={}",
            self.state.worker_collected.final_reason,
            self.state.worker_collected.events,
            self.state.worker_collected.malformed_lines,
            self.state.worker_collected.oversized_lines,
            self.state.worker_collected.thinking_events
        );
        let bounded = bound_result(&text);
        let result = ResultArtifact {
            id: new_id("res"),
            assignment_id: assignment_id.clone(),
            work_id: self.work.id.clone(),
            revision: self.revision.revision,
            status: state.to_string(),
            text: bounded.text.clone(),
            bytes: bounded.original_bytes,
            sha256: bounded.sha256.clone(),
            reason: reason_text.clone(),
            produced_at_ms: now_ms(),
        };
        let addressed = self.config.addressed.as_ref().and_then(|primary| {
            addressed_recipient(
                primary,
                self.state.binding.as_ref(),
                &self.work,
                &self.revision,
                &self.grant,
            )
        });
        let epoch = self.owner.epoch();
        if let Some(recipient) = addressed {
            // The addressed result and its return notification are one
            // transaction.  Without the notification the host cannot park the
            // result for its frozen primary; the addressed row alone is only
            // visibility/read evidence, never the return receipt.
            let notification = self.new_notification(&assignment_id, &result);
            match self.owner.store_mut().record_result_with_recipients(
                result,
                Some(notification),
                vec![recipient],
                epoch,
            ) {
                Ok((result, notification, deliveries)) => {
                    self.state.result_id = Some(result.id.clone());
                    self.state.notification_id = notification.map(|notification| notification.id);
                    self.diag(format!(
                        "addressed worker result committed: status={} bytes={} deliveries={} notification={:?} reason={}",
                        result.status, result.bytes, deliveries.len(), self.state.notification_id, reason_text
                    ));
                }
                Err(e) => self.diag(format!("cannot commit addressed worker result: {e}")),
            }
        } else {
            let notification = self.new_notification(&assignment_id, &result);
            match self
                .owner
                .store_mut()
                .record_result_and_notification(result, notification, epoch)
            {
                Ok((result, notification)) => {
                    self.state.result_id = Some(result.id.clone());
                    self.state.notification_id = Some(notification.id.clone());
                    self.diag(format!(
                        "worker result committed: status={} bytes={} reason={}",
                        result.status, result.bytes, reason_text
                    ));
                }
                Err(e) => self.diag(format!("cannot commit worker result+pending: {e}")),
            }
        }
        if let Some(session_id) = self.state.worker_collected.session_id.clone() {
            self.owner
                .store_mut()
                .insert_event(EventDraft::host(
                    &self.work.id,
                    "worker.session.reported",
                    "control/dsh",
                    dsh::ADAPTER_VERSION,
                    json!({
                        "work_id": self.work.id,
                        "revision": self.revision.revision,
                        "assignment_id": assignment_id,
                        "attempt_id": attempt_id,
                    }),
                    json!({"native_session": session_id}),
                ))
                .ok();
        }
    }

    fn new_notification(&self, assignment_id: &str, result: &ResultArtifact) -> Notification {
        let binding = self.state.binding.clone().unwrap_or(NativeBinding {
            id: String::new(),
            work_id: self.work.id.clone(),
            revision: self.revision.revision,
            adapter: codex::ADAPTER.into(),
            adapter_version: codex::ADAPTER_VERSION.into(),
            connection_id: String::new(),
            thread_id: String::new(),
            model_reported: None,
            effort_reported: None,
            cwd: self.config.codex.cwd.display().to_string(),
            created_at_ms: now_ms(),
        });
        let delivery_id = new_id("del");
        let payload_text = result_payload(&delivery_id, &self.work, &self.revision, result);
        Notification {
            id: new_id("ntf"),
            assignment_id: assignment_id.to_string(),
            work_id: self.work.id.clone(),
            revision: self.revision.revision,
            result_id: result.id.clone(),
            target_connection: binding.connection_id,
            target_thread: binding.thread_id,
            payload_text,
            delivery_id,
            state: notification_state::PENDING.to_string(),
            created_at_ms: now_ms(),
            sending_at_ms: None,
            accepted_at_ms: None,
            observed_at_ms: None,
            continued_at_ms: None,
            last_error: None,
        }
    }

    fn maybe_deliver(&mut self) -> Result<(), String> {
        if self.state.notification_id.is_none() || self.state.return_request_id.is_some() {
            return Ok(());
        }
        let notification_id = self.state.notification_id.clone().unwrap();
        let notification = self
            .owner
            .store()
            .load_notification(&notification_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "notification disappeared".to_string())?;
        let work = self.owner.store().load_work(&self.work.id).map_err(|e| e.to_string())?;
        let work_revoked = work
            .as_ref()
            .map(|w| w.revoked_at_ms.is_some())
            .unwrap_or(true);
        let current_rev = self
            .owner
            .store()
            .load_current_revision(&self.work.id)
            .map_err(|e| e.to_string())?
            .map(|r| r.revision)
            .unwrap_or(0);
        let revision_open = self
            .owner
            .store()
            .load_current_revision(&self.work.id)
            .map_err(|e| e.to_string())?
            .map(|r| r.state == revision_state::OPEN)
            .unwrap_or(false);
        let grant_id = notification_grant_id(&notification, self.owner)
            .map_err(|e| e.to_string())?;
        let grant = self
            .owner
            .store()
            .load_grant(&grant_id)
            .map_err(|e| e.to_string())?;
        let continuation_right = grant.as_ref().map(|g| g.continuation).unwrap_or(false);
        let snapshot = DeliverySnapshot {
            notification_state: notification.state.clone(),
            notification_revision: notification.revision,
            current_revision: current_rev,
            work_revoked,
            revision_open,
            continuation_right,
            primary_idle: self.primary_idle(),
            primary_busy_reason: self.busy_reason(),
            pending_permission: self.state.pending_permission,
        };
        match scheduler::decide(&snapshot) {
            DeliveryDecision::Eligible => {
                // Validate a new effect at its admission boundary. A worker
                // already admitted may atomically create/replace project files;
                // a no-return poll must not kill that authorized in-flight work.
                self.check_effect()?;
                // Revocation must gate the new native send itself, not just the
                // periodic tick.  A marker written since the tick is applied
                // here; a marker racing this check is still a documented race.
                match self.owner.apply_revoke_markers() {
                    Ok(applied) if !applied.is_empty() => {
                        self.diag(format!(
                            "revoke applied immediately before return send: {}",
                            applied.join(", ")
                        ));
                    }
                    Ok(_) => {}
                    Err(e) => {
                        return Err(format!(
                            "revoke marker read failed immediately before return; no send (fail closed): {e}"
                        ));
                    }
                }
                // Marker reports describe all historical works in this home.
                // Only this exact durable work may revoke this coordinator.
                let current_work = self.owner.store().load_work(&self.work.id)
                    .map_err(|e| format!("cannot verify current work before return: {e}"))?
                    .ok_or("current work disappeared before return")?;
                if work_revoked || current_work.revoked_at_ms.is_some() {
                    self.state.revoked = true;
                    return Ok(());
                }
                self.state.delivered_while_idle = true;
                let sending = self
                    .owner
                    .store_mut()
                    .mark_notification_sending(&notification_id, &notification.payload_text)
                    .map_err(|e| format!("cannot commit result sending marker: {e}"))?;
                let binding = self
                    .state
                    .binding
                    .clone()
                    .ok_or("no binding for return")?;
                let mut params = json!({
                    "threadId": binding.thread_id,
                    "input": [],
                    "toolOutput": {
                        "name": "fractal_result",
                        "namespace": "fractal_control",
                        "output": sending.payload_text,
                        "retain": true
                    },
                    "parentTurnId": self.state.initial_turn,
                    "rootTurnId": self.state.initial_turn,
                    "turnTrigger": "fractal_control_result"
                });
                if let Some(effort) = &self.config.codex.effort {
                    params["effort"] = json!(effort);
                }
                let id = match self
                    .codex
                    .as_mut()
                    .ok_or("no Codex session")?
                    .send_request("turn/start", params)
                {
                    Ok(id) => id,
                    Err(e) => {
                        self.mark_return_unknown(&format!(
                            "result turn/start write failed after sending marker: {e}"
                        ));
                        return Err(format!(
                            "result turn/start write failed (Unknown; no retry): {e}"
                        ));
                    }
                };
                self.state.return_request_id = Some(id);
                self.state.return_requested_at = Some(Instant::now());
                self.owner
                    .store_mut()
                    .insert_event(EventDraft::host(
                        &self.work.id,
                        "return.turn.presend",
                        "control/owner",
                        &binding.adapter_version,
                        json!({
                            "work_id": self.work.id,
                            "revision": self.revision.revision,
                            "assignment_id": self.state.assignment_id,
                            "result_id": self.state.result_id,
                            "notification_id": notification_id,
                            "native_thread": binding.thread_id,
                            "native_turn": self.state.initial_turn,
                        }),
                        json!({
                            "delivery_id": sending.delivery_id,
                            "possibly_sent": true,
                            "primary_idle": true,
                            "initial_turn_terminal": self.state.initial_done,
                            "idle_after_terminal": self.state.idle_after_terminal,
                            "idle_query_confirmed": self.state.idle_query_confirmed,
                            "thread_status": self.state.thread_status,
                            "active_turn": self.state.active_turn,
                            "active_flags": self.state.active_flags,
                            "pending_permission": self.state.pending_permission,
                            "automatic_retry": false,
                        }),
                    ))
                    .map_err(|e| e.to_string())?;
            }
            DeliveryDecision::Deferred(reason) => {
                let _ = reason;
            }
            DeliveryDecision::Blocked(reason) => {
                self.diag(format!("return blocked: {reason}"));
            }
            DeliveryDecision::NoRetry(reason) => {
                self.diag(format!("return not retried: {reason}"));
                if notification.state == notification_state::SENDING {
                    self.returned_unknown = true;
                }
            }
        }
        Ok(())
    }

    fn delivery_deferred_note(&self) -> Option<String> {
        if self.state.notification_id.is_none()
            || self.state.return_request_id.is_some()
            || self.state.continuation_done
        {
            return None;
        }
        if !self.primary_idle() {
            return Some(format!(
                "return retained: primary not confirmed idle ({})",
                self.busy_reason().unwrap_or_default()
            ));
        }
        None
    }

    /// Ask the native app-server for the live thread status when no idle status
    /// notification has arrived after the initial turn terminal.  This is a
    /// native status read, not a model turn or a poll of model output.
    fn maybe_probe_idle(&mut self) {
        if !self.state.initial_done
            || self.state.active_turn.is_some()
            || self.state.pending_permission
            || self.state.idle_after_terminal
            || self.state.idle_query_confirmed
        {
            return;
        }
        if self.state.idle_probe_id.is_some() {
            if self
                .state
                .idle_probe_at
                .map(|at| at.elapsed() > Duration::from_secs(3))
                .unwrap_or(false)
            {
                self.state.idle_probe_id = None;
                self.state.idle_probe_at = Some(Instant::now());
                self.diag("thread/read idle probe timed out; will retry");
            }
            return;
        }
        if self
            .state
            .idle_probe_at
            .map(|at| at.elapsed() < Duration::from_millis(400))
            .unwrap_or(false)
        {
            return;
        }
        let Some(binding) = self.state.binding.clone() else {
            return;
        };
        match self.codex.as_mut() {
            Some(session) => {
                match session.send_request(
                    "thread/read",
                    json!({"threadId": binding.thread_id, "includeTurns": false}),
                ) {
                    Ok(id) => {
                        self.state.idle_probe_id = Some(id);
                        self.state.idle_probe_at = Some(Instant::now());
                    }
                    Err(e) => {
                        self.state.fatal =
                            Some(format!("thread/read idle probe write failed: {e}"));
                    }
                }
            }
            None => {
                self.state.fatal = Some("no Codex session for idle probe".into());
            }
        }
    }

    fn primary_idle(&self) -> bool {
        self.state.active_turn.is_none()
            && self.state.thread_status == "idle"
            && self.state.thread_idle
            && self.state.active_flags.is_empty()
            && !self.state.pending_permission
            && self.state.initial_done
            && (self.state.idle_after_terminal || self.state.idle_query_confirmed)
    }

    fn busy_reason(&self) -> Option<String> {
        if let Some(turn) = &self.state.active_turn {
            return Some(format!("active turn {turn}"));
        }
        if !self.state.active_flags.is_empty() {
            return Some(format!("active flags {:?}", self.state.active_flags));
        }
        if self.state.pending_permission {
            return Some("pending permission/user input".into());
        }
        if self.state.thread_status != "idle" || !self.state.thread_idle {
            return Some(format!("thread status {}", self.state.thread_status));
        }
        if self.state.initial_done
            && !self.state.idle_after_terminal
            && !self.state.idle_query_confirmed
        {
            return Some("no confirmed idle status after the primary turn terminal".into());
        }
        None
    }

    fn mark_return_unknown(&mut self, reason: &str) {
        self.returned_unknown = true;
        if let Some(notification_id) = self.state.notification_id.clone() {
            let _ = self
                .owner
                .store_mut()
                .mark_notification_unknown(&notification_id, reason);
        }
        self.diag(format!("return Unknown: {reason}"));
    }

    fn timeout_finalize(&mut self) {
        let _ = self.owner.revoke_local(&self.work.id, "admitted run budget elapsed", "control-runtime-budget");
        self.state.revoked = true;
        self.diag(format!(
            "run deadline reached after {:?}; no automatic retry",
            self.config.timeout
        ));
        if let Some(notification_id) = self.state.notification_id.clone() {
            if let Ok(Some(notification)) = self.owner.store().load_notification(&notification_id) {
                if notification.state == notification_state::PENDING {
                    self.diag("return remains pending; primary did not reach confirmed idle in time");
                } else if notification.state == notification_state::SENDING {
                    self.mark_return_unknown("deadline reached after possibly-sent marker");
                }
            }
        }
        if let Some(worker) = self.state.worker.as_mut() {
            worker.kill();
            self.finalize_worker(WorkerEnd::Timeout);
        }
        if let Some(session) = self.codex.as_mut() {
            if let (Some(binding), Some(turn)) = (&self.state.binding, &self.state.active_turn) {
                let _ = session.send_request(
                    "turn/interrupt",
                    json!({"threadId": binding.thread_id, "turnId": turn}),
                );
            }
        }
    }

    fn finish(mut self) -> RunOutcome {
        // A host Stop is not a revocation, even if an unrelated fatal was
        // observed before the bounded run ended.  The fatal remains visible in
        // diagnostics, but this path never writes a work/grant revoke marker.
        if self.state.fatal.is_some() && !self.state.stop_requested {
            let _ = self.owner.revoke_local(&self.work.id, "native control failed; no further effects authorized", "control-runtime-failure");
            let _ = self.owner.store_mut().primary_phase(&self.work.id, self.revision.revision, "input", "unknown");
            self.state.revoked = true;
        }
        // Stop worker if still running; preserve a partial result once.  A
        // revoked/owner-stop terminal is distinct from the run deadline.
        if self.state.worker.is_some() {
            let end = if self.state.revoked {
                WorkerEnd::Revoked
            } else {
                WorkerEnd::OwnerStop
            };
            if let Some(worker) = self.state.worker.as_mut() {
                worker.kill();
            }
            self.finalize_worker(end);
        }
        let mut stderr_info = None;
        let mut codex_exit = None;
        if let Some(mut session) = self.codex.take() {
            session.close_stdin();
            let deadline = Instant::now() + Duration::from_secs(3);
            let mut status = session.try_wait();
            while status.is_none() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(40));
                status = session.try_wait();
            }
            if status.is_none() {
                session.kill();
                status = session.try_wait();
            }
            codex_exit = status.and_then(|s| s.code());
            stderr_info = Some(session.finish_stderr());
        }
        if let (Some(connection_id), Some(info)) = (self.state.connection_id.clone(), stderr_info) {
            if info.bytes > 0 {
                self.diag(format!(
                    "Codex stderr: {} bytes, summary={:?}",
                    info.bytes, info.summary
                ));
            }
            let _ = self.owner.store_mut().update_native_connection(
                &connection_id,
                None,
                None,
                None,
                if codex_exit.is_some() { "exited" } else { "unknown" },
            );
            let _ = self.owner.store_mut().insert_event(EventDraft::host(
                &self.work.id,
                "native.connection.ended",
                "control/owner",
                codex::ADAPTER_VERSION,
                json!({
                    "work_id": self.work.id,
                    "revision": self.revision.revision,
                    "native_connection": connection_id,
                }),
                json!({
                    "exit_code": codex_exit,
                    "stderr_bytes": info.bytes,
                    "stderr_summary": info.summary,
                    "stderr_truncated": info.truncated,
                    "stderr_complete": info.complete,
                }),
            ));
        }
        if let Some(attempt_id) = self.state.attempt_id.clone() {
            if let Ok(Some(attempt)) = self.owner.store().load_attempt(&attempt_id) {
                if matches!(
                    attempt.state.as_str(),
                    attempt_state::PRESEND | attempt_state::RUNNING
                ) {
                    let _ = self.owner.store_mut().finish_attempt(
                        &attempt_id,
                        attempt_state::UNKNOWN,
                        self.state.worker_exit_code,
                        Some("owner finished while worker state was not terminal"),
                    );
                }
            }
        }
        // If the run ended after a possibly-sent marker but before the native
        // receipt/terminal was classified, preserve Unknown rather than a
        // success-shaped pending/sending row.
        if let Some(notification_id) = self.state.notification_id.clone() {
            if let Ok(Some(notification)) = self.owner.store().load_notification(&notification_id) {
                if notification.state == notification_state::SENDING {
                    self.mark_return_unknown(
                        "owner finished while the return was possibly sent; no automatic retry",
                    );
                }
            }
        }
        let mut checks = Vec::new();
        let binding = self.state.binding.clone();
        let thread_id = binding.as_ref().map(|b| b.thread_id.clone());
        let assignment = self
            .state
            .assignment_id
            .as_ref()
            .and_then(|id| self.owner.store().load_assignment(id).ok().flatten());
        let attempt = self
            .state
            .attempt_id
            .as_ref()
            .and_then(|id| self.owner.store().load_attempt(id).ok().flatten());
        let result = self
            .state
            .result_id
            .as_ref()
            .and_then(|id| {
                self.owner
                    .store()
                    .result_for_assignment(
                        &assignment.as_ref().map(|a| a.id.clone()).unwrap_or_default(),
                    )
                    .ok()
                    .flatten()
                    .filter(|r| &r.id == id)
            });
        let notification = self
            .state
            .notification_id
            .as_ref()
            .and_then(|id| self.owner.store().load_notification(id).ok().flatten());
        let continuation = self
            .state
            .continuation_id
            .as_ref()
            .and_then(|id| self.owner.store().load_continuation(id).ok().flatten());
        let current_grant = self
            .owner
            .store()
            .load_grant_for_revision(&self.work.id, self.revision.revision)
            .ok()
            .flatten();
        checks.push(check(
            "logical_work_separate_from_native_thread",
            thread_id
                .as_deref()
                .map(|t| t != self.work.id)
                .unwrap_or(false),
            format!("work={} thread={:?}", self.work.id, thread_id),
        ));
        checks.push(check(
            "immutable_binding_present",
            binding.is_some() && assignment.is_some(),
            "binding and assignment persisted".into(),
        ));
        let inspection = self.owner.store().inspect(&self.work.id).ok();
        let assignment_count = inspection
            .as_ref()
            .map(|v| v.assignments.len())
            .unwrap_or(0);
        let attempt_count = inspection.as_ref().map(|v| v.attempts.len()).unwrap_or(0);
        checks.push(check(
            "one_assignment_one_dispatch",
            current_grant.as_ref().map(|g| g.used_assignments == 1).unwrap_or(false)
                && assignment_count == 1
                && attempt_count == 1,
            format!(
                "used_assignments={:?} assignments={assignment_count} attempts={attempt_count}",
                current_grant.as_ref().map(|g| g.used_assignments)
            ),
        ));
        checks.push(check(
            "fast_assignment_ack",
            self.state.assignment_ack_ms.map(|ms| ms <= 2000).unwrap_or(false),
            format!("ack_ms={:?} (ack is response write, not worker completion)", self.state.assignment_ack_ms),
        ));
        checks.push(check(
            "worker_result_useful",
            result.as_ref().map(|r| r.status == result_state::USEFUL).unwrap_or(false),
            format!(
                "result={:?}",
                result.as_ref().map(|r| (&r.status, r.bytes))
            ),
        ));
        checks.push(check(
            "durable_notification_exists",
            notification.is_some(),
            format!(
                "notification={:?}",
                notification.as_ref().map(|n| (&n.state, &n.delivery_id))
            ),
        ));
        checks.push(check(
            "return_only_when_idle",
            self.state.delivered_while_idle
                || notification
                    .as_ref()
                    .map(|n| n.state == notification_state::PENDING)
                    .unwrap_or(false),
            format!(
                "delivered_while_idle={} busy={:?}",
                self.state.delivered_while_idle,
                self.busy_reason()
            ),
        ));
        checks.push(check(
            "same_thread_continuation",
            continuation
                .as_ref()
                .map(|c| Some(&c.native_thread) == thread_id.as_ref())
                .unwrap_or(false),
            format!(
                "thread={:?} continuation={:?}",
                thread_id,
                continuation.as_ref().map(|c| &c.native_thread)
            ),
        ));
        checks.push(check(
            "native_function_output_observed",
            self.state.notification_observed,
            format!(
                "notification_state={:?}",
                notification.as_ref().map(|n| &n.state)
            ),
        ));
        let final_text = continuation
            .as_ref()
            .and_then(|c| c.final_text.clone())
            .or_else(|| {
                self.state
                    .return_turn
                    .as_ref()
                    .and_then(|t| self.state.turn_texts.get(t).cloned())
            })
            .or_else(|| {
                // A direct general outcome has no continuation.  Its truthful
                // text is the completed initial primary turn; the absence of an
                // assignment/result must remain an absence, not a made-up id.
                if self.config.general
                    && self.state.initial_status.as_deref() == Some("completed")
                    && self.state.assignment_id.is_none()
                    && self.state.tool_call_seen_ms.is_none()
                {
                    self.state
                        .initial_turn
                        .as_ref()
                        .and_then(|t| self.state.turn_texts.get(t).cloned())
                } else {
                    None
                }
            });
        let (useful_continuation, candidate_detail) =
            candidate_usefulness(&self.config.expected_tokens, final_text.as_deref());
        checks.push(check(
            "candidate_useful_continuation",
            useful_continuation,
            candidate_detail,
        ));
        checks.push(check(
            "no_automatic_retry_observed",
            !self.returned_unknown,
            "no second return was attempted after a possibly-sent marker".into(),
        ));
        checks.push(check(
            "permission_denials_surfaced_not_bypassed",
            self.state.permission_denied_events == 0 || !self.state.denials.is_empty(),
            format!(
                "denial_events={} recorded={:?}",
                self.state.permission_denied_events,
                self.state.denials
            ),
        ));
        let mut outcome = RunOutcome {
            direct_outcome: self.direct_outcome_observed() && self.state.fatal.is_none() && !self.state.revoked,
            work_id: self.work.id.clone(),
            binding_id: binding.as_ref().map(|b| b.id.clone()),
            thread_id,
            assignment_id: self.state.assignment_id.clone(),
            attempt_id: self.state.attempt_id.clone(),
            result_id: self.state.result_id.clone(),
            notification_id: self.state.notification_id.clone(),
            continuation_id: self.state.continuation_id.clone(),
            assignment_ack_ms: self.state.assignment_ack_ms,
            worker_started: self.state.worker_started,
            worker_exit_code: self.state.worker_exit_code,
            result_status: result.as_ref().map(|r| r.status.clone()),
            notification_state: notification.as_ref().map(|n| n.state.clone()),
            continuation_state: continuation.as_ref().map(|c| c.state.clone()),
            primary_final_text: final_text.clone(),
            checks,
            diagnostics: {
                let mut d = self.state.diagnostics.clone();
                if let Some(fatal) = &self.state.fatal {
                    d.push(format!("fatal: {fatal}"));
                }
                if let Some(disposition) = self.state.stop_disposition {
                    d.push(format!(
                        "stop: requested=true disposition={disposition:?} work_revoked={} automatic_retry=false",
                        self.state.revoked
                    ));
                }
                d
            },
            proof_path: None,
            elapsed_ms: self.started.elapsed().as_millis().min(i64::MAX as u128) as i64,
        };
        outcome.proof_path = self.write_proof(&outcome, result.as_ref(), notification.as_ref(), continuation.as_ref(), attempt.as_ref());
        outcome
    }

    fn write_proof(
        &self,
        outcome: &RunOutcome,
        result: Option<&ResultArtifact>,
        notification: Option<&Notification>,
        continuation: Option<&Continuation>,
        attempt: Option<&Attempt>,
    ) -> Option<String> {
        std::fs::create_dir_all(&self.config.proof_dir).ok()?;
        let path = self
            .config
            .proof_dir
            .join(format!("{}-{}.json", outcome.work_id, now_ms()));
        let binding = self.state.binding.as_ref();
        let proof = json!({
            "schema": "fractal.control.proof.v1",
            "work_id": outcome.work_id,
            "revision": self.revision.revision,
            "binding": binding,
            "assignment_id": outcome.assignment_id,
            "attempt": attempt,
            "result": result.map(|r| json!({
                "id": r.id,
                "status": r.status,
                "bytes": r.bytes,
                "sha256": r.sha256,
                "reason": r.reason,
                "text": r.text,
            })),
            "notification": notification.map(|n| json!({
                "id": n.id,
                "state": n.state,
                "delivery_id": n.delivery_id,
                "target_thread": n.target_thread,
                "sending_at_ms": n.sending_at_ms,
                "accepted_at_ms": n.accepted_at_ms,
                "observed_at_ms": n.observed_at_ms,
                "continued_at_ms": n.continued_at_ms,
            })),
            "continuation": continuation.map(|c| json!({
                "id": c.id,
                "native_thread": c.native_thread,
                "turn_id": c.turn_id,
                "parent_turn": c.parent_turn,
                "root_turn": c.root_turn,
                "state": c.state,
                "final_text": c.final_text,
            })),
            "checks": outcome.checks,
            "diagnostics": outcome.diagnostics,
            "elapsed_ms": outcome.elapsed_ms,
            "retention": {
                "raw_rpc_retained": false,
                "raw_stdout_retained": false,
                "chain_of_thought_retained": false,
                "native_profile_read": false,
                "note": "bounded final task data, allowlisted metadata and this proof only"
            }
        });
        std::fs::write(&path, serde_json::to_vec_pretty(&proof).ok()?).ok()?;
        Some(path.display().to_string())
    }
}

fn result_payload(
    delivery_id: &str,
    work: &Work,
    revision: &Revision,
    result: &ResultArtifact,
) -> String {
    let text = format!(
        "FRACTAL_CONTROL_RESULT\n\
         origin_kind: delegated_result\n\
         delivery_id: {delivery_id}\n\
         work_id: {}\n\
         revision: {}\n\
         assignment_id: {}\n\
         result_id: {}\n\
         result_status: {}\n\
         result_sha256: {}\n\
         result:\n{}",
        work.id, revision.revision, result.assignment_id, result.id, result.status, result.sha256, result.text
    );
    truncate_utf8(&text, 20 * 1024)
}

fn forbidden_argument_field(payload: &Value) -> Option<String> {
    let Some(object) = payload.as_object() else {
        return Some("arguments must be a JSON object with only a task field".into());
    };
    let mut forbidden = Vec::new();
    for key in object.keys() {
        if key != "task" {
            forbidden.push(key.clone());
        }
    }
    if forbidden.is_empty() {
        None
    } else {
        Some(format!(
            "authority/route fields are not accepted from model arguments: {}",
            forbidden.join(", ")
        ))
    }
}

fn notification_grant_id(notification: &Notification, owner: &Owner) -> Result<String, ControlError> {
    let assignment = owner
        .store()
        .load_assignment(&notification.assignment_id)?
        .ok_or_else(|| ControlError::NotFound("notification assignment not found".into()))?;
    Ok(assignment.grant_id)
}

fn error_message(error: &Value) -> String { crate::evidence::safe_native_error(error) }

fn check(name: &str, passed: bool, detail: String) -> Check {
    Check {
        name: name.to_string(),
        passed,
        detail,
    }
}

/// Candidate usefulness is only assessed when the host supplied an expected
/// token oracle.  Without one the honest value is not_assessed and not passed;
/// the general path never invents synthetic expected tokens.
fn candidate_usefulness(
    expected_tokens: &[String],
    final_text: Option<&str>,
) -> (bool, String) {
    let final_present = final_text.map(|t| !t.trim().is_empty()).unwrap_or(false);
    if expected_tokens.is_empty() {
        return (
            false,
            format!(
                "not_assessed: no expected-token oracle; expected_tokens=[] final_present={final_present} (candidate check, not Sol acceptance)"
            ),
        );
    }
    let expected_hits = expected_tokens
        .iter()
        .filter(|t| final_text.unwrap_or("").contains(t.as_str()))
        .count();
    let useful = expected_hits == expected_tokens.len() && final_present;
    (
        useful,
        format!(
            "expected_tokens={expected_tokens:?} hits={expected_hits} final_present={final_present} (candidate check, not Sol acceptance)"
        ),
    )
}

fn private_origin_item_supported(kind: &str) -> bool {
    matches!(kind, "userMessage"|"agentMessage"|"functionCallOutput"|"dynamicToolCall"|"reasoning")
}

#[cfg(test)]
mod private_origin_tests {
    use super::*;
    #[test]
    fn ordinary_native_input_is_not_autonomous_activity() {
        assert!(private_origin_item_supported("userMessage"));
        assert!(private_origin_item_supported("dynamicToolCall"));
        assert!(!private_origin_item_supported("collabAgentToolCall"));
        assert!(!private_origin_item_supported("unknown"));
    }
}

#[cfg(test)]
#[path = "runtime_tests.rs"]
mod revoke_scope_tests;

#[cfg(test)]
mod general_runtime_tests {
    use super::*;

    #[test]
    fn direct_outcome_is_completed_general_primary_without_effect() {
        assert!(is_direct_initial_outcome(
            true,
            Some("completed"),
            false,
            false,
            false
        ));
        assert!(!is_direct_initial_outcome(
            false,
            Some("completed"),
            false,
            false,
            false
        ));
        assert!(!is_direct_initial_outcome(
            true,
            None,
            false,
            false,
            false
        ));
        assert!(!is_direct_initial_outcome(
            true,
            Some("failed"),
            false,
            false,
            false
        ));
        assert!(!is_direct_initial_outcome(
            true,
            Some("completed"),
            true,
            false,
            false
        ));
        assert!(!is_direct_initial_outcome(
            true,
            Some("completed"),
            false,
            true,
            false
        ));
        assert!(!is_direct_initial_outcome(
            true,
            Some("completed"),
            false,
            false,
            true
        ));
    }

    #[test]
    fn stop_classification_distinguishes_observed_facts_without_revoke() {
        assert_eq!(
            classify_stop(false, true, true, true, true),
            StopDisposition::NotRequested
        );
        assert_eq!(
            classify_stop(true, false, false, false, false),
            StopDisposition::BeforeAttempt
        );
        assert_eq!(
            classify_stop(true, true, false, false, false),
            StopDisposition::AttemptNotStarted
        );
        assert_eq!(
            classify_stop(true, true, true, false, false),
            StopDisposition::WorkerLive
        );
        assert_eq!(
            classify_stop(true, true, true, true, false),
            StopDisposition::WorkerFinished
        );
        assert_eq!(
            classify_stop(true, true, true, true, true),
            StopDisposition::ReturnPossiblySent
        );
    }

    #[test]
    fn candidate_usefulness_without_oracle_is_not_assessed() {
        let (passed, detail) = candidate_usefulness(&[], Some("direct answer"));
        assert!(!passed);
        assert!(detail.contains("not_assessed"));
        assert!(!detail.contains("hits="));
    }

    #[test]
    fn candidate_usefulness_with_oracle_still_checks_tokens() {
        let tokens = vec!["A".to_string(), "B".to_string()];
        let (passed, detail) = candidate_usefulness(&tokens, Some("A and B"));
        assert!(passed);
        assert!(detail.contains("hits=2"));
        let (passed, _) = candidate_usefulness(&tokens, Some("A only"));
        assert!(!passed);
    }
}
