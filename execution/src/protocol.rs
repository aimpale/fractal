//! Versioned, bounded local wire contract between the host and its clients.
//!
//! Only cooperating same-user clients are supported. This is not a hostile
//! same-account sandbox. Display strings never carry authority: commands name
//! opaque IDs and the host resolves them against its own state.

use crate::model::{AppState, Choice, CommandReceipt, ModelChoice};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const PROTOCOL: u32 = 1;
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;
pub const PAGE_BUDGET_BYTES: usize = 512 * 1024;
pub const MAX_PENDING_COMMANDS: usize = 32;
pub const MAX_NOTIFICATIONS: usize = 64;
pub const SNAPSHOT_MESSAGE_LIMIT: usize = 240;

pub const OP_SNAPSHOT: &str = "snapshot";
pub const OP_PROJECT_ENSURE: &str = "project.ensure";
pub const OP_SESSION_CREATE: &str = "session.create";
pub const OP_SESSION_SELECT: &str = "session.select";
pub const OP_SESSION_CLOSE: &str = "session.close";
pub const OP_DRAFT_SET: &str = "draft.set";
pub const OP_CHAT_SEND: &str = "chat.send";
pub const OP_CHAT_STOP: &str = "chat.stop";
pub const OP_CHAT_PERMISSION: &str = "chat.permission";
pub const OP_CHAT_CONFIG: &str = "chat.config";
pub const OP_WORK_START: &str = "work.start";
pub const OP_WORK_STATUS: &str = "work.status";
pub const OP_WORK_INSPECT: &str = "work.inspect";
pub const OP_WORK_REVOKE: &str = "work.revoke";
pub const OP_WORK_STOP: &str = "work.stop";
pub const OP_SHUTDOWN: &str = "host.shutdown";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClientHello {
    pub protocol: u32,
    pub kind: String,
    pub home: String,
    pub role: String,
    pub client_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ServerHello {
    pub protocol: u32,
    pub kind: String,
    pub home: String,
    pub host_epoch: u64,
    pub seq: u64,
    pub ok: bool,
    pub error: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CommandEnvelope {
    pub protocol: u32,
    pub kind: String,
    pub request_id: String,
    pub op: String,
    pub target: serde_json::Value,
    pub payload: serde_json::Value,
    /// Optional current snapshot sequence used by mutating UI actions. The host
    /// reports a stale/epoch-gap fault rather than silently applying a command
    /// to a different work revision.
    #[serde(default)]
    pub expected_seq: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WireReply {
    pub protocol: u32,
    pub kind: String,
    pub receipt: CommandReceipt,
    pub snapshot_seq: u64,
    /// Present only for an explicit read-only snapshot request (and initial
    /// resync). Normal mutations are followed by a broadcast snapshot.
    #[serde(default)]
    pub snapshot: Option<Snapshot>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WireEvent {
    pub protocol: u32,
    pub kind: String,
    pub event: HostEvent,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostEvent {
    Snapshot { snapshot: Snapshot },
    ResetRequired { reason: String, seq: u64 },
    Notice { text: String, seq: u64 },
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CatalogView {
    pub models: Vec<ModelChoice>,
    pub efforts: Vec<Choice>,
    pub current_model: String,
    pub current_effort: String,
    pub provider_reported: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ContextView {
    pub used: u64,
    pub size: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PermissionView {
    pub session_id: String,
    pub request: crate::backend::PermissionRequest,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
    pub protocol: u32,
    pub kind: String,
    pub home: String,
    pub host_epoch: u64,
    pub seq: u64,
    /// Viewer projection. Message bodies are bounded to the newest page; the
    /// full durable history remains in host state and is never rewritten to fit.
    pub state: AppState,
    pub catalogs: BTreeMap<String, CatalogView>,
    pub contexts: BTreeMap<String, ContextView>,
    pub connected_sessions: Vec<String>,
    pub permissions: Vec<PermissionView>,
    pub status_line: String,
    pub process_label: String,
    pub process_text: String,
    pub notices: Vec<String>,
    pub history_truncated: bool,
}

impl Snapshot {
    pub fn redacted(mut self) -> Self {
        // Receipts are a host-internal idempotency ledger, not a viewer page.
        self.state.receipts.clear();
        self
    }
}

/// Truncate only the viewer page. The canonical state retains full messages.
pub fn bounded_snapshot_state(state: &AppState) -> (AppState, bool) {
    let mut view = state.clone();
    view.receipts.clear();
    let mut truncated = false;
    let mut total_chars = 0usize;
    for project in &mut view.projects {
        project.sessions.retain(|_| true);
        for session in &mut project.sessions {
            if session.messages.len() > SNAPSHOT_MESSAGE_LIMIT {
                let drop = session.messages.len() - SNAPSHOT_MESSAGE_LIMIT;
                session.messages.drain(0..drop);
                truncated = true;
            }
            // Keep the newest messages within the shared page budget. This is a
            // display page, not a completeness claim.
            let mut kept = Vec::new();
            for message in session.messages.drain(..).rev() {
                total_chars += message.body.chars().count();
                if total_chars > PAGE_BUDGET_BYTES / 4 {
                    truncated = true;
                    break;
                }
                kept.push(message);
            }
            kept.reverse();
            session.messages = kept;
        }
    }
    (view, truncated)
}
