//! Read-only, bounded access to durable history. Bodies larger than a wire page
//! are split at UTF-8 boundaries; a changed in-progress message rejects its old
//! cursor rather than splicing different revisions together.

use crate::model::{AppState, CommandReceipt};
use crate::protocol::{encoded_len, CommandEnvelope};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const PAGE_BYTES: usize = 256 * 1024;
const FRAGMENT_BYTES: usize = 16 * 1024;
const MAX_FRAGMENTS: usize = 32;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cursor {
    pub index: usize,
    pub offset: usize,
    pub message_id: String,
    pub body_sha256: String,
}

#[derive(Serialize)]
struct Fragment {
    index: usize,
    message_id: String,
    role: String,
    author: String,
    status: String,
    meta: String,
    updated_at: u64,
    body_sha256: String,
    body_offset: usize,
    body_total_bytes: usize,
    body: String,
    message_complete: bool,
}

#[derive(Serialize)]
struct Page {
    session_id: String,
    fragments: Vec<Fragment>,
    next: Option<Cursor>,
    complete: bool,
}

fn digest(body: &str) -> String { format!("{:x}", Sha256::digest(body.as_bytes())) }

pub fn handle(state: &AppState, command: &CommandEnvelope, seq: u64) -> CommandReceipt {
    let reject = |code, text| CommandReceipt::rejected(&command.request_id, &command.op, seq, code, text);
    let Some(id) = command.target.get("session_id").and_then(|v| v.as_str()) else {
        return reject("invalid_argument", "history.page requires an exact session_id");
    };
    let Some(session) = state.session(id) else { return reject("not_found", "session not found"); };
    if command.payload.get("head_only").and_then(|v| v.as_bool()) == Some(true) {
        let mut result = CommandReceipt::accepted(&command.request_id, &command.op, seq, "read-only history head");
        result.result = serde_json::json!({"session_id":id,"message_count":session.messages.len()});
        return result;
    }
    let cursor_value = command.payload.get("cursor").filter(|v| !v.is_null());
    let cursor: Option<Cursor> = match cursor_value.map(|v| serde_json::from_value(v.clone())).transpose() {
        Ok(value) => value,
        Err(_) => return reject("invalid_argument", "malformed history cursor"),
    };
    let start = match command.payload.get("start_index") {
        None => 0,
        Some(value) => match value.as_u64().and_then(|v| usize::try_from(v).ok()) {
            Some(value) => value,
            None => return reject("invalid_argument", "start_index must be a nonnegative index"),
        },
    };
    let (mut index, mut offset) = cursor.as_ref().map(|c| (c.index, c.offset)).unwrap_or((start, 0));
    if index > session.messages.len() { return reject("stale_cursor", "message index no longer exists"); }
    if let Some(cursor) = &cursor {
        let Some(message) = session.messages.get(index) else { return reject("stale_cursor", "cursor points past current history"); };
        if cursor.message_id != message.id || cursor.body_sha256 != digest(&message.body) {
            return reject("stale_cursor", "message changed; restart this message with a fresh page");
        }
    }
    let mut page = Page { session_id: id.into(), fragments: Vec::new(), next: None, complete: false };
    let mut used = 1024usize;
    while index < session.messages.len() && page.fragments.len() < MAX_FRAGMENTS {
        let message = &session.messages[index];
        if offset > message.body.len() || !message.body.is_char_boundary(offset) {
            return reject("invalid_argument", "cursor offset is outside a UTF-8 body boundary");
        }
        // Inspect borrowed metadata before cloning potentially oversized fields.
        let header = (&message.id, &message.role, &message.author, &message.status, &message.meta);
        if encoded_len(&header, 32 * 1024).is_err() {
            return reject("too_large", "history message metadata exceeds bounded page support");
        }
        let mut end = offset.saturating_add(FRAGMENT_BYTES).min(message.body.len());
        while !message.body.is_char_boundary(end) { end -= 1; }
        let hash = digest(&message.body);
        let fragment = Fragment { index, message_id: message.id.clone(), role: message.role.clone(),
            author: message.author.clone(), status: message.status.clone(), meta: message.meta.clone(),
            updated_at: message.updated_at, body_sha256: hash, body_offset: offset,
            body_total_bytes: message.body.len(), body: message.body[offset..end].into(),
            message_complete: end == message.body.len() };
        let Ok(size) = encoded_len(&fragment, PAGE_BYTES.saturating_sub(used + 2048)) else { break; };
        used += size + 2;
        page.fragments.push(fragment);
        if end == message.body.len() { index += 1; offset = 0; } else { offset = end; }
    }
    page.complete = index == session.messages.len();
    if !page.complete {
        let message = &session.messages[index];
        page.next = Some(Cursor { index, offset, message_id: message.id.clone(), body_sha256: digest(&message.body) });
    }
    if !page.complete && page.fragments.is_empty() {
        return reject("too_large", "history fragment cannot fit; no cursor progress claimed");
    }
    if encoded_len(&page, PAGE_BYTES).is_err() { return reject("too_large", "history page exceeds encoded byte budget"); }
    let mut result = CommandReceipt::accepted(&command.request_id, &command.op, seq, "read-only history page");
    match serde_json::to_value(page) {
        Ok(value) => result.result = value,
        Err(_) => return reject("serialization_failed", "history page could not be encoded"),
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ChatMessage;
    use crate::protocol::{OP_HISTORY, PROTOCOL};
    use serde_json::{json, Value};

    fn request(session: &str, cursor: Value) -> CommandEnvelope {
        CommandEnvelope { protocol: PROTOCOL, kind: "command".into(), request_id: "read".into(),
            op: OP_HISTORY.into(), target: json!({"session_id":session}), payload: json!({"cursor":cursor}),
            expected_seq: None, expected_epoch: Some(1) }
    }

    #[test]
    fn oversized_unicode_and_escaped_body_roundtrips_across_bounded_pages() {
        let mut state = AppState::default_for(std::path::Path::new("."));
        let id = state.new_session("codex").unwrap();
        let body = "Ж🙂\"\\\n".repeat(120_000);
        state.session_mut(&id).unwrap().messages.push(ChatMessage::new("assistant", "MODEL", &body));
        let before = serde_json::to_vec(&state).unwrap();
        let mut cursor = Value::Null;
        let mut restored = String::new();
        let mut pages = 0;
        loop {
            let receipt = handle(&state, &request(&id, cursor), 1);
            assert_eq!(receipt.outcome, "accepted");
            assert!(encoded_len(&receipt.result, PAGE_BYTES).is_ok());
            for item in receipt.result["fragments"].as_array().unwrap() { restored.push_str(item["body"].as_str().unwrap()); }
            pages += 1;
            if receipt.result["complete"] == true { break; }
            cursor = receipt.result["next"].clone();
            assert!(pages < 100);
        }
        assert!(pages > 1);
        assert_eq!(restored, body);
        assert_eq!(before, serde_json::to_vec(&state).unwrap());
    }

    #[test]
    fn changed_stream_rejects_cursor_and_invalid_boundary_never_panics() {
        let mut state = AppState::default_for(std::path::Path::new("."));
        let id = state.new_session("codex").unwrap();
        state.session_mut(&id).unwrap().messages.push(ChatMessage::new("assistant", "MODEL", &"🙂".repeat(100_000)));
        let page = handle(&state, &request(&id, Value::Null), 1);
        let cursor = page.result["next"].clone();
        assert!(!cursor.is_null());
        let mut invalid = cursor.clone(); invalid["offset"] = json!(1);
        assert_eq!(handle(&state, &request(&id, invalid), 1).code, "invalid_argument");
        state.session_mut(&id).unwrap().messages[0].body.push('x');
        assert_eq!(handle(&state, &request(&id, cursor), 1).code, "stale_cursor");
    }

    #[test]
    fn exact_session_empty_messages_and_bad_cursor_have_explicit_outcomes() {
        let mut state = AppState::default_for(std::path::Path::new("."));
        let first = state.new_session("codex").unwrap();
        state.session_mut(&first).unwrap().messages.push(ChatMessage::new("assistant", "MODEL", ""));
        let other = state.new_session("grok").unwrap();
        assert_eq!(state.active_session.as_deref(), Some(other.as_str()));
        let page = handle(&state, &request(&first, Value::Null), 1);
        assert_eq!(page.result["fragments"].as_array().unwrap().len(), 1);
        assert_eq!(page.result["complete"], true);
        assert_eq!(handle(&state, &request("missing", Value::Null), 1).code, "not_found");
        assert_eq!(handle(&state, &request(&first, json!({"index":99})), 1).code, "invalid_argument");
    }
}
