//! Control authority bridge and general Codex(read-only)→dsh(workspace-write)
//! coordinator.
//!
//! A single thread owns the control `OwnerLease`. It issues a trusted control
//! work/revision/grant from a typed host WorkRequest, waits until the host has
//! durably recorded the real work IDs, then runs the existing proven
//! `control::Runtime` over exactly that work. Native children are host-owned by
//! control's OwnedProcess/job primitives. Revoke intent is written through the
//! existing marker door so it reaches a live runtime without a second writer.

use fractal_control::authority::Owner;
use fractal_control::codex::CodexConfig;
use fractal_control::dsh::DshConfig;
use fractal_control::model::{FilesystemRights, RunOutcome, StartRequest};
use fractal_control::runtime::{Runtime, RuntimeConfig};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

/// Shipped native overlays. They contain profile composition only (no
/// credentials or permission overrides) and are resolved relative to the
/// installation, never from the development tree.
pub const NATIVE_OVERLAY_RESOURCE: &str = "native/headless-architect.patch.yml";
pub const LOCAL_OVERLAY_RESOURCE: &str = "native/native-consumer.patch.yml";

/// Resolve one runtime path: explicit environment setting, then a
/// caller-supplied installation-relative discovery, then empty. An empty value
/// is rejected by the owning configuration (`DshConfig::validate`), which names
/// the missing setting instead of silently using a developer path.
fn configured_path(name: &str, discover: impl FnOnce() -> Option<PathBuf>) -> PathBuf {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(discover)
        .unwrap_or_default()
}

#[derive(Clone, Debug)]
pub struct GeneralWorkRequest {
    pub request_id: String,
    pub project_label: String,
    pub project_root: PathBuf,
    pub goal: String,
    pub criteria: String,
    pub requested_model: String,
    pub requested_effort: String,
    pub timeout: Duration,
    pub zones: Vec<String>,
    pub session_trust: bool,
    pub explicit_authorization: bool,
    pub addressed: Option<fractal_control::model::AddressedPrimary>,
    /// Declared causal basis read before this work starts. Filled work_id after
    /// minting; empty stays `missing_basis`/not_causal.
    pub basis: Vec<crate::source_impact::BasisLink>,
    /// Real `fgraph impact ... --json` envelope supplied with the start. It is
    /// classified before dispatch and persisted as a bounded typed event.
    pub impact: Option<serde_json::Value>,
}

#[derive(Debug)]
pub enum BridgeCommand {
    Issue(GeneralWorkRequest),
    Run { work_id: String, stop: Arc<AtomicBool> },
    Revoke { work_id: String, reason: String },
    CommitReturn {
        work_id: String,
        logical_session_id: String,
        native_thread_id: String,
        primary_idle: bool,
        pending_permission: bool,
        binding_attached: bool,
        criteria: String,
        /// Empty delivers to the frozen origin thread. A non-empty value is the
        /// already confirmed replacement dsh thread and is never written over
        /// the origin.
        replacement_thread: String,
        /// Selected dsh has no native id yet; the result is its first input.
        prepared_first_input: bool,
        /// Host-owned backend generation the first input is bound to.
        connection_epoch: u64,
        reply: Sender<ReturnPermit>,
    },
    /// The dsh process reported its own session id for a first input that was
    /// already committed. Does not invent an id and does not send again.
    AttachReturnRecipient {
        notification_id: String,
        thread_id: String,
        provider: String,
        attempt_id: String,
        connection_epoch: u64,
        reply: Sender<Result<(), String>>,
    },
    /// Record one confirmed Codex→dsh binding. Does not send the result.
    ConfirmAddressedReplacement {
        confirmation: fractal_control::model::ConfirmedAddressedReplacement,
        reply: Sender<Result<(), String>>,
    },
    /// Separate explicit right to read a previously stored result on the
    /// current binding. Does not copy the result body.
    AuthorizeStoredRead {
        work_id: String,
        logical_session_id: String,
        live_thread: String,
        live_provider: String,
        reply: Sender<Result<fractal_control::model::ResultRef, String>>,
    },
    NoteReturn {
        notification_id: String,
        phase: String,
        thread_id: String,
        turn_id: String,
        detail: String,
        provider: String,
        attempt_id: String,
        connection_epoch: u64,
        reply: Sender<Result<String, String>>,
    },
    /// Read one addressed inbox row as the exact recipient. The control owner
    /// resolves the binding connection and records `read_at_ms`; the host never
    /// invents a recipient identity.
    ReadAddressed {
        work_id: String,
        logical_session_id: String,
        delivery_id: Option<String>,
        /// Current live native thread. The stored delivery thread is not a
        /// substitute for this binding.
        live_thread: String,
        live_provider: String,
        reply: Sender<Result<fractal_control::model::AddressedRead, String>>,
    },
    /// Persist one bounded source-impact basis event for a work. The payload
    /// carries hashes/classification only; the excerpt body is never stored.
    RecordBasis {
        work_id: String,
        impact: serde_json::Value,
        reply: Sender<Result<(), String>>,
    },
    Shutdown,
}

#[derive(Debug)]
pub enum ReturnPermit {
    Deliver { notification_id: String, payload: String, thread_id: String },
    Defer(String),
    Block(String),
    NoRetry(String),
}

#[derive(Debug)]
pub enum BridgeEvent {
    Ready,
    Issued { request_id: String, work_id: String, revision: u64, grant_id: String },
    IssueFailed { request_id: String, code: String, message: String },
    RunFailed { work_id: String, code: String, message: String },
    Finished { work_id: String, outcome: RunOutcome },
    Revoked { work_id: String, adopted: bool, message: String },
    Fatal { message: String },
}

pub struct Bridge {
    pub tx: Sender<BridgeCommand>,
    pub rx: Receiver<BridgeEvent>,
}

/// Read-only control inspection runs off the serial authority/native pump.
pub struct Observer {
    tx: mpsc::SyncSender<String>,
    pub rx: Receiver<(String, Result<fractal_control::store::InspectView, String>)>,
}
impl Observer {
    pub fn start(home: &Path) -> Result<Self, String> {
        let (tx, requests) = mpsc::sync_channel::<String>(1);
        let (results, rx) = mpsc::sync_channel(1);
        let home = home.to_path_buf();
        thread::Builder::new().name("fractal-control-observer".into()).spawn(move || {
            while let Ok(id) = requests.recv() {
                let result = inspect_work(&home, &id).map_err(|e| e.to_string());
                if results.send((id, result)).is_err() { break; }
            }
        }).map_err(|e| e.to_string())?;
        Ok(Self { tx, rx })
    }
    pub fn request(&self, id: &str) -> bool { self.tx.try_send(id.to_string()).is_ok() }
}

