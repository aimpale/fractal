//! Versioned, bounded local wire contract between the host and its clients.
//!
//! Only cooperating same-user clients are supported. This is not a hostile
//! same-account sandbox. Display strings never carry authority: commands name
//! opaque IDs and the host resolves them against its own state.

use crate::model::{AppState, ChatMessage, Choice, CommandReceipt, ModelChoice, Project};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const PROTOCOL: u32 = 2;
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;
pub const PAGE_BUDGET_BYTES: usize = 512 * 1024;
pub const MAX_PENDING_COMMANDS: usize = 32;
pub const MAX_NOTIFICATIONS: usize = 64;
pub const SNAPSHOT_MESSAGE_LIMIT: usize = 240;

pub const OP_SNAPSHOT: &str = "snapshot";
pub const OP_HISTORY: &str = "history.page";
pub const OP_PROJECT_ENSURE: &str = "project.ensure";
pub const OP_SESSION_CREATE: &str = "session.create";
pub const OP_SESSION_SELECT: &str = "session.select";
pub const OP_SESSION_CLOSE: &str = "session.close";
pub const OP_SESSION_PREPARE: &str = "session.prepare";
pub const OP_SESSION_CONTINUE: &str = "session.continue";
/// Verified ordinary switch of one logical session's live adapter. The session
/// ID, messages, permissions and draft stay; the native binding is replaced.
pub const OP_SESSION_SWITCH_PROVIDER: &str = "session.switch_provider";
pub const OP_SESSION_RESTART_NATIVE: &str = "session.restart_native";
pub const OP_VIEWER_SAVE: &str = "viewer.save";
pub const OP_PROJECT_LIST: &str = "project.list";
pub const OP_PROJECT_CREATE: &str = "project.create";
pub const OP_SESSION_LIST: &str = "session.list";
pub const OP_SESSION_INSPECT: &str = "session.inspect";
pub const OP_SESSION_ARCHIVE_INSPECT: &str = "session.archive.inspect";
pub const OP_ACTIVITY_PAGE: &str = "activity.page";
pub const OP_DRAFT_SET: &str = "draft.set";
pub const OP_CHAT_SEND: &str = "chat.send";
pub const OP_CHAT_NATIVE: &str = "chat.native_command";
/// Explicit, typed E1 rule operation (confirm/correct/withdraw). Ordinary text
/// never reaches this path: the payload carries a canonical `E1RuleChange`.
pub const OP_MEMORY_RULE: &str = "memory.rule";
/// Read-only current-rule address for a tab that received the rule from
/// another logical history. Never commits or withdraws.
pub const OP_CODEX_TOOL_HINT: &str = "memory.codexToolHint";
pub const OP_MEMORY_STATE: &str = "memory.state";
/// Explicit input-lease transfer between the ordinary GUI and the native TUI.
pub const OP_TERMINAL_LEASE: &str = "terminal.lease";
pub const OP_TERMINAL_OPEN: &str = "terminal.open";
pub const OP_TERMINAL_ATTACH: &str = "terminal.attach";
pub const OP_TERMINAL_SNAPSHOT: &str = "terminal.snapshot";
pub const OP_TERMINAL_WRITE: &str = "terminal.write";
/// Resize the same managed PTY/VT using the current renderer capability.
pub const OP_TERMINAL_RESIZE: &str = "terminal.resize";
pub const OP_TERMINAL_CLOSE: &str = "terminal.close";
pub const OP_TERMINAL_BACKGROUND: &str = "terminal.background";
pub const OP_TERMINAL_TERMINATE: &str = "terminal.terminate";
pub const OP_WINDOW_CLOSE: &str = "window.close";
pub const OP_ATTACHMENT_PREPARE: &str = "attachment.prepare";
pub const OP_ATTACHMENT_REMOVE: &str = "attachment.remove";
pub const OP_CHAT_STOP: &str = "chat.stop";
pub const OP_CHAT_PERMISSION: &str = "chat.permission";
pub const OP_CHAT_CONFIG: &str = "chat.config";
pub const OP_WORK_START: &str = "work.start";
pub const OP_WORK_PROPOSAL_DECIDE: &str = "work.proposal.decide";
pub const OP_WORK_STATUS: &str = "work.status";
pub const OP_WORK_INSPECT: &str = "work.inspect";
pub const OP_WORK_READ: &str = "work.read";
pub const OP_WORK_REVOKE: &str = "work.revoke";
pub const OP_WORK_STOP: &str = "work.stop";
pub const OP_PROVIDER_STATUS: &str = "provider.status";
pub const OP_SHUTDOWN: &str = "host.shutdown";

