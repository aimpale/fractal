//! Public P1/P2 query and view DTOs. Wire JSON is snake_case.
//!
//! These types are the single consumer shape for session index, runtime,
//! config, recovery, attachments and instruction delivery. They do not grant
//! authority and they do not carry raw prompts, auth material or native stderr.

use crate::backend::PermissionRequest;
use crate::model::{Choice, ModelChoice};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DraftSetRequest {
    pub text: String,
    pub expected_draft_revision: u64,
    pub client_edit_id: String,
    #[serde(default)]
    pub attachment_refs: Option<Vec<AttachmentRef>>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatSendRequest {
    pub text: String,
    pub expected_draft_revision: u64,
    pub expected_config_revision: u64,
    pub client_edit_id: String,
    pub attachment_refs: Vec<AttachmentRef>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatConfigRequest {
    #[serde(skip_serializing_if="Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if="Option::is_none")]
    pub effort: Option<String>,
    #[serde(skip_serializing_if="Option::is_none")]
    pub mode: Option<String>,
    pub expected_config_revision: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeCommandRequest {
    pub command_id: String,
    pub arguments: String,
    pub expected_config_revision: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContinueRequest { pub basis_revision: u64, pub kind: String }

/// Count encoded bytes without allocating an unbounded JSON buffer.
pub fn encoded_len(value: &impl Serialize, limit: usize) -> Result<usize, String> {
    struct Budget { used: usize, limit: usize }
    impl std::io::Write for Budget {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if bytes.len() > self.limit.saturating_sub(self.used) {
                return Err(std::io::Error::other("encoded JSON exceeds byte budget"));
            }
            self.used += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
    }
    let mut writer = Budget { used: 0, limit };
    serde_json::to_writer(&mut writer, value).map_err(|e| e.to_string())?;
    Ok(writer.used)
}

pub const PAGE_BYTES: usize = 256 * 1024;
pub const PAGE_HEADER_LIMIT: usize = 128;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub next: Option<String>,
    pub complete: bool,
    pub revision: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectSummary {
    pub id: String,
    pub name: String,
    pub path: String,
    pub session_count: u64,
    pub updated_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionSummary {
    pub id: String,
    pub project_id: Option<String>,
    pub title: String,
    pub provider: String,
    pub updated_at: u64,
    pub message_count: u64,
    pub draft_revision: u64,
    pub config_revision: u64,
    pub mode: String,
    pub work_id: Option<String>,
    pub recovery_state: String,
    #[serde(default)]
    pub terminal_id: String,
    #[serde(default)]
    pub terminal_alive: bool,
    #[serde(default)]
    pub terminal_background: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AttachmentRef {
    pub id: String,
    pub revision: u64,
    pub sha256: String,
    pub name: String,
    pub mime: String,
    pub size_bytes: u64,
    pub origin: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DraftAck {
    pub session_id: String,
    pub draft_revision: u64,
    pub client_edit_id: String,
    pub cleared: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChatSendResult {
    pub attempt_id: String,
    pub config_revision: u64,
    pub draft_ack: DraftAck,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CapabilityView {
    pub id: String,
    pub label: String,
    pub supported: bool,
    pub enforcement: String,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct NativeCommand {
    pub id: String,
    pub name: String,
    pub description: String,
    pub input_hint: Option<String>,
    pub supported: bool,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SafeCause {
    pub code: String,
    pub message: String,
    pub next_action: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TimingView {
    pub stage: String,
    pub millis: u64,
    pub source: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RuntimeView {
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub outcome: Option<crate::model::ObservedOutcome>,
    #[serde(default)]
    pub native_background_pending: bool,
    /// An actor/scope resource claim can outlive a typed native turn without
    /// proving an executing background task. None means not projected.
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub actor_pinned: Option<bool>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub scope_hold_reason: Option<String>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub owned_active_processes: Option<u32>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub owned_baseline_processes: Option<u32>,
    pub session_id: String,
    pub actor_id: Option<String>,
    pub attempt_id: Option<String>,
    pub connection_epoch: Option<u64>,
    pub host_epoch: u64,
    pub phase: String,
    pub busy: bool,
    pub ready: bool,
    pub observed_at: u64,
    pub cause: Option<SafeCause>,
    pub timings: Vec<TimingView>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConfigView {
    pub revision: u64,
    pub requested_model: String,
    pub requested_effort: String,
    pub requested_mode: Option<String>,
    pub effective_model: Option<String>,
    pub effective_effort: Option<String>,
    pub effective_mode: Option<String>,
    pub pending: bool,
    pub models: Vec<ModelChoice>,
    pub modes: Vec<CapabilityView>,
    /// Direct-user session trust. Default false so an old snapshot stays off.
    #[serde(default)]
    pub session_trust: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RecoveryView {
    pub state: String,
    pub reason: Option<String>,
    pub can_reattach: bool,
    pub can_continue: bool,
    pub continuation_kind: Option<String>,
    pub basis_revision: u64,
    /// Concrete continue/inspect result. Empty when the user has not chosen.
    #[serde(default)]
    pub outcome: String,
    #[serde(default)]
    pub linked_id: String,
    #[serde(default)]
    pub source_attempt: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct InstructionDelivery {
    pub source_id: String,
    pub origin: String,
    pub scope: String,
    pub revision: String,
    pub sha256: String,
    pub status: String,
    pub adapter_path: Option<String>,
    pub omission: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PermissionView {
    pub session_id: String,
    #[serde(default)]
    pub connection_epoch: u64,
    pub request: PermissionRequest,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TerminalView {
    pub endpoint: String,
    pub thread_id: String,
    pub cwd: String,
    pub available: bool,
    pub lease: String,
    #[serde(default)]
    pub input_generation: u64,
    #[serde(default)]
    pub peer_generation: u64,
    #[serde(default)]
    pub connection_seq: u64,
    #[serde(default)]
    pub lease_token: String,
    #[serde(default)]
    pub peer_connected: bool,
    #[serde(default)]
    pub managed_terminal_id: String,
    #[serde(default)]
    pub hosted_alive: bool,
    #[serde(default)]
    pub renderer_available: bool,
    #[serde(default)]
    pub background: bool,
    #[serde(default)]
    pub recovery_deadline_ms: Option<u64>,
    pub history: bool,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionView {
    pub summary: SessionSummary,
    pub draft: String,
    pub draft_revision: u64,
    pub attachment_refs: Vec<AttachmentRef>,
    /// Exact facts of the most recent attempt handed to native.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent: Option<crate::model::SentTurn>,
    pub config: ConfigView,
    pub runtime: RuntimeView,
    pub permissions: Vec<PermissionView>,
    pub commands_status: String,
    pub commands: Vec<NativeCommand>,
    pub attachment_capabilities: Vec<CapabilityView>,
    pub recovery: RecoveryView,
    pub instructions: Vec<InstructionDelivery>,
    #[serde(default)]
    pub terminal: TerminalView,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActivityView {
    /// Stable row id. A work row is always `work-` plus `work_id`.
    pub id: String,
    /// Recorded Control event, when one exists. This is not the row id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_id: Option<String>,
    pub parent_id: Option<String>,
    pub session_id: Option<String>,
    pub work_id: Option<String>,
    pub attempt_id: Option<String>,
    pub actor_id: Option<String>,
    pub provider: Option<String>,
    pub phase: String,
    pub wait_reason: Option<String>,
    pub outcome: Option<String>,
    pub observed_at: u64,
    pub source: String,
    pub details_available: bool,
}

fn none_if_empty(value: &str) -> Option<String> {
    if value.is_empty() { None } else { Some(value.to_string()) }
}

/// Known primary/worker pair. Empty legacy fields stay unknown rather than a
/// fixed `codex+dsh` label.
fn work_providers(work: &crate::model::WorkRecord) -> Option<String> {
    let primary = work.primary_provider.trim();
    let worker = work.worker_provider.trim();
    match (primary.is_empty(), worker.is_empty()) {
        (true, true) => None,
        (false, true) => Some(primary.to_string()),
        (true, false) => Some(worker.to_string()),
        (false, false) => Some(format!("{primary}+{worker}")),
    }
}

/// Host stage and terminal outcome stay on this row. A recorded Control event
/// contributes only its own kind, producer, id, time and attempt.
pub fn work_activity_view(work: &crate::model::WorkRecord) -> ActivityView {
    let stage = if work.stage.is_empty() { "unknown".to_string() } else { work.stage.clone() };
    let recorded = !work.activity.kind.is_empty();
    ActivityView {
        id: format!("work-{}", work.work_id),
        event_id: if recorded { none_if_empty(&work.activity.event_id) } else { None },
        parent_id: None,
        session_id: none_if_empty(&work.session_id),
        work_id: none_if_empty(&work.work_id),
        attempt_id: if recorded { none_if_empty(&work.activity.attempt_id) } else { None },
        actor_id: None,
        provider: work_providers(work),
        phase: stage,
        wait_reason: if recorded { none_if_empty(&work.activity.kind) } else { None },
        outcome: none_if_empty(&work.terminal_status),
        observed_at: if recorded { work.activity.at_ms } else { 0 },
        source: if recorded && !work.activity.source.is_empty() { work.activity.source.clone() } else { "host".into() },
        details_available: true,
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Cursor {
    pub index: usize,
    pub offset: usize,
    pub message_id: String,
    pub body_sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct HistoryFragment {
    pub index: usize,
    pub message_id: String,
    pub role: String,
    pub author: String,
    pub status: String,
    pub meta: String,
    pub updated_at: u64,
    pub body_sha256: String,
    pub body_offset: usize,
    pub body_total_bytes: usize,
    pub body: String,
    pub message_complete: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct HistoryPage {
    pub session_id: String,
    pub fragments: Vec<HistoryFragment>,
    pub next: Option<Cursor>,
    pub complete: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct HistoryHead {
    pub session_id: String,
    pub message_count: u64,
}

#[derive(Serialize, Deserialize)]
struct OpaqueCursor {
    revision: u64,
    filter: String,
    offset: usize,
}

fn encode_cursor(cursor: &OpaqueCursor) -> String {
    let bytes = serde_json::to_vec(cursor).unwrap_or_default();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn decode_cursor(text: &str) -> Option<OpaqueCursor> {
    if text.len() % 2 != 0 || text.len() > 4096 { return None; }
    let mut bytes = Vec::with_capacity(text.len() / 2);
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let pair: String = chars[i..i + 2].iter().collect();
        bytes.push(u8::from_str_radix(&pair, 16).ok()?);
        i += 2;
    }
    serde_json::from_slice(&bytes).ok()
}

/// Page a stable slice. The cursor binds revision, filter and offset.
/// One header that cannot fit is `too_large`, not an empty forever-next.
pub fn page_items<T: Serialize + Clone>(
    items: &[T],
    revision: u64,
    filter: &str,
    cursor: Option<&str>,
) -> Result<Page<T>, &'static str> {
    page_selected(revision, filter, cursor, items.len(), |index| items[index].clone())
}

/// Page by index. Rows before the cursor are not materialized.
/// The cursor still binds the true host revision, filter and offset.
pub fn page_selected<T: Serialize>(
    revision: u64,
    filter: &str,
    cursor: Option<&str>,
    len: usize,
    mut materialize: impl FnMut(usize) -> T,
) -> Result<Page<T>, &'static str> {
    let mut offset = 0usize;
    if let Some(cursor) = cursor.filter(|c| !c.is_empty()) {
        let parsed = decode_cursor(cursor).ok_or("invalid_cursor")?;
        if parsed.revision != revision || parsed.filter != filter { return Err("stale_cursor"); }
        offset = parsed.offset;
    }
    if offset > len { return Err("stale_cursor"); }
    let mut page = Page { items: Vec::new(), next: None, complete: false, revision };
    let mut used = 256usize;
    while offset < len && page.items.len() < PAGE_HEADER_LIMIT {
        let item = materialize(offset);
        let size = match encoded_len(&item, PAGE_BYTES) {
            Ok(size) => size,
            Err(_) if page.items.is_empty() => return Err("too_large"),
            Err(_) => break,
        };
        if used + size + 2 > PAGE_BYTES {
            if page.items.is_empty() { return Err("too_large"); }
            break;
        }
        used += size + 2;
        page.items.push(item);
        offset += 1;
    }
    page.complete = offset == len;
    if !page.complete {
        page.next = Some(encode_cursor(&OpaqueCursor { revision, filter: filter.into(), offset }));
    }
    Ok(page)
}

pub fn attachment_ref_from(id: &str, revision: u64, sha: &str, name: &str, mime: &str, size: u64) -> AttachmentRef {
    AttachmentRef {
        id: id.into(), revision, sha256: sha.into(), name: name.into(), mime: mime.into(),
        size_bytes: size, origin: "explicit_user_file".into(),
    }
}

pub fn text_attachment_capability() -> CapabilityView {
    CapabilityView {
        id: "text".into(),
        label: "Bounded UTF-8 file".into(),
        supported: true,
        enforcement: "cooperative".into(),
        reason: Some("staged bytes are sent on the real prompt path; this is not an OS sandbox".into()),
    }
}

pub fn binary_attachment_capability() -> CapabilityView {
    CapabilityView {
        id: "binary".into(),
        label: "Binary or image file".into(),
        supported: false,
        enforcement: "unsupported".into(),
        reason: Some("no verified native binary attachment path is advertised".into()),
    }
}

/// Offered effort when the user left it unspecified, or the explicit offered value.
/// An explicit value that the catalog does not list is refused. No invented scale.
pub fn confirmed_effort(efforts: &[Choice], default_effort: &str, wanted: &str) -> Option<String> {
    if !wanted.is_empty() {
        return efforts.iter().any(|e| e.id == wanted).then(|| wanted.to_string());
    }
    if efforts.is_empty() { return Some(String::new()); }
    efforts.iter().any(|e| e.id == default_effort).then(|| default_effort.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_cover_every_header_and_a_changed_revision_is_stale() {
        let items: Vec<SessionSummary> = (0..130).map(|n| SessionSummary {
            id: format!("s{n}"), project_id: None, title: format!("t{n}"), provider: "codex".into(),
            updated_at: n as u64, message_count: 0, draft_revision: 0, config_revision: 0,
            mode: "chat".into(), work_id: None, recovery_state: "idle".into(),
            terminal_id: String::new(), terminal_alive: false, terminal_background: false,
        }).collect();
        let first = page_items(&items, 3, "all", None).unwrap();
        assert!(!first.complete);
        assert_eq!(first.items.len(), 128);
        let second = page_items(&items, 3, "all", first.next.as_deref()).unwrap();
        assert!(second.complete);
        assert_eq!(second.items.len(), 2);
        assert_eq!(second.items[1].id, "s129");
        assert_eq!(page_items(&items, 4, "all", first.next.as_deref()).unwrap_err(), "stale_cursor");
        assert_eq!(page_items(&items, 3, "project:p", first.next.as_deref()).unwrap_err(), "stale_cursor");
    }

    #[test]
    fn selected_page_materializes_only_the_requested_offset() {
        let mut built = Vec::new();
        let first = page_selected(7, "activity:s@1", None, 131, |index| {
            built.push(index);
            index
        }).unwrap();
        assert_eq!(first.revision, 7);
        assert_eq!(first.items.len(), 128);
        assert_eq!(built, (0..128).collect::<Vec<_>>());
        built.clear();
        let second = page_selected(7, "activity:s@1", first.next.as_deref(), 131, |index| {
            built.push(index);
            index
        }).unwrap();
        assert!(second.complete);
        assert_eq!(second.revision, 7);
        assert_eq!(built, vec![128, 129, 130]);
        assert_eq!(page_selected(8, "activity:s@1", first.next.as_deref(), 131, |_| 0).unwrap_err(), "stale_cursor");
    }

    #[test]
    fn explicit_unknown_effort_is_not_replaced() {
        let efforts = vec![Choice { id: "low".into(), label: "Low".into(), detail: String::new() }];
        assert_eq!(confirmed_effort(&efforts, "low", "max"), None);
        assert_eq!(confirmed_effort(&efforts, "low", "").as_deref(), Some("low"));
        assert_eq!(confirmed_effort(&[], "", "high").as_deref(), None);
        assert_eq!(confirmed_effort(&[], "", "").as_deref(), Some(""));
    }
}