pub fn start(home: &Path) -> Result<Bridge, String> {
    let (cmd_tx, cmd_rx) = mpsc::channel();
    let (event_tx, event_rx) = mpsc::channel();
    let home = home.to_path_buf();
    thread::Builder::new()
        .name("fractal-control-bridge".into())
        .spawn(move || bridge_loop(home, cmd_rx, event_tx))
        .map_err(|e| format!("cannot start control bridge: {e}"))?;
    let bridge = Bridge { tx: cmd_tx, rx: event_rx };
    match bridge.rx.recv_timeout(Duration::from_secs(20)) {
        Ok(BridgeEvent::Ready) => Ok(bridge),
        Ok(BridgeEvent::Fatal { message }) => Err(message),
        Ok(other) => Err(format!("unexpected control bridge startup event: {other:?}")),
        Err(_) => Err("control bridge did not acquire OwnerLease within 20s".into()),
    }
}

pub fn codex_config(home: &Path, project: &Path, model: &str, effort: &str) -> CodexConfig {
    let _ = home;
    CodexConfig {
        exe: configured_path("FRACTAL_CODEX_EXE", || crate::install::find_executable("codex.exe")),
        home: selected_codex_home(&std::env::args().collect::<Vec<_>>(), std::env::var_os("FRACTAL_CODEX_HOME")),
        cwd: project.to_path_buf(),
        model: (!model.is_empty()).then(|| model.to_string()),
        effort: (!effort.is_empty()).then(|| effort.to_string()),
        sandbox: "read-only".into(),
        approval_policy: "on-request".into(),
    }
}

fn selected_codex_home(args: &[String], configured: Option<std::ffi::OsString>) -> PathBuf {
    let arg = args.iter().enumerate().find_map(|(i, arg)| {
        arg.strip_prefix("--codex-home=").filter(|v| !v.is_empty()).map(PathBuf::from)
            .or_else(|| (arg == "--codex-home").then(|| args.get(i + 1).filter(|v| !v.is_empty()).map(PathBuf::from)).flatten())
    });
    arg.or_else(|| configured.filter(|v| !v.is_empty()).map(PathBuf::from))
        .unwrap_or_else(default_codex_home)
}

/// Ordinary per-user Codex profile. The selected architecture profile is passed
/// explicitly with `--codex-home`/`FRACTAL_CODEX_HOME`; the fallback is the
/// standard per-user location, not a developer-specific directory.
fn default_codex_home() -> PathBuf {
    crate::install::user_home().map(|home| home.join(".codex")).unwrap_or_default()
}

#[cfg(test)]
mod selection_tests {
    use super::*;
    #[test]
    fn private_work_uses_explicit_child_only_codex_home_before_environment_default() {
        assert_eq!(selected_codex_home(&["--codex-home".into(), "C:/owned-test-profile".into()], Some("C:/env-profile".into())), PathBuf::from("C:/owned-test-profile"));
        assert_eq!(selected_codex_home(&[], Some("C:/env-profile".into())), PathBuf::from("C:/env-profile"));
    }

    /// Regression guard for the audit finding: no runtime default may point
    /// back into the developer checkout or one administrator's home.
    #[test]
    fn runtime_defaults_leave_the_development_tree() {
        let source = include_str!("work.rs");
        for needle in [
            concat!("C:\\Users", "\\admin\\"),
            concat!("fractal", "\\dev\\"),
            concat!("dev/", "sol/"),
        ] {
            assert!(!source.contains(needle), "development path remains in runtime defaults: {needle}");
        }
    }

    #[test]
    fn shipped_overlay_names_are_installation_relative() {
        assert_eq!(NATIVE_OVERLAY_RESOURCE, "native/headless-architect.patch.yml");
        assert_eq!(LOCAL_OVERLAY_RESOURCE, "native/native-consumer.patch.yml");
        assert!(!NATIVE_OVERLAY_RESOURCE.contains(':'));
        assert!(!LOCAL_OVERLAY_RESOURCE.contains(':'));
    }
}

pub fn dsh_config(project: &Path) -> DshConfig {
    DshConfig {
        cmd: configured_path("FRACTAL_DSH_CMD", || {
            crate::install::find_executable("dsh.cmd")
                .or_else(|| crate::install::find_executable("dsh.exe"))
        }),
        home: configured_path("FRACTAL_DSH_HOME", || crate::install::find_dir("dsh-home")),
        cwd: project.to_path_buf(),
        additional_dirs: Vec::new(),
        native_patch: configured_path("FRACTAL_DSH_NATIVE_PATCH", || {
            crate::install::find_resource(NATIVE_OVERLAY_RESOURCE)
        }),
        local_patch: configured_path("FRACTAL_DSH_LOCAL_PATCH", || {
            crate::install::find_resource(LOCAL_OVERLAY_RESOURCE)
        }),
        permission_mode: "workspace-write".into(),
        approval_policy: "never".into(),
    }
}

