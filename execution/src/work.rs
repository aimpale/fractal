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

pub const DEFAULT_CODEX_EXE: &str = r"C:\Users\admin\AppData\Roaming\npm\node_modules\@openai\codex\node_modules\@openai\codex-win32-x64\vendor\x86_64-pc-windows-msvc\bin\codex.exe";
pub const DEFAULT_CODEX_HOME: &str = r"C:\Users\admin\.codex-arch";
pub const DEFAULT_DSH_CMD: &str = r"C:\Users\admin\AppData\Local\Programs\DeepSeek Harness\resources\runtime\cli\bin\dsh.cmd";
pub const DEFAULT_DSH_HOME: &str = r"C:\dsdev";
pub const DEFAULT_NATIVE_PATCH: &str = r"C:\dsdev\profiles\headless\dsh-architect-20261109.patch.yml";
pub const DEFAULT_LOCAL_PATCH: &str =
    r"C:\Users\admin\fractal\dev\sol\control-backend-20261112\native-master.patch.yml";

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
        reply: Sender<ReturnPermit>,
    },
    NoteReturn {
        notification_id: String,
        phase: String,
        thread_id: String,
        turn_id: String,
        detail: String,
        reply: Sender<Result<String, String>>,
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

fn env_path(name: &str, default: &str) -> PathBuf {
    std::env::var_os(name).map(PathBuf::from).unwrap_or_else(|| PathBuf::from(default))
}

pub fn codex_config(home: &Path, project: &Path, model: &str, effort: &str) -> CodexConfig {
    let _ = home;
    CodexConfig {
        exe: env_path("FRACTAL_CODEX_EXE", DEFAULT_CODEX_EXE),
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
        .unwrap_or_else(|| PathBuf::from(DEFAULT_CODEX_HOME))
}

#[cfg(test)]
mod selection_tests {
    use super::*;
    #[test]
    fn private_work_uses_explicit_child_only_codex_home_before_environment_default() {
        assert_eq!(selected_codex_home(&["--codex-home".into(), "C:/owned-test-profile".into()], Some("C:/env-profile".into())), PathBuf::from("C:/owned-test-profile"));
        assert_eq!(selected_codex_home(&[], Some("C:/env-profile".into())), PathBuf::from("C:/env-profile"));
    }
}

pub fn dsh_config(project: &Path) -> DshConfig {
    DshConfig {
        cmd: env_path("FRACTAL_DSH_CMD", DEFAULT_DSH_CMD),
        home: env_path("FRACTAL_DSH_HOME", DEFAULT_DSH_HOME),
        cwd: project.to_path_buf(),
        additional_dirs: Vec::new(),
        native_patch: env_path("FRACTAL_DSH_NATIVE_PATCH", DEFAULT_NATIVE_PATCH),
        local_patch: env_path("FRACTAL_DSH_LOCAL_PATCH", DEFAULT_LOCAL_PATCH),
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
            BridgeCommand::CommitReturn { work_id, logical_session_id, native_thread_id, primary_idle, pending_permission, binding_attached, reply } => {
                let permit = commit_return(&mut owner, &work_id, &logical_session_id, &native_thread_id, primary_idle, pending_permission, binding_attached);
                let _ = reply.send(permit);
            }
            BridgeCommand::NoteReturn { notification_id, phase, thread_id, turn_id, detail, reply } => {
                let result = note_return(&mut owner, &notification_id, &phase, &thread_id, &turn_id, &detail);
                let _ = reply.send(result);
            }
            BridgeCommand::Shutdown => break,
        }
    }
    drop(owner);
}

fn commit_return(
    owner: &mut Owner,
    work_id: &str,
    session: &str,
    thread: &str,
    idle: bool,
    permission: bool,
    attached: bool,
) -> ReturnPermit {
    use fractal_control::model::revision_state;
    use fractal_control::route::{admit_return, ReturnAction, ReturnQuery};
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
    let grant = owner.store().load_assignment(&note.assignment_id).ok().flatten()
        .and_then(|assignment| owner.store().load_grant(&assignment.grant_id).ok().flatten());
    let query = ReturnQuery {
        notification_state: note.state.clone(),
        target_session: session.to_string(),
        target_thread: thread.to_string(),
        live_session: session.to_string(),
        live_thread: thread.to_string(),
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
    };
    let note_id = note.id.clone();
    let payload = note.payload_text.clone();
    match admit_return(&query) {
        (ReturnAction::Deliver, _) => match owner.store_mut().mark_notification_sending(&note_id, &payload) {
            Ok(updated) => ReturnPermit::Deliver {
                notification_id: updated.id,
                payload: updated.payload_text,
                thread_id: updated.target_thread,
            },
            Err(error) => ReturnPermit::NoRetry(error.to_string()),
        },
        (ReturnAction::Defer, message) => ReturnPermit::Defer(message),
        (ReturnAction::Block, message) => ReturnPermit::Block(message),
        (ReturnAction::NoRetry, message) => ReturnPermit::NoRetry(message),
    }
}

fn note_return(owner: &mut Owner, id: &str, phase: &str, thread: &str, turn: &str, detail: &str) -> Result<String, String> {
    match phase {
        "accepted" => {
            let changed = owner.store_mut().mark_notification_accepted(id).map_err(|e| e.to_string())?;
            if !changed {
                return Err("notification was not sending; late receipt is inspect-only".into());
            }
            let continuation = owner.store_mut().create_continuation(id, thread, turn, None, None).map_err(|e| e.to_string())?;
            Ok(continuation.id)
        }
        "continued" => {
            let _ = owner.store_mut().mark_notification_accepted(id);
            let _ = owner.store_mut().mark_notification_observed(id);
            let turn_id = if turn.is_empty() { "return-turn" } else { turn };
            let continuation = owner.store_mut().create_continuation(id, thread, turn_id, None, None).map_err(|e| e.to_string())?;
            let state = if detail == "cancelled" || detail == "interrupted" { detail } else { "completed" };
            owner.store_mut().finish_continuation(&continuation.id, state, Some(detail)).map_err(|e| e.to_string())?;
            Ok(continuation.id)
        }
        "unknown" => {
            let changed = owner.store_mut().mark_notification_unknown(id, detail).map_err(|e| e.to_string())?;
            if !changed {
                return Err("notification was not sending; unknown was not rewritten".into());
            }
            Ok(String::new())
        }
        _ => Err("unknown return phase".into()),
    }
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
