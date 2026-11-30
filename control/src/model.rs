//! Public domain types for the control owner.  These are provider-neutral:
//! Codex app-server RPC shapes live only in `codex.rs`, and the dsh headless
//! event shapes live only in `dsh.rs`.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const SCHEMA: u32 = 3;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilesystemRights {
    #[default]
    ReadOnly,
    WorkspaceWrite,
}

/// User-authorized execution scope. Provider adapters must match this snapshot
/// before creating a process; task text and current UI settings cannot widen it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionPolicy {
    pub project_root: String,
    pub filesystem: FilesystemRights,
}

pub mod revision_state {
    pub const OPEN: &str = "open";
    pub const SUPERSEDED: &str = "superseded";
    pub const REVOKED: &str = "revoked";
}

pub mod attempt_state {
    /// The possibly-sent marker is committed; the effect may or may not have
    /// reached the native process.
    pub const PRESEND: &str = "presend";
    pub const RUNNING: &str = "running";
    pub const EXITED: &str = "exited";
    pub const SPAWN_FAILED: &str = "spawn_failed";
    pub const TIMED_OUT: &str = "timed_out";
    pub const CANCELLED: &str = "cancelled";
    pub const INTERRUPTED: &str = "interrupted";
    /// A previous owner disappeared while this attempt was presend/running.
    pub const UNKNOWN_AFTER_CRASH: &str = "unknown_after_crash";
    pub const UNKNOWN: &str = "unknown";
}

pub mod assignment_state {
    pub const ACCEPTED: &str = "accepted";
    pub const WORKER_RUNNING: &str = "worker_running";
    pub const RESULT_READY: &str = "result_ready";
    pub const WORKER_FAILED: &str = "worker_failed";
    pub const REVOKED: &str = "revoked";
    pub const UNKNOWN: &str = "unknown";
    pub const STALE: &str = "stale";
}

pub mod notification_state {
    /// Durable outbox row; definitely not sent.
    pub const PENDING: &str = "pending";
    /// Possibly-sent marker committed before the native write.  A crash here
    /// is Unknown and must never be retried automatically.
    pub const SENDING: &str = "sending";
    /// Native app-server accepted the turn/start request and a new turn was
    /// observed.  This is a native receipt, not model use.
    pub const ACCEPTED: &str = "accepted";
    /// The matching functionCallOutput item was observed in the returned turn.
    pub const OBSERVED: &str = "observed";
    /// The continuation turn reached a terminal state.
    pub const CONTINUED: &str = "continued";
    pub const UNKNOWN: &str = "unknown";
    pub const BLOCKED: &str = "blocked";
    pub const FAILED: &str = "failed";
    pub const SUPERSEDED: &str = "superseded";
}

pub mod result_state {
    pub const USEFUL: &str = "useful";
    pub const PARTIAL: &str = "partial";
    pub const FAILED: &str = "failed";
    pub const STALE_REVOKED: &str = "stale_revoked";
    pub const STALE_REVISION: &str = "stale_revision";
}

/// Per-recipient delivery state for one immutable result.  It is intentionally
/// separate from `notification_state`: only a recipient with its own current
/// continuation right may move to `sending`, while visibility/read/received
/// evidence is recorded without creating a model turn.
pub mod delivery_state {
    pub const PENDING: &str = "pending";
    pub const SENDING: &str = "sending";
    pub const ACCEPTED: &str = "accepted";
    pub const OBSERVED: &str = "observed";
    pub const UNKNOWN: &str = "unknown";
    pub const BLOCKED: &str = "blocked";
    pub const SUPERSEDED: &str = "superseded";
}

pub mod delivery_visibility {
    /// The bounded result text may be read by this exact recipient.
    pub const RESULT: &str = "result";
    /// Only the immutable reference/hash is visible; the body is withheld.
    pub const METADATA: &str = "metadata";
}