fn bridge_loop(home: PathBuf, rx: Receiver<BridgeCommand>, tx: Sender<BridgeEvent>) {
    let mut owner = match Owner::open(&home) {
        Ok(owner) => owner,
        Err(e) => {
            let _ = tx.send(BridgeEvent::Fatal { message: format!("control OwnerLease open failed: {e}") });
            return;
        }
    };
    let _ = tx.send(BridgeEvent::Ready);
    let mut pending: Option<(String, GeneralWorkRequest)> = None;
    while let Ok(command) = rx.recv() {
        match command {
            BridgeCommand::Issue(req) => {
                if req.addressed.is_some() {
                    if let Err(error) = dsh_config(&req.project_root).validate() {
                        let _ = tx.send(BridgeEvent::IssueFailed {
                            request_id: req.request_id,
                            code: "worker_unavailable".into(),
                            message: format!("official dsh is not runnable; no grant issued: {error}"),
                        });
                        continue;
                    }
                }
                if req.addressed.as_ref().is_some_and(|a| a.provider != "codex") {
                    let _ = tx.send(BridgeEvent::IssueFailed {
                        request_id: req.request_id,
                        code: "unsupported_primary".into(),
                        message: "addressed issue received a non-Codex primary; no grant".into(),
                    });
                    continue;
                }
                let zones = if req.zones.is_empty() { "whole".to_string() } else { req.zones.join(",") };
                let scope = if let Some(addressed) = &req.addressed {
                    format!(
                        "addressed-return-v1: logical {} thread {} producer {}; one dsh assignment; no further delegation; zones={zones}",
                        addressed.logical_session_id, addressed.native_thread_id, addressed.producer
                    )
                } else {
                    "codex-dsh-private-v1: one exact whole task; no model-authored subtask authority".to_string()
                };
                let primary = req.addressed.as_ref().map(|a| a.provider.clone()).unwrap_or_else(|| "codex".into());
                let start = StartRequest {
                    project: req.project_label.clone(),
                    cwd: req.project_root.clone(),
                    scope,
                    allowed_task: req.goal.clone(),
                    destination: "dsh".into(),
                    primary,
                    max_assignments: 1,
                    continuation: true,
                    authority: "trusted-direct-user:work.start".into(),
                    requested_model: (!req.requested_model.is_empty()).then_some(req.requested_model.clone()),
                    requested_effort: (!req.requested_effort.is_empty()).then_some(req.requested_effort.clone()),
                    worker_filesystem: FilesystemRights::WorkspaceWrite,
                    logical_session_id: req.addressed.as_ref().map(|a| a.logical_session_id.clone()).unwrap_or_default(),
                    native_thread_id: req.addressed.as_ref().map(|a| a.native_thread_id.clone()).unwrap_or_default(),
                    producer: req.addressed.as_ref().map(|a| a.producer.clone()).unwrap_or_default(),
                    zones: req.zones.clone(),
                    session_trust: req.session_trust,
                    explicit_authorization: req.explicit_authorization,
                };
                match owner.issue_work(&start) {
                    Ok(view) => {
                        let request_id = req.request_id.clone();
                        pending = Some((view.work.id.clone(), req));
                        let _ = tx.send(BridgeEvent::Issued {
                            request_id,
                            work_id: view.work.id,
                            revision: view.revision.revision,
                            grant_id: view.grant.id,
                        });
                    }
                    Err(e) => {
                        let _ = tx.send(BridgeEvent::IssueFailed {
                            request_id: req.request_id,
                            code: "work_admission_failed".into(),
                            message: e.to_string(),
                        });
                    }
                }
            }
            BridgeCommand::Run { work_id, stop } => {
                if !pending.as_ref().is_some_and(|(id, _)| id == &work_id) {
                    let _ = tx.send(BridgeEvent::RunFailed {
                        work_id,
                        code: "work_not_issued".into(),
                        message: "Run identity does not match the pending issued work".into(),
                    });
                    continue;
                }
                let (_, req) = pending.take().unwrap();
                let config = RuntimeConfig {
                    codex: codex_config(&home, &req.project_root, &req.requested_model, &req.requested_effort),
                    dsh: dsh_config(&req.project_root),
                    timeout: req.timeout,
                    primary_extra: req.criteria,
                    expected_tokens: Vec::new(),
                    proof_dir: home.join("proof"),
                    general: true,
                    addressed: req.addressed.clone(),
                    stop: Some(stop),
                };
                let runtime = match Runtime::new(&mut owner, &work_id, config) {
                    Ok(runtime) => runtime,
                    Err(e) => {
                        let _ = tx.send(BridgeEvent::RunFailed {
                            work_id: work_id.clone(),
                            code: "runtime_preflight_failed".into(),
                            message: e.to_string(),
                        });
                        continue;
                    }
                };
                let outcome = runtime.run();
                let _ = tx.send(BridgeEvent::Finished { work_id, outcome });
            }
            BridgeCommand::Revoke { work_id, reason } => {
                match owner.revoke_local(&work_id, &reason, "trusted-cli:revoke") {
                    Ok(report) => {
                        let _ = tx.send(BridgeEvent::Revoked {
                            work_id,
                            adopted: report.changed || report.revoked_at_ms > 0,
                            message: format!(
                                "assignments={} notifications={}",
                                report.assignments_marked_revoked, report.notifications_blocked
                            ),
                        });
                    }
                    Err(e) => {
                        let _ = tx.send(BridgeEvent::Revoked {
                            work_id,
                            adopted: false,
                            message: e.to_string(),
                        });
                    }
                }
            }
            BridgeCommand::CommitReturn { work_id, logical_session_id, native_thread_id, primary_idle, pending_permission, binding_attached, criteria, replacement_thread, prepared_first_input, connection_epoch, reply } => {
                let permit = commit_return(&mut owner, &work_id, &logical_session_id, &native_thread_id, primary_idle, pending_permission, binding_attached, &criteria, &replacement_thread, prepared_first_input, connection_epoch);
                let _ = reply.send(permit);
            }
            BridgeCommand::AttachReturnRecipient { notification_id, thread_id, provider, attempt_id, connection_epoch, reply } => {
                let result = owner.store_mut()
                    .attach_pending_recipient(&notification_id, &thread_id, &provider, &attempt_id, connection_epoch)
                    .map_err(control_detail);
                let _ = reply.send(result);
            }
            BridgeCommand::ConfirmAddressedReplacement { confirmation, reply } => {
                let result = owner.store_mut().confirm_addressed_replacement(&confirmation).map_err(control_detail);
                let _ = reply.send(result);
            }
            BridgeCommand::AuthorizeStoredRead { work_id, logical_session_id, live_thread, live_provider, reply } => {
                let result = (|| -> Result<fractal_control::model::ResultRef, String> {
                    let view = owner.inspect(&work_id).map_err(|error| error.to_string())?;
                    let delivery = view.addressed_deliveries.iter().find(|delivery| {
                        delivery.logical_session_id == logical_session_id && delivery.recipient_work_id == work_id
                    }).ok_or_else(|| "not_recipient".to_string())?;
                    owner.store_mut()
                        .authorize_prior_result_read_for(&delivery.id, &delivery.recipient_id, &live_thread, &live_provider)
                        .map_err(control_detail)
                })();
                let _ = reply.send(result);
            }
            BridgeCommand::NoteReturn { notification_id, phase, thread_id, turn_id, detail, provider, attempt_id, connection_epoch, reply } => {
                let result = note_return_with(&mut owner, &notification_id, &phase, &thread_id, &turn_id, &detail, &provider, &attempt_id, connection_epoch);
                let _ = reply.send(result);
            }
            BridgeCommand::ReadAddressed { work_id, logical_session_id, delivery_id, live_thread, live_provider, reply } => {
                let result = (|| -> Result<fractal_control::model::AddressedRead, String> {
                    if live_thread.trim().is_empty() {
                        return Err("not_attached".into());
                    }
                    let view = owner.inspect(&work_id).map_err(|error| error.to_string())?;
                    let delivery = view.addressed_deliveries.iter()
                        .find(|delivery| {
                            delivery.logical_session_id == logical_session_id
                                && delivery.recipient_work_id == work_id
                                && delivery_id.as_deref().is_none_or(|id| id == delivery.id)
                        })
                        .ok_or_else(|| "not_recipient".to_string())?
                        .clone();
                    let origin_binding = live_thread == delivery.target_thread
                        && (live_provider.is_empty() || live_provider == "codex");
                    let (connection, thread) = if origin_binding {
                        let binding = view.bindings.iter()
                            .find(|binding| binding.thread_id == delivery.target_thread && !binding.connection_id.trim().is_empty())
                            .ok_or_else(|| "not_recipient".to_string())?;
                        (binding.connection_id.clone(), binding.thread_id.clone())
                    } else if owner.store().prior_result_read_authorized_for(&delivery.id, &live_thread, &live_provider).map_err(control_detail)? {
                        (delivery.target_connection.clone(), live_thread.clone())
                    } else {
                        return Err("prior_result_unauthorized".into());
                    };
                    owner.store_mut()
                        .read_addressed_delivery_for(&delivery.id, &delivery.recipient_id, &connection, &thread, &live_provider)
                        .map_err(control_detail)
                })();
                let _ = reply.send(result);
            }
            BridgeCommand::RecordBasis { work_id, impact, reply } => {
                let mut projected = impact;
                if let Some(fragment) = projected.get_mut("fragment").and_then(|value| value.as_object_mut()) {
                    // Bounded fact: hashes/classification only, never the excerpt body.
                    fragment.remove("excerpt");
                }
                let refs = serde_json::json!({
                    "schema": crate::source_impact::SCHEMA,
                    "revision": crate::source_impact::REVISION,
                });
                let result = owner.store_mut()
                    .insert_event(fractal_control::evidence::EventDraft::host(
                        &work_id,
                        crate::source_impact::SCHEMA,
                        "fractal-host",
                        crate::source_impact::REVISION,
                        refs,
                        projected,
                    ))
                    .map_err(|error| error.to_string());
                let _ = reply.send(result);
            }
            BridgeCommand::Shutdown => break,
        }
    }
    drop(owner);
}