/// Read-only provider availability/auth projection. `auth` is only
/// `ok|login_required|unknown`; capabilities and model catalogues stay in their
/// existing separate snapshot fields. The executable/profile are observation
/// context, never credentials.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderStatus {
    pub id: String,
    pub label: String,
    pub installed: Option<bool>,
    pub auth: String,
    pub reason: Option<String>,
    pub source: String,
    pub observed_at: Option<u64>,
    /// True only when the auth observation belongs to the current live native
    /// connection. A cached auth fact is still distinguishable when false.
    pub live: bool,
    pub executable: Option<String>,
    pub profile: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClientHello {
    pub protocol: u32,
    pub kind: String,
    pub home: String,
    pub role: String,
    pub client_id: String,
    /// Host-issued opaque capability for a linked control lane. Empty on the
    /// ordinary owner handshake and never trusted as an identity by itself.
    #[serde(default)]
    pub owner_capability: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ServerHello {
    pub protocol: u32,
    pub kind: String,
    pub home: String,
    pub host_epoch: u64,
    /// Observed by the serving process. Older hosts omit this diagnostic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_executable: Option<std::path::PathBuf>,
    #[serde(default)]
    pub client_id: String,
    #[serde(default)]
    pub owner_capability: String,
    /// Host-issued generation of this confirmed IPC client connection. It is
    /// separate from the native connection epoch.
    #[serde(default)]
    pub client_generation: u64,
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
    /// Connection incarnation, not the viewer's mutable selection.
    #[serde(default)]
    pub expected_epoch: Option<u64>,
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

pub use crate::presentation::PermissionView;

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
    /// Bounded per-session runtime facts. Omitted entries stay available through session.inspect.
    #[serde(default)]
    pub runtime: std::collections::BTreeMap<String, crate::presentation::RuntimeView>,
    #[serde(default)]
    pub runtime_truncated: bool,
}

impl Snapshot {
    pub fn redacted(mut self) -> Self {
        // Receipts are a host-internal idempotency ledger, not a viewer page.
        self.state.receipts.clear();
        self
    }
}

pub use crate::presentation::encoded_len;

/// The entire projection, including native catalogues, permissions, work facts
/// and diagnostics, must fit. Caller surfaces an explicit fault/reset on Err;
/// it must not drop a permission or silently send an oversized frame.
pub fn bound_snapshot(snapshot: Snapshot) -> Result<Snapshot, String> {
    encoded_len(&snapshot, PAGE_BUDGET_BYTES)?;
    Ok(snapshot)
}

/// Construct a viewer page without first cloning durable histories/receipts.
/// Selected project/session go first; other headers and recent work records
/// consume a finite budget. Omitted data stays durable and is explicitly marked.
/// Full message bodies, including a single oversized message, use history.page.
pub fn bounded_snapshot_state(state: &AppState) -> (AppState, bool) {
    let mut view = AppState {
        version: state.version,
        host_epoch_last: state.host_epoch_last,
        clean_shutdown: state.clean_shutdown,
        active_project: state.active_project.clone(),
        active_session: state.active_session.clone(),
        last_provider: state.last_provider.clone(),
        presentation: state.presentation.clone(),
        index_revision: state.index_revision,
        ..Default::default()
    };
    let mut truncated = false;
    // A valid 120000-character draft may occupy 480000 UTF-8 bytes. Preserve
    // that active session instead of dropping its header under a 448KiB cap.
    // The final whole-snapshot check still includes catalogue/permission data.
    let mut budget = PAGE_BUDGET_BYTES.saturating_sub(16 * 1024);
    let selected_work = state.active_session().and_then(|s| s.work_id.as_deref());
    // A valid result plus final response/facts can exceed 64KiB. Preserve the
    // selected work's identity/facts before optional history consumes its page.
    let reserved_work = selected_work.and_then(|id| state.work(id))
        .and_then(|work| encoded_len(work, budget.saturating_sub(4096)).ok())
        .map(|size| size + 2).unwrap_or(0);
    budget = budget.saturating_sub(reserved_work);
    let selected = state.active_project.as_deref();
    for active in [true, false] {
      for project in state.projects.iter().filter(|p| (Some(p.id.as_str()) == selected) == active) {
        // Measure borrowed fields before cloning. Existing data can exceed an
        // admission limit after an older writer or a damaged import.
        let header = (&project.id, &project.name, &project.path, &project.active_session);
        let Ok(size) = encoded_len(&header, budget.min(16 * 1024)) else { truncated = true; continue; };
        budget = budget.saturating_sub(size + 128);
        let mut p = Project { id: project.id.clone(), name: project.name.clone(), path: project.path.clone(),
            active_session: project.active_session.clone(), sessions: Vec::new() };
        for selected_session in [true, false] {
          for session in project.sessions.iter().filter(|s| (Some(s.id.as_str()) == state.active_session.as_deref()) == selected_session) {
            let header = session.without_messages();
            let limit = if selected_session { budget } else { budget.min(16 * 1024) };
            let Ok(size) = encoded_len(&header, limit) else { truncated = true; continue; };
            budget = budget.saturating_sub(size + 256);
            let mut s = session.without_messages();
            if selected_session {
                for message in session.messages.iter().rev().take(SNAPSHOT_MESSAGE_LIMIT) {
                    // Reserve room for other projects and work facts. A body too
                    // large for a page is read through the fragment endpoint.
                    let message_limit = budget.min(128 * 1024);
                    let (projected, size) = match encoded_len(message, message_limit) {
                        Ok(size) => (None, size),
                        Err(_) => {
                            // A large newest body must not make a real session
                            // look empty. Copy only a small prefix, never the
                            // whole durable body; clearly identify the excerpt.
                            let header = (&message.id, &message.role, &message.author, &message.status, &message.meta);
                            if encoded_len(&header, message_limit.min(16 * 1024)).is_err() { truncated = true; break; }
                            let mut end = message.body.len().min(16 * 1024);
                            while !message.body.is_char_boundary(end) { end -= 1; }
                            let excerpt = ChatMessage { id: message.id.clone(), role: message.role.clone(),
                                author: message.author.clone(), status: message.status.clone(), updated_at: message.updated_at,
                                display_mode: message.display_mode.clone(), display_raw: message.display_raw.clone(),
                                origin_id: message.origin_id.clone(),
                                meta: format!("{} · projection_fragment", message.meta),
                                body: format!("{}\n\n[Показан фрагмент длинного сообщения.]", &message.body[..end]) };
                            let Ok(size) = encoded_len(&excerpt, message_limit) else { truncated = true; break; };
                            truncated = true;
                            (Some(excerpt), size)
                        }
                    };
                    if size + 2 > budget { truncated = true; break; }
                    budget -= size + 2;
                    s.messages.push(projected.unwrap_or_else(|| message.clone()));
                }
                s.messages.reverse();
            }
            truncated |= selected_session && s.messages.len() != session.messages.len();
            p.sessions.push(s);
          }
        }
        view.projects.push(p);
      }
    }
    budget += reserved_work;
    for selected in [true, false] {
      for work in state.works.iter().rev().filter(|w| (Some(w.work_id.as_str()) == selected_work) == selected) {
        let Ok(size) = encoded_len(work, budget) else { truncated = true; continue; };
        if size + 2 > budget { truncated = true; continue; }
        budget -= size + 2;
        view.works.push(work.clone());
      }
    }
    view.works.reverse();
    for session in &state.unbound_sessions {
        let header = session.without_messages();
        let Ok(size) = encoded_len(&header, budget.min(16 * 1024)) else { truncated = true; continue; };
        if size + 2 > budget { truncated = true; continue; }
        budget = budget.saturating_sub(size + 2);
        view.unbound_sessions.push(header);
    }
    if view.unbound_sessions.len() != state.unbound_sessions.len() { truncated = true; }
    (view, truncated)
}

#[cfg(test)]
mod bounds_tests {
    use super::*;
    use crate::model::{ChatMessage, ReceiptRecord};

    fn snapshot(state: AppState) -> Snapshot {
        Snapshot { protocol: PROTOCOL, kind: "snapshot".into(), home: "fixture".into(),
            host_epoch: 1, seq: 1, state, catalogs: BTreeMap::new(), contexts: BTreeMap::new(),
            connected_sessions: Vec::new(), permissions: Vec::new(), status_line: String::new(),
            process_label: String::new(), process_text: String::new(), notices: Vec::new(), history_truncated: false,
            runtime: BTreeMap::new(), runtime_truncated: false }
    }

    #[test]
    fn projection_preserves_source_and_does_not_copy_oversized_histories_or_receipts() {
        let mut state = AppState::default_for(std::path::Path::new("."));
        let id = state.new_session("codex").unwrap();
        let body = "🙂\"\n".repeat(100_000);
        state.session_mut(&id).unwrap().messages.push(ChatMessage::new("assistant", "MODEL", &body));
        state.receipts.push(ReceiptRecord { result_json: body.clone(), ..Default::default() });
        let (view, truncated) = bounded_snapshot_state(&state);
        assert!(truncated);
        assert!(view.receipts.is_empty());
        let excerpt = &view.session(&id).unwrap().messages[0];
        assert!(excerpt.meta.contains("projection_fragment"));
        assert!(excerpt.body.contains("Показан фрагмент"));
        assert!(excerpt.body.len() < 17 * 1024);
        assert!(bound_snapshot(snapshot(view)).is_ok());
        assert_eq!(state.session(&id).unwrap().messages[0].body, body);
        assert_eq!(state.receipts[0].result_json, body);
    }

    #[test]
    fn complete_wire_budget_includes_catalogue_and_json_escaping() {
        let mut value = snapshot(AppState::default_for(std::path::Path::new(".")));
        value.catalogs.insert("native".into(), CatalogView {
            current_model: "\\\"\n".repeat(PAGE_BUDGET_BYTES / 3), ..Default::default()
        });
        assert!(bound_snapshot(value).is_err());
        assert_eq!(encoded_len(&"🙂", 6).unwrap(), 6);
        assert!(encoded_len(&"\n\n", 5).is_err());
    }

    #[test]
    fn maximum_valid_unicode_draft_remains_in_selected_session_projection() {
        let mut state = AppState::default_for(std::path::Path::new("."));
        let id = state.new_session("codex").unwrap();
        let draft = "🙂".repeat(120_000);
        state.session_mut(&id).unwrap().draft = draft.clone();
        let (view, _) = bounded_snapshot_state(&state);
        assert_eq!(view.session(&id).unwrap().draft, draft);
        assert!(bound_snapshot(snapshot(view)).is_ok());
    }

    #[test]
    fn selected_work_larger_than_old_arbitrary_cap_keeps_identity_and_facts() {
        let mut state = AppState::default_for(std::path::Path::new("."));
        let id = state.new_session("codex").unwrap();
        state.session_mut(&id).unwrap().work_id = Some("selected-work".into());
        state.works.push(crate::model::WorkRecord {
            work_id: "selected-work".into(), session_id: id,
            result_text: "Ж".repeat(20_000), primary_final_text: "🙂".repeat(12_000),
            stage: "unknown".into(), needs_human: true,
            facts: vec![crate::model::WorkFactRecord { label: "Проверка".into(), value: "not_assessed".into(),
                status: "unknown".into(), source: "fixture".into(), event_ref: "owned".into(), epistemic: "host_observed".into() }],
            ..Default::default()
        });
        assert!(encoded_len(&state.works[0], 64 * 1024).is_err());
        let (view, _) = bounded_snapshot_state(&state);
        let work = view.work("selected-work").unwrap();
        assert_eq!(work.stage, "unknown");
        assert!(work.needs_human);
        assert_eq!(work.facts[0].value, "not_assessed");
        assert_eq!(work.result_text, state.works[0].result_text);
        assert!(bound_snapshot(snapshot(view)).is_ok());
    }
}
