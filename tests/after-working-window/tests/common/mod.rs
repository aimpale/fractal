#![allow(dead_code)]

use fractal_control::authority::Owner;
use fractal_control::ids::{canonical_hash, new_id};
use fractal_control::model::*;
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};

pub struct World {
    pub root: tempfile::TempDir,
    pub project: PathBuf,
    pub owner: Owner,
}

pub fn world() -> World {
    let root = tempfile::tempdir().expect("synthetic home");
    let home = root.path().join("home");
    let project = root.path().join("project");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&project).unwrap();
    let owner = Owner::open(&home).expect("synthetic control owner");
    World { root, project, owner }
}

pub fn request(project: &Path, task: &str, continuation: bool) -> StartRequest {
    StartRequest {
        project: "synthetic-same-directory".into(),
        cwd: project.to_path_buf(),
        scope: "synthetic qa counterexample".into(),
        allowed_task: task.into(),
        destination: "dsh".into(),
        primary: "codex".into(),
        max_assignments: 1,
        continuation,
        authority: "qa:synthetic".into(),
        requested_model: None,
        requested_effort: None,
        worker_filesystem: FilesystemRights::ReadOnly,
        logical_session_id: String::new(),
        native_thread_id: String::new(),
        producer: String::new(),
        zones: Vec::new(),
        session_trust: false,
        explicit_authorization: false,
    }
}

pub fn binding(view: &StartView, connection: &str, thread: &str) -> NativeBinding {
    NativeBinding {
        id: new_id("bind"),
        work_id: view.work.id.clone(),
        revision: view.revision.revision,
        adapter: "codex-app-server".into(),
        adapter_version: "0.167.1".into(),
        connection_id: connection.into(),
        thread_id: thread.into(),
        model_reported: Some("receipt-a".into()),
        effort_reported: Some("low".into()),
        cwd: view.grant.execution_policy.project_root.clone(),
        created_at_ms: 1,
    }
}

pub fn accept(owner: &mut Owner, binding: &NativeBinding, task: &str, call_id: &str) -> AcceptOutcome {
    let payload = json!({"task": task});
    let call = ToolCall {
        connection_id: binding.connection_id.clone(),
        thread_id: binding.thread_id.clone(),
        turn_id: "turn-1".into(),
        call_id: call_id.into(),
        tool: "fractal_delegate".into(),
        payload_hash: canonical_hash(&payload),
        payload,
        task: task.into(),
    };
    owner.store_mut().accept_assignment(&call, binding, 1, &json!({"adapter": "dsh-headless"}), "0.2.2-rc.1").expect("accept")
}

pub fn accepted_id(outcome: AcceptOutcome) -> String {
    match outcome {
        AcceptOutcome::Accepted { assignment, .. } => assignment.id,
        other => panic!("expected a new assignment, got {other:?}"),
    }
}

#[derive(Debug)]
pub struct StoredPair {
    pub result_id: String,
    pub notification_id: String,
    pub sha256: String,
}

pub fn record(owner: &mut Owner, work_id: &str, revision: u64, assignment_id: &str, text: &str) -> Result<StoredPair, fractal_control::store::ControlError> {
    let assignment = owner.store().load_assignment(assignment_id)?.expect("assignment");
    let result_id = new_id("res");
    let notification_id = new_id("ntf");
    let result = ResultArtifact {
        id: result_id,
        assignment_id: assignment_id.into(),
        work_id: work_id.into(),
        revision,
        status: result_state::USEFUL.into(),
        text: text.into(),
        bytes: text.len(),
        sha256: String::new(),
        reason: "synthetic".into(),
        produced_at_ms: 1,
    };
    let notification = Notification {
        id: notification_id,
        assignment_id: assignment_id.into(),
        work_id: work_id.into(),
        revision,
        result_id: result.id.clone(),
        target_connection: assignment.origin_connection,
        target_thread: assignment.origin_thread,
        payload_text: text.into(),
        delivery_id: new_id("del"),
        state: notification_state::PENDING.into(),
        created_at_ms: 1,
        sending_at_ms: None,
        accepted_at_ms: None,
        observed_at_ms: None,
        continued_at_ms: None,
        last_error: None,
    };
    let (stored, note) = owner.store_mut().record_result_and_notification(result, notification, 1)?;
    Ok(StoredPair { result_id: stored.id, notification_id: note.id, sha256: stored.sha256 })
}

pub fn evidence_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/after-window-evidence")
}