fn control_detail(error: fractal_control::ControlError) -> String {
    match error {
        fractal_control::ControlError::Authority(message)
        | fractal_control::ControlError::Conflict(message)
        | fractal_control::ControlError::NotFound(message) => message,
        other => other.to_string(),
    }
}

fn commit_return(
    owner: &mut Owner,
    work_id: &str,
    session: &str,
    thread: &str,
    idle: bool,
    permission: bool,
    attached: bool,
    criteria: &str,
    replacement: &str,
    prepared_first: bool,
    connection_epoch: u64,
) -> ReturnPermit {
    use fractal_control::model::revision_state;
    use fractal_control::route::{admit_return, ReturnAction, ReturnQuery};
    if let Err(error) = owner.apply_revoke_markers() {
        return ReturnPermit::Block(format!("revoke marker inspection failed before return; no send: {error}"));
    }
    let notes = match owner.store().notifications_for_work(work_id) {
        Ok(notes) => notes,
        Err(error) => return ReturnPermit::Block(error.to_string()),
    };
    let target_connection = format!("logical:{session}");
    let Some(note) = notes.iter().rev().find(|n| n.target_connection == target_connection && n.target_thread == thread) else {
        return ReturnPermit::Block("notification target does not match the frozen logical primary".into());
    };
    let work = owner.store().load_work(work_id).ok().flatten();
    let revision = owner.store().load_current_revision(work_id).ok().flatten();
    let assignment = owner.store().load_assignment(&note.assignment_id).ok().flatten();
    if assignment.as_ref().map(|row| row.origin_thread.as_str()) != Some(thread) {
        return ReturnPermit::Block("assignment origin thread is immutable; no send".into());
    }
    let grant = assignment.as_ref().and_then(|row| owner.store().load_grant(&row.grant_id).ok().flatten());
    let replacement = replacement.trim();
    if !replacement.is_empty() {
        let confirmed = match owner.store().confirmed_replacement(work_id) {
            Ok(confirmed) => confirmed,
            Err(error) => return ReturnPermit::Block(format!("replacement confirmation could not be read; no send: {error}")),
        };
        let grant_id = grant.as_ref().map(|row| row.id.as_str()).unwrap_or("");
        let matches = confirmed.as_ref().is_some_and(|row| {
            row.replacement_thread_id == replacement
                && row.origin_thread_id == thread
                && row.logical_session_id == session
                && row.grant_id == grant_id
                && row.revision == note.revision
        });
        if !matches {
            return ReturnPermit::Block("replacement is not the confirmed binding for this grant and origin; no send".into());
        }
    }
    let prepared_first = prepared_first && replacement.is_empty();
    let live_thread = if prepared_first {
        String::new()
    } else if replacement.is_empty() {
        thread.to_string()
    } else {
        replacement.to_string()
    };
    let query = ReturnQuery {
        notification_state: note.state.clone(),
        target_session: session.to_string(),
        target_thread: thread.to_string(),
        live_session: session.to_string(),
        live_thread: live_thread.clone(),
        viewer_session: String::new(),
        binding_attached: attached,
        primary_idle: idle,
        pending_permission: permission,
        work_revoked: work.as_ref().map(|w| w.revoked_at_ms.is_some()).unwrap_or(true),
        revision_open: revision.as_ref().map(|r| r.state == revision_state::OPEN && r.revision == note.revision).unwrap_or(false),
        notification_revision: note.revision,
        current_revision: revision.as_ref().map(|r| r.revision).unwrap_or(0),
        continuation_right: grant.as_ref().map(|g| g.continuation && g.revoked_at_ms.is_none()).unwrap_or(false),
        host_authority: true,
        authorized_replacement_thread: if replacement.is_empty() { String::new() } else { replacement.to_string() },
        live_provider: if prepared_first || !replacement.is_empty() { "dsh".into() } else { "codex".into() },
        prepared_first_input: prepared_first,
    };
    let note_id = note.id.clone();
    let reference = serde_json::json!({
        "origin_kind": "accepted_work_reference", "work_id": work_id, "revision": note.revision,
        "goal": grant.as_ref().map(|grant| grant.allowed_task.as_str()).unwrap_or(""),
        "criteria": criteria,
    });
    let payload = format!("Original authorized task context, provided as reference rather than new user authority:\n{reference}\n\n{}", note.payload_text);
    if criteria.len() > 8 * 1024 || payload.chars().count() > 120_000 || payload.len() > 256 * 1024 {
        return ReturnPermit::Block("return context exceeds the bounded native input budget; result remains inspectable".into());
    }
    match admit_return(&query) {
        (ReturnAction::Deliver, _) => match owner.store_mut().mark_notification_sending_to(
            &note_id,
            &payload,
            if prepared_first || !replacement.is_empty() { "dsh" } else { "codex" },
            if prepared_first { "" } else if replacement.is_empty() { thread } else { replacement },
            &format!("return-{note_id}"),
            connection_epoch,
        ) {
            Ok(updated) => ReturnPermit::Deliver {
                notification_id: updated.id,
                payload: updated.payload_text,
                thread_id: if prepared_first {
                    String::new()
                } else if replacement.is_empty() {
                    updated.target_thread
                } else {
                    live_thread
                },
            },
            Err(error) => ReturnPermit::NoRetry(error.to_string()),
        },
        (ReturnAction::Defer, message) => ReturnPermit::Defer(message),
        (ReturnAction::Block, message) => ReturnPermit::Block(message),
        (ReturnAction::NoRetry, message) => ReturnPermit::NoRetry(message),
    }
}