pub mod epistemic {
    /// Directly observed by this owner process.
    pub const HOST_OBSERVED: &str = "host_observed";
    /// Reported by a native process on the owner's own stdio connection.
    pub const NATIVE_REPORTED: &str = "native_reported";
    /// Text produced by a model.
    pub const MODEL_REPORTED: &str = "model_reported";
    /// Our inference/classification, not an observation.
    pub const INFERRED: &str = "inferred";
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Work {
    pub id: String,
    pub project: String,
    pub scope: String,
    pub created_at_ms: i64,
    pub revoked_at_ms: Option<i64>,
    pub revoke_reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Revision {
    pub work_id: String,
    pub revision: u64,
    pub created_at_ms: i64,
    pub authority: String,
    pub state: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Grant {
    pub id: String,
    pub work_id: String,
    pub revision: u64,
    pub destination: String,
    pub scope: String,
    pub allowed_task: String,
    pub allowed_task_hash: String,
    pub max_assignments: u32,
    pub used_assignments: u32,
    pub continuation: bool,
    pub created_at_ms: i64,
    pub revoked_at_ms: Option<i64>,
    pub authority: String,
    pub execution_policy: ExecutionPolicy,
}

impl Grant {
    pub fn active(&self) -> bool {
        self.revoked_at_ms.is_none() && self.used_assignments < self.max_assignments
    }
}

/// Immutable route binding.  The route is captured when the native thread is
/// created and is never re-read from a UI selection.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NativeBinding {
    pub id: String,
    pub work_id: String,
    pub revision: u64,
    pub adapter: String,
    pub adapter_version: String,
    pub connection_id: String,
    pub thread_id: String,
    pub model_reported: Option<String>,
    pub effort_reported: Option<String>,
    pub cwd: String,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Assignment {
    pub id: String,
    pub work_id: String,
    pub revision: u64,
    pub grant_id: String,
    pub binding_id: String,
    pub origin_connection: String,
    pub origin_thread: String,
    pub origin_turn: String,
    pub origin_call: String,
    pub payload_hash: String,
    pub payload_json: String,
    pub state: String,
    pub ack_json: String,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Attempt {
    pub id: String,
    pub assignment_id: String,
    pub work_id: String,
    pub revision: u64,
    pub binding_id: String,
    pub destination: String,
    pub adapter_version: String,
    pub route_json: String,
    pub state: String,
    pub presend_at_ms: i64,
    pub started_at_ms: Option<i64>,
    pub ended_at_ms: Option<i64>,
    pub pid: Option<u32>,
    pub native_session: Option<String>,
    pub exit_code: Option<i32>,
    pub diagnostic: Option<String>,
    pub native_cancel_requested_at_ms: Option<i64>,
    pub native_terminal: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResultArtifact {
    pub id: String,
    pub assignment_id: String,
    pub work_id: String,
    pub revision: u64,
    pub status: String,
    pub text: String,
    pub bytes: usize,
    pub sha256: String,
    pub reason: String,
    pub produced_at_ms: i64,
}

/// Immutable source reference for one stored result.  Recipients receive this
/// reference (plus only the fragment their visibility allows), never a copy of
/// the source event or a second result row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResultRef {
    pub id: String,
    pub work_id: String,
    pub revision: u64,
    pub assignment_id: String,
    pub attempt_id: Option<String>,
    pub status: String,
    pub bytes: usize,
    pub sha256: String,
    pub produced_at_ms: i64,
}

/// Confirmed free dsh binding that may receive one pending child result of
/// the same logical parent. The original native origin, grant and revision
/// stay on the work; this record does not replace them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfirmedAddressedReplacement {
    pub work_id: String,
    pub logical_session_id: String,
    pub origin_thread_id: String,
    pub replacement_thread_id: String,
    /// Provider of the replacement binding. A matching thread string on
    /// another provider is not this confirmation.
    #[serde(default)]
    pub replacement_provider: String,
    pub grant_id: String,
    pub revision: u64,
}

pub const KIND_REPLACEMENT_CONFIRMED: &str = "addressed_return.replacement_confirmed";
pub const KIND_PRIOR_RESULT_READ: &str = "result_read.authorized";

impl ResultArtifact {
    pub fn result_ref(&self, attempt_id: Option<String>) -> ResultRef {
        ResultRef {
            id: self.id.clone(),
            work_id: self.work_id.clone(),
            revision: self.revision,
            assignment_id: self.assignment_id.clone(),
            attempt_id,
            status: self.status.clone(),
            bytes: self.bytes,
            sha256: self.sha256.clone(),
            produced_at_ms: self.produced_at_ms,
        }
    }
}

/// Explicit recipient frozen before any delivery effect.  The identity is a
/// registered recipient, never a directory, tab title, active viewport or
/// parent-work coincidence.  `recipient_work_id`/`recipient_revision` name the
/// recipient's own authority; the source work/revision are fixed by the result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddressedRecipient {
    pub recipient_id: String,
    pub logical_session_id: String,
    pub target_connection: String,
    pub target_thread: String,
    pub recipient_work_id: String,
    pub recipient_revision: u64,
    /// Empty means read-only inbox visibility; a model effect requires a
    /// current grant on the recipient work/revision with continuation.
    #[serde(default)]
    pub grant_id: String,
    #[serde(default)]
    pub continuation: bool,
    pub visibility: String,
}

/// One durable row per (result, recipient).  The source result stays single;
/// each recipient has its own state and its own read/received evidence.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AddressedDelivery {
    pub id: String,
    pub result_id: String,
    pub work_id: String,
    pub revision: u64,
    pub assignment_id: String,
    pub attempt_id: Option<String>,
    pub recipient_id: String,
    pub logical_session_id: String,
    pub target_connection: String,
    pub target_thread: String,
    pub recipient_work_id: String,
    pub recipient_revision: u64,
    pub grant_id: String,
    pub continuation: bool,
    pub visibility: String,
    pub state: String,
    pub created_at_ms: i64,
    pub sending_at_ms: Option<i64>,
    pub accepted_at_ms: Option<i64>,
    pub observed_at_ms: Option<i64>,
    pub read_at_ms: Option<i64>,
    pub received_at_ms: Option<i64>,
    pub receipt_id: Option<String>,
    pub last_error: Option<String>,
}

/// The exact fragment one recipient may read.  `text` is absent for a
/// metadata-only visibility even though the immutable reference is returned.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AddressedRead {
    pub delivery: AddressedDelivery,
    pub result: ResultRef,
    pub text: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Notification {
    pub id: String,
    pub assignment_id: String,
    pub work_id: String,
    pub revision: u64,
    pub result_id: String,
    pub target_connection: String,
    pub target_thread: String,
    pub payload_text: String,
    pub delivery_id: String,
    pub state: String,
    pub created_at_ms: i64,
    pub sending_at_ms: Option<i64>,
    pub accepted_at_ms: Option<i64>,
    pub observed_at_ms: Option<i64>,
    pub continued_at_ms: Option<i64>,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputOrigin { DirectUser, DelegatedResult, SystemContinuation }

/// A result is data from a delegated attempt. This typed projection is the
/// integration seam; it must never enter a direct-user memory-command parser.
#[derive(Clone, Debug, Serialize)]
pub struct ReturnEnvelope<'a> {
    pub origin_kind: InputOrigin,
    pub work_id: &'a str,
    pub revision: u64,
    pub assignment_id: &'a str,
    pub result_id: &'a str,
    pub notification_id: &'a str,
    pub target_connection: &'a str,
    pub target_thread: &'a str,
}
impl Notification {
    pub fn envelope(&self) -> ReturnEnvelope<'_> {
        ReturnEnvelope { origin_kind: InputOrigin::DelegatedResult, work_id: &self.work_id,
            revision: self.revision, assignment_id: &self.assignment_id, result_id: &self.result_id,
            notification_id: &self.id, target_connection: &self.target_connection, target_thread: &self.target_thread }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Continuation {
    pub id: String,
    pub notification_id: String,
    pub work_id: String,
    pub revision: u64,
    pub native_thread: String,
    pub turn_id: String,
    pub parent_turn: Option<String>,
    pub root_turn: Option<String>,
    pub started_at_ms: i64,
    pub completed_at_ms: Option<i64>,
    pub state: String,
    pub final_text: Option<String>,
}

/// Append-only evidence envelope.  `refs_json` carries the causal seam
/// (assignment -> attempt -> native outcome -> result -> revision ->
/// continuation); `epistemic` distinguishes observation, native receipt and
/// model-reported text.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Event {
    pub id: String,
    pub work_id: String,
    pub kind: String,
    pub producer: String,
    pub adapter_version: String,
    pub epistemic: String,
    pub observed: bool,
    pub refs_json: String,
    pub payload_json: String,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NativeConnection {
    pub id: String,
    pub adapter: String,
    pub pid: u32,
    pub cli_version: Option<String>,
    pub home_reported: Option<String>,
    pub thread_id: Option<String>,
    pub status: String,
    pub started_at_ms: i64,
    pub ended_at_ms: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StartRequest {
    pub project: String,
    pub cwd: PathBuf,
    pub scope: String,
    /// The exact bounded task text the grant permits.  A model-supplied task
    /// that differs is rejected; the grant is never expanded by arguments.
    pub allowed_task: String,
    pub destination: String,
    pub primary: String,
    pub max_assignments: u32,
    pub continuation: bool,
    pub authority: String,
    pub requested_model: Option<String>,
    pub requested_effort: Option<String>,
    #[serde(default)]
    pub worker_filesystem: FilesystemRights,
    /// Selected logical primary. Empty keeps the legacy private route.
    #[serde(default)]
    pub logical_session_id: String,
    /// Thread already attached to that primary. Never a freshly minted id.
    #[serde(default)]
    pub native_thread_id: String,
    #[serde(default)]
    pub producer: String,
    #[serde(default)]
    pub zones: Vec<String>,
    #[serde(default)]
    pub session_trust: bool,
    #[serde(default)]
    pub explicit_authorization: bool,
}

/// Frozen primary the host already attached. Control records it; it does not
/// spawn a second Codex for this route.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AddressedPrimary {
    pub logical_session_id: String,
    pub provider: String,
    pub native_thread_id: String,
    pub producer: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StartView {
    pub work: Work,
    pub revision: Revision,
    pub grant: Grant,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolCall {
    pub connection_id: String,
    pub thread_id: String,
    pub turn_id: String,
    pub call_id: String,
    pub tool: String,
    pub payload: serde_json::Value,
    pub payload_hash: String,
    pub task: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum AcceptOutcome {
    Accepted {
        assignment: Assignment,
        attempt: Attempt,
        ack: String,
    },
    /// A replay of the same native call ID, or the same delegation intent under
    /// a new call ID while the one-assignment grant is already spent.  No new
    /// external effect is created.
    Existing {
        assignment: Assignment,
        ack: String,
        reused_call: bool,
    },
    Conflict {
        message: String,
    },
    Rejected {
        code: String,
        message: String,
        expected_task: Option<String>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum DeliveryDecision {
    Eligible,
    Deferred(String),
    Blocked(String),
    NoRetry(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeliverySnapshot {
    pub notification_state: String,
    pub notification_revision: u64,
    pub current_revision: u64,
    pub work_revoked: bool,
    pub revision_open: bool,
    pub continuation_right: bool,
    pub primary_idle: bool,
    pub primary_busy_reason: Option<String>,
    pub pending_permission: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Check {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RunOutcome {
    #[serde(default)]
    pub direct_outcome: bool,
    pub work_id: String,
    pub binding_id: Option<String>,
    pub thread_id: Option<String>,
    pub assignment_id: Option<String>,
    pub attempt_id: Option<String>,
    pub result_id: Option<String>,
    pub notification_id: Option<String>,
    pub continuation_id: Option<String>,
    pub assignment_ack_ms: Option<i64>,
    pub worker_started: bool,
    pub worker_exit_code: Option<i32>,
    pub result_status: Option<String>,
    pub notification_state: Option<String>,
    pub continuation_state: Option<String>,
    pub primary_final_text: Option<String>,
    pub checks: Vec<Check>,
    pub diagnostics: Vec<String>,
    pub proof_path: Option<String>,
    pub elapsed_ms: i64,
}