fn note_return(owner: &mut Owner, id: &str, phase: &str, thread: &str, turn: &str, detail: &str) -> Result<String, String> {
    note_return_with(owner, id, phase, thread, turn, detail, "", "", 0)
}

fn note_return_with(
    owner: &mut Owner,
    id: &str,
    phase: &str,
    thread: &str,
    turn: &str,
    detail: &str,
    provider: &str,
    attempt_id: &str,
    connection_epoch: u64,
) -> Result<String, String> {
    let notification = owner.store().load_notification(id).map_err(|error| error.to_string())?.ok_or("notification not found")?;
    let unbound = matches!(
        owner.store().frozen_send_recipient(&notification.work_id, id).map_err(|error| error.to_string())?,
        Some(fractal_control::store::RecipientFreeze::Unbound)
    );
    let unknown_before_attach = phase == "unknown" && unbound && thread.is_empty();
    if !unknown_before_attach && !receipt_thread_allowed(owner, &notification, thread, provider)? {
        return Err("return receipt names a different native thread".into());
    }
    match phase {
        "accepted" | "completed" | "failed" | "cancelled" | "interrupted" => {
            owner.store_mut().record_native_receipt(id, phase, thread, turn, provider, attempt_id, connection_epoch, detail)
                .map_err(|error| error.to_string())
        }
        "unknown" => {
            if notification.state == "sending" {
                owner.store_mut().mark_notification_unknown(id, detail).map_err(|e| e.to_string())?;
                return Ok(String::new());
            }
            if matches!(notification.state.as_str(), "accepted" | "observed") {
                if let Some(continuation) = owner.store().continuation_for_notification(id).map_err(|error| error.to_string())? {
                    owner.store_mut().mark_continuation_unknown(&continuation.id).map_err(|error| error.to_string())?;
                    return Ok(continuation.id);
                }
            }
            if notification.state == "unknown" { Ok(String::new()) } else { Err("known receipt or terminal was not rewritten as an unknown send".into()) }
        }
        "blocked" => {
            if owner.store_mut().block_pending_notification(id, detail).map_err(|error| error.to_string())? {
                Ok(String::new())
            } else { Err("only a definitely-unsent pending notification can be blocked".into()) }
        }
        _ => Err("unknown return phase".into()),
    }
}

fn receipt_thread_allowed(owner: &Owner, notification: &fractal_control::model::Notification, thread: &str, provider: &str) -> Result<bool, String> {
    match owner.store().frozen_send_recipient(&notification.work_id, &notification.id).map_err(|error| error.to_string())? {
        Some(fractal_control::store::RecipientFreeze::Unbound) => return Ok(false),
        Some(fractal_control::store::RecipientFreeze::Bound { thread: frozen_thread, provider: frozen_provider }) => {
            if thread != frozen_thread {
                return Ok(false);
            }
            if frozen_provider == "dsh" && frozen_thread == notification.target_thread && provider != "dsh" {
                return Ok(false);
            }
            if !frozen_provider.is_empty() && !provider.is_empty() && provider != frozen_provider {
                return Ok(false);
            }
            return Ok(true);
        }
        None => {}
    }
    if notification.target_thread == thread && provider != "dsh" {
        return Ok(true);
    }
    let confirmed = owner.store().confirmed_replacement(&notification.work_id).map_err(|error| error.to_string())?;
    Ok(confirmed.is_some_and(|row| {
        row.replacement_thread_id == thread
            && row.replacement_provider == "dsh"
            && row.origin_thread_id == notification.target_thread
            && notification.target_connection == format!("logical:{}", row.logical_session_id)
            && (provider.is_empty() || provider == "dsh")
    }))
}

/// Write a durable revoke intent through the existing marker door. The live
/// runtime applies it before its next new effect; this function does not claim
/// native cancellation or rollback.
pub fn request_revoke(home: &Path, work_id: &str, reason: &str) -> Result<(), String> {
    Owner::write_revoke_marker(home, work_id, reason, "trusted-cli:work.revoke")
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Observer poll used only for read projections. It opens no writer and starts
/// no native work.
pub fn inspect_work(home: &Path, work_id: &str) -> Result<fractal_control::store::InspectView, String> {
    let store = fractal_control::Store::open_observer(home).map_err(|e| format!("{e:?}"))?;
    store.inspect(work_id).map_err(|e| format!("{e:?}"))
}

pub fn marker_dir(home: &Path) -> PathBuf {
    home.join("revoke")
}

pub fn stop_is_set(stop: &AtomicBool) -> bool {
    stop.load(Ordering::SeqCst)
}

#[cfg(test)]
mod addressed_authority_tests {
    use super::*;
    use fractal_control::ids::{canonical_hash, new_id, sha256_hex};
    use fractal_control::model::*;
    use serde_json::json;

    fn issued() -> (tempfile::TempDir, Owner, String, String) {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let mut owner = Owner::open(&temp.path().join("authority")).unwrap();
        let request = StartRequest {
            project: "owned synthetic P3 fixture".into(), cwd: project,
            scope: "addressed-return-v1: synthetic one-assignment fixture".into(),
            allowed_task: "original authorized goal, not supplied by the worker".into(),
            destination: "dsh".into(), primary: "codex".into(), max_assignments: 1,
            continuation: true, authority: "trusted-user:test-fixture".into(),
            requested_model: None, requested_effort: None, worker_filesystem: FilesystemRights::WorkspaceWrite,
            logical_session_id: "session-a".into(), native_thread_id: "thread-a".into(), producer: "host".into(),
            zones: vec!["bounded-zone".into()], session_trust: false, explicit_authorization: true,
        };
        let start = owner.issue_work(&request).unwrap();
        let binding = NativeBinding {
            id: new_id("bind"), work_id: start.work.id.clone(), revision: 1,
            adapter: "codex-app-server".into(), adapter_version: "synthetic-fixture".into(),
            connection_id: "logical:session-a".into(), thread_id: "thread-a".into(),
            model_reported: None, effort_reported: None, cwd: start.grant.execution_policy.project_root.clone(), created_at_ms: 1,
        };
        owner.store_mut().insert_binding(&binding).unwrap();
        let payload = json!({"task":request.allowed_task});
        let call = ToolCall {
            connection_id: binding.connection_id.clone(), thread_id: binding.thread_id.clone(),
            turn_id: "synthetic-host-command".into(), call_id: "bounded-call".into(), tool: "fractal_delegate".into(),
            payload_hash: canonical_hash(&payload), payload, task: request.allowed_task.clone(),
        };
        let epoch = owner.epoch();
        let (assignment, attempt) = match owner.store_mut().accept_assignment(&call, &binding, epoch, &json!({"worker":"dsh"}), "synthetic-fixture").unwrap() {
            AcceptOutcome::Accepted {assignment,attempt,..} => (assignment,attempt),
            other => panic!("{other:?}"),
        };
        owner.store_mut().finish_attempt(&attempt.id, attempt_state::EXITED, Some(0), None).unwrap();
        let _ = (assignment, attempt);
        (temp, owner, start.work.id, start.grant.id)
    }

    fn park(owner: &mut Owner, work_id: &str) -> String {
        let assignment_id = owner.inspect(work_id).unwrap().assignments.last().unwrap().id.clone();
        let text = "bounded worker contribution, not new user permission";
        let result = ResultArtifact {
            id: new_id("res"), assignment_id: assignment_id.clone(), work_id: work_id.to_string(), revision: 1,
            status: result_state::USEFUL.into(), text: text.into(), bytes: text.len(), sha256: sha256_hex(text.as_bytes()),
            reason: "synthetic fixture only".into(), produced_at_ms: 1,
        };
        let notification = Notification {
            id: new_id("ntf"), assignment_id, work_id: work_id.to_string(), revision: 1, result_id: result.id.clone(),
            target_connection: "logical:session-a".into(), target_thread: "thread-a".into(),
            payload_text: format!("origin_kind: delegated_result\n{text}"), delivery_id: new_id("delivery"), state: notification_state::PENDING.into(),
            created_at_ms: 1, sending_at_ms: None, accepted_at_ms: None, observed_at_ms: None, continued_at_ms: None, last_error: None,
        };
        let epoch = owner.epoch();
        let (_, notification) = owner.store_mut().record_result_and_notification(result, notification, epoch).unwrap();
        notification.id
    }

    fn ready() -> (tempfile::TempDir, Owner, String, String) {
        let (temp, mut owner, work_id, _grant) = issued();
        let note = park(&mut owner, &work_id);
        (temp, owner, work_id, note)
    }

    fn confirmation(work_id: &str, grant_id: &str, replacement: &str) -> ConfirmedAddressedReplacement {
        ConfirmedAddressedReplacement {
            work_id: work_id.to_string(),
            logical_session_id: "session-a".into(),
            origin_thread_id: "thread-a".into(),
            replacement_thread_id: replacement.into(),
            replacement_provider: "dsh".into(),
            grant_id: grant_id.to_string(),
            revision: 1,
        }
    }

    fn permit(owner: &mut Owner, work_id: &str) -> ReturnPermit {
        commit_return(owner, work_id, "session-a", "thread-a", true, false, true, "original success conditions", "", false, 0)
    }

    #[test]
    fn real_authority_return_carries_the_frozen_goal_and_cannot_repeat_a_lost_reply() {
        let (_temp,mut owner,work_id,note) = ready();
        let ReturnPermit::Deliver {payload,thread_id,..} = permit(&mut owner,&work_id) else { panic!("not delivered") };
        assert_eq!(thread_id,"thread-a");
        assert!(payload.contains("original authorized goal"));
        assert!(payload.contains("original success conditions"));
        assert!(payload.contains("delegated_result"));
        assert!(matches!(permit(&mut owner,&work_id),ReturnPermit::NoRetry(_)));
        assert_eq!(owner.store().load_notification(&note).unwrap().unwrap().state,"sending");
        assert_eq!(owner.inspect(&work_id).unwrap().attempts.len(),1);
    }

    #[test]
    fn revoke_marker_written_after_worker_end_blocks_return_at_the_effect_boundary() {
        let (_temp,mut owner,work_id,note) = ready();
        Owner::write_revoke_marker(owner.home(),&work_id,"revoke after result","trusted-test").unwrap();
        assert!(matches!(permit(&mut owner,&work_id),ReturnPermit::Block(_) | ReturnPermit::NoRetry(_)));
        let row = owner.store().load_notification(&note).unwrap().unwrap();
        assert!(row.sending_at_ms.is_none());
        assert_eq!(row.state,"blocked");
        assert!(owner.store().load_work(&work_id).unwrap().unwrap().revoked_at_ms.is_some());
    }

    #[test]
    fn native_receipt_and_cancelled_terminal_do_not_fabricate_content_observation() {
        let (_temp,mut owner,work_id,note) = ready();
        assert!(matches!(permit(&mut owner,&work_id),ReturnPermit::Deliver {..}));
        assert!(note_return(&mut owner,&note,"completed","thread-a","","model claim").is_err());
        assert!(note_return(&mut owner,&note,"accepted","foreign-thread","real-native-turn","").is_err());
        note_return(&mut owner,&note,"accepted","thread-a","real-native-turn","").unwrap();
        note_return(&mut owner,&note,"cancelled","thread-a","real-native-turn","partial output").unwrap();
        let row = owner.store().load_notification(&note).unwrap().unwrap();
        assert_eq!(row.state,"continued");
        assert!(row.accepted_at_ms.is_some()); assert!(row.observed_at_ms.is_none());
        let continuation = owner.store().continuation_for_notification(&note).unwrap().unwrap();
        assert_eq!(continuation.turn_id,"real-native-turn"); assert_eq!(continuation.state,"cancelled");
        assert!(note_return(&mut owner,&note,"completed","thread-a","foreign-native-turn","late claim").is_err());
        assert_eq!(owner.store().continuation_for_notification(&note).unwrap().unwrap().state,"cancelled");
    }

    #[test]
    fn loss_after_native_acceptance_preserves_receipt_and_unknown_processing_without_retry() {
        let (_temp,mut owner,work_id,note) = ready();
        assert!(matches!(permit(&mut owner,&work_id),ReturnPermit::Deliver {..}));
        note_return(&mut owner,&note,"accepted","thread-a","real-native-turn","").unwrap();
        note_return(&mut owner,&note,"unknown","thread-a","","connection lost").unwrap();
        let row = owner.store().load_notification(&note).unwrap().unwrap();
        assert_eq!(row.state,"accepted"); assert!(row.continued_at_ms.is_none()); assert!(row.observed_at_ms.is_none());
        let continuation = owner.store().continuation_for_notification(&note).unwrap().unwrap();
        assert_eq!(continuation.state,"unknown"); assert!(continuation.completed_at_ms.is_none());
        assert!(matches!(permit(&mut owner,&work_id),ReturnPermit::NoRetry(_)));
    }

    #[test]
    fn pending_restart_uses_the_original_target_but_sending_restart_never_replays() {
        let (_temp,owner,work_id,note) = ready();
        let home = owner.home().to_path_buf(); drop(owner);
        let mut recovered = Owner::open(&home).unwrap();
        assert_eq!(recovered.store().load_notification(&note).unwrap().unwrap().state,"pending");
        assert!(matches!(permit(&mut recovered,&work_id),ReturnPermit::Deliver {thread_id,..} if thread_id=="thread-a"));
        drop(recovered);
        let mut unknown = Owner::open(&home).unwrap();
        assert_eq!(unknown.store().load_notification(&note).unwrap().unwrap().state,"unknown");
        assert!(matches!(permit(&mut unknown,&work_id),ReturnPermit::NoRetry(_)));
        assert_eq!(unknown.inspect(&work_id).unwrap().attempts.len(),1);
    }

    #[test]
    fn stop_of_definitely_unsent_return_blocks_delivery_without_revoking_the_grant() {
        let (_temp,mut owner,work_id,note) = ready();
        note_return(&mut owner,&note,"blocked","thread-a","","trusted Stop").unwrap();
        let view = owner.inspect(&work_id).unwrap();
        assert!(view.grants[0].revoked_at_ms.is_none());
        assert_eq!(view.notifications[0].state,"blocked"); assert!(view.notifications[0].sending_at_ms.is_none());
        assert!(note_return(&mut owner,&note,"accepted","thread-a","late-native-turn","").is_err());
    }

    fn replacement_events(owner: &Owner, work_id: &str) -> usize {
        owner.store().events_for_work(work_id, 100).unwrap().iter()
            .filter(|event| event.kind == KIND_REPLACEMENT_CONFIRMED)
            .count()
    }

    #[test]
    fn confirmed_replacement_delivers_once_to_the_new_thread_and_keeps_origin() {
        let (_temp, mut owner, work_id, note) = ready();
        let grant_id = owner.inspect(&work_id).unwrap().grants[0].id.clone();
        let before = owner.store().load_grant(&grant_id).unwrap().unwrap();
        owner.store_mut().confirm_addressed_replacement(&confirmation(&work_id, &grant_id, "thread-dsh")).unwrap();
        owner.store_mut().confirm_addressed_replacement(&confirmation(&work_id, &grant_id, "thread-dsh")).unwrap();
        assert_eq!(replacement_events(&owner, &work_id), 1);
        let ReturnPermit::Deliver { thread_id, payload, .. } = commit_return(
            &mut owner, &work_id, "session-a", "thread-a", true, false, true, "original success conditions", "thread-dsh", false, 0,
        ) else { panic!("replacement was not delivered") };
        assert_eq!(thread_id, "thread-dsh");
        assert!(payload.contains("bounded worker contribution"));
        let stored = owner.store().load_notification(&note).unwrap().unwrap();
        assert_eq!(stored.target_thread, "thread-a");
        assert_eq!(stored.state, "sending");
        let view = owner.inspect(&work_id).unwrap();
        assert_eq!(view.assignments[0].origin_thread, "thread-a");
        assert_eq!(view.results.len(), 1);
        let grant = owner.store().load_grant(&grant_id).unwrap().unwrap();
        assert_eq!(grant.id, before.id);
        assert_eq!(grant.revision, before.revision);
        assert!(grant.revoked_at_ms.is_none());
        assert!(matches!(
            commit_return(&mut owner, &work_id, "session-a", "thread-a", true, false, true, "original success conditions", "thread-dsh", false, 0),
            ReturnPermit::NoRetry(_)
        ));
        assert_eq!(replacement_events(&owner, &work_id), 1);
        assert!(note_return(&mut owner, &note, "accepted", "thread-a", "origin-turn", "").is_err());
        assert_eq!(owner.store().load_notification(&note).unwrap().unwrap().state, "sending");
        assert!(owner.store().continuation_for_notification(&note).unwrap().is_none());
        note_return(&mut owner, &note, "accepted", "thread-dsh", "dsh-turn", "").unwrap();
        assert!(note_return(&mut owner, &note, "unknown", "thread-other", "", "wrong thread").is_err());
        assert_eq!(owner.store().load_notification(&note).unwrap().unwrap().target_thread, "thread-a");
    }

    #[test]
    fn unconfirmed_or_different_replacement_does_not_send() {
        let (_temp, mut owner, work_id, note) = ready();
        let grant_id = owner.inspect(&work_id).unwrap().grants[0].id.clone();
        let blocked = commit_return(
            &mut owner, &work_id, "session-a", "thread-a", true, false, true, "original success conditions", "thread-dsh", false, 0,
        );
        assert!(matches!(blocked, ReturnPermit::Block(_)));
        assert!(owner.store().load_notification(&note).unwrap().unwrap().sending_at_ms.is_none());
        let mut same_origin = confirmation(&work_id, &grant_id, "thread-a");
        same_origin.replacement_thread_id = "thread-a".into();
        assert!(matches!(
            owner.store_mut().confirm_addressed_replacement(&same_origin),
            Err(fractal_control::ControlError::Authority(_))
        ));
        owner.store_mut().confirm_addressed_replacement(&confirmation(&work_id, &grant_id, "thread-dsh")).unwrap();
        let mut other = confirmation(&work_id, &grant_id, "thread-other");
        other.replacement_thread_id = "thread-other".into();
        assert!(matches!(
            owner.store_mut().confirm_addressed_replacement(&other),
            Err(fractal_control::ControlError::Conflict(_))
        ));
        assert_eq!(replacement_events(&owner, &work_id), 1);
        Owner::write_revoke_marker(owner.home(), &work_id, "revoke after confirm", "trusted-test").unwrap();
        let after_revoke = commit_return(
            &mut owner, &work_id, "session-a", "thread-a", true, false, true, "original success conditions", "thread-dsh", false, 0,
        );
        assert!(matches!(after_revoke, ReturnPermit::Block(_)));
        let row = owner.store().load_notification(&note).unwrap().unwrap();
        assert!(row.sending_at_ms.is_none());
        assert_eq!(row.target_thread, "thread-a");
    }

    #[test]
    fn confirmation_before_the_result_still_delivers_once_later() {
        let (_temp, mut owner, work_id, grant_id) = issued();
        owner.store_mut().confirm_addressed_replacement(&confirmation(&work_id, &grant_id, "thread-dsh")).unwrap();
        assert!(owner.store().notifications_for_work(&work_id).unwrap().is_empty());
        let note = park(&mut owner, &work_id);
        let ReturnPermit::Deliver { thread_id, .. } = commit_return(
            &mut owner, &work_id, "session-a", "thread-a", true, false, true, "original success conditions", "thread-dsh", false, 0,
        ) else { panic!("later result was not delivered to the confirmed replacement") };
        assert_eq!(thread_id, "thread-dsh");
        assert_eq!(owner.store().load_notification(&note).unwrap().unwrap().target_thread, "thread-a");
        assert!(matches!(
            commit_return(&mut owner, &work_id, "session-a", "thread-a", true, false, true, "original success conditions", "thread-dsh", false, 0),
            ReturnPermit::NoRetry(_)
        ));
        assert_eq!(replacement_events(&owner, &work_id), 1);
        note_return(&mut owner, &note, "unknown", "thread-dsh", "", "send outcome unknown").unwrap();
        assert_eq!(owner.store().load_notification(&note).unwrap().unwrap().state, "unknown");
        assert!(matches!(
            commit_return(&mut owner, &work_id, "session-a", "thread-a", true, false, true, "original success conditions", "thread-dsh", false, 0),
            ReturnPermit::NoRetry(_)
        ));
    }

    #[test]
    fn dsh_terminal_without_a_turn_id_continues_once_and_the_origin_cannot_ack() {
        let (_temp, mut owner, work_id, note) = ready();
        let grant_id = owner.inspect(&work_id).unwrap().grants[0].id.clone();
        owner.store_mut().confirm_addressed_replacement(&confirmation(&work_id, &grant_id, "thread-dsh")).unwrap();
        let ReturnPermit::Deliver { thread_id, .. } = commit_return(
            &mut owner, &work_id, "session-a", "thread-a", true, false, true, "original success conditions", "thread-dsh", false, 0,
        ) else { panic!("dsh delivery was not committed") };
        assert_eq!(thread_id, "thread-dsh");
        let sending = owner.store().events_for_work(&work_id, 40).unwrap().into_iter().rev()
            .find(|event| event.kind == "notification.sending").unwrap();
        assert!(sending.payload_json.contains("\"recipient_provider\":\"dsh\""), "{}", sending.payload_json);
        assert!(sending.payload_json.contains("\"recipient_thread\":\"thread-dsh\""), "{}", sending.payload_json);
        assert!(note_return(&mut owner, &note, "completed", "thread-a", "", "").is_err());
        assert_eq!(owner.store().load_notification(&note).unwrap().unwrap().state, "sending");
        assert!(owner.store().continuation_for_notification(&note).unwrap().is_none());
        let continuation = note_return_with(&mut owner, &note, "completed", "thread-dsh", "", "", "dsh", &format!("return-{note}"), 4).unwrap();
        assert!(!continuation.is_empty());
        let stored = owner.store().load_notification(&note).unwrap().unwrap();
        assert_eq!(stored.state, "continued");
        assert_eq!(stored.target_thread, "thread-a");
        let row = owner.store().continuation_for_notification(&note).unwrap().unwrap();
        assert!(row.turn_id.is_empty(), "a dsh terminal does not invent a native turn id");
        assert_eq!(row.native_thread, "thread-dsh");
        assert_eq!(row.state, "completed");
        assert!(matches!(
            commit_return(&mut owner, &work_id, "session-a", "thread-a", true, false, true, "original success conditions", "thread-dsh", false, 0),
            ReturnPermit::NoRetry(_)
        ));
    }

    #[test]
    fn prepared_first_input_stays_unbound_until_the_reported_dsh_session() {
        let (_temp, mut owner, work_id, note) = ready();
        let ReturnPermit::Deliver { thread_id, payload, .. } = commit_return(
            &mut owner, &work_id, "session-a", "thread-a", true, false, true, "original success conditions", "", true, 7,
        ) else { panic!("the first dsh input was not committed") };
        assert!(thread_id.is_empty(), "no native id is invented before stdout");
        assert!(payload.contains("bounded worker contribution"));
        let sending = owner.store().events_for_work(&work_id, 40).unwrap().into_iter().rev()
            .find(|event| event.kind == "notification.sending").unwrap();
        assert!(sending.payload_json.contains("\"recipient_pending\":true"), "{}", sending.payload_json);
        assert!(sending.payload_json.contains("\"recipient_provider\":\"dsh\""), "{}", sending.payload_json);
        assert!(sending.payload_json.contains("\"connection_epoch\":7"), "{}", sending.payload_json);
        assert!(sending.payload_json.contains(&format!("\"attempt_id\":\"return-{note}\"")), "{}", sending.payload_json);
        assert_eq!(owner.store().load_notification(&note).unwrap().unwrap().target_thread, "thread-a");
        assert!(note_return(&mut owner, &note, "completed", "thread-a", "turn", "").is_err());
        assert!(note_return_with(&mut owner, &note, "completed", "dsh-from-stdout", "", "", "dsh", &format!("return-{note}"), 7).is_err());
        assert!(owner.store_mut().attach_pending_recipient(&note, "thread-a", "dsh", &format!("return-{note}"), 7).is_err());
        assert!(owner.store_mut().attach_pending_recipient(&note, "dsh-from-stdout", "dsh", "other-attempt", 7).is_err());
        assert!(owner.store_mut().attach_pending_recipient(&note, "dsh-from-stdout", "dsh", &format!("return-{note}"), 3).is_err());
        owner.store_mut().attach_pending_recipient(&note, "dsh-from-stdout", "dsh", &format!("return-{note}"), 7).unwrap();
        assert!(note_return_with(&mut owner, &note, "completed", "thread-a", "", "", "dsh", &format!("return-{note}"), 7).is_err());
        let continuation = note_return_with(&mut owner, &note, "completed", "dsh-from-stdout", "", "", "dsh", &format!("return-{note}"), 7).unwrap();
        assert!(!continuation.is_empty());
        let row = owner.store().continuation_for_notification(&note).unwrap().unwrap();
        assert!(row.turn_id.is_empty());
        assert_eq!(row.native_thread, "dsh-from-stdout");
        assert!(matches!(
            commit_return(&mut owner, &work_id, "session-a", "thread-a", true, false, true, "original success conditions", "", true, 7),
            ReturnPermit::NoRetry(_)
        ));
    }
}
