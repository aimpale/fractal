//! Evidence helpers: stable source events with causal refs, bounded text and
//! conservative redaction.  A native schema shape or a model message is not
//! runtime proof; the `epistemic` field keeps that distinction explicit.

use crate::ids::{new_id, now_ms, sha256_hex};
use crate::model::{Event, epistemic};
use serde_json::{Value, json};

pub const MAX_RESULT_BYTES: usize = 16 * 1024;
pub const MAX_EVENT_PAYLOAD_BYTES: usize = 8 * 1024;
pub const MAX_STDERR_SUMMARY_BYTES: usize = 512;

#[derive(Clone, Debug)]
pub struct EventDraft {
    pub work_id: String,
    pub kind: String,
    pub producer: String,
    pub adapter_version: String,
    pub epistemic: String,
    pub observed: bool,
    pub refs: Value,
    pub payload: Value,
}

impl EventDraft {
    pub fn host(
        work_id: &str,
        kind: &str,
        producer: &str,
        adapter_version: &str,
        refs: Value,
        payload: Value,
    ) -> Self {
        Self {
            work_id: work_id.to_string(),
            kind: kind.to_string(),
            producer: producer.to_string(),
            adapter_version: adapter_version.to_string(),
            epistemic: epistemic::HOST_OBSERVED.to_string(),
            observed: true,
            refs,
            payload,
        }
    }

    pub fn native(
        work_id: &str,
        kind: &str,
        producer: &str,
        adapter_version: &str,
        refs: Value,
        payload: Value,
    ) -> Self {
        Self {
            epistemic: epistemic::NATIVE_REPORTED.to_string(),
            ..Self::host(work_id, kind, producer, adapter_version, refs, payload)
        }
    }

    pub fn model(
        work_id: &str,
        kind: &str,
        producer: &str,
        adapter_version: &str,
        refs: Value,
        payload: Value,
    ) -> Self {
        Self {
            epistemic: epistemic::MODEL_REPORTED.to_string(),
            observed: false,
            ..Self::host(work_id, kind, producer, adapter_version, refs, payload)
        }
    }

    pub fn inferred(
        work_id: &str,
        kind: &str,
        producer: &str,
        adapter_version: &str,
        refs: Value,
        payload: Value,
    ) -> Self {
        Self {
            epistemic: epistemic::INFERRED.to_string(),
            observed: false,
            ..Self::host(work_id, kind, producer, adapter_version, refs, payload)
        }
    }

    pub fn into_event(self) -> Event {
        Event {
            id: new_id("evt"),
            work_id: self.work_id,
            kind: self.kind,
            producer: self.producer,
            adapter_version: self.adapter_version,
            epistemic: self.epistemic,
            observed: self.observed,
            refs_json: canonical_bounded(&self.refs, MAX_EVENT_PAYLOAD_BYTES),
            payload_json: canonical_bounded(&self.payload, MAX_EVENT_PAYLOAD_BYTES),
            created_at_ms: now_ms(),
        }
    }
}

fn canonical_bounded(value: &Value, limit: usize) -> String {
    let text = crate::ids::canonical_json(value);
    if text.len() <= limit {
        return text;
    }
    let truncated = truncate_utf8(&text, limit);
    json!({
        "truncated": true,
        "bytes_before": text.len(),
        "sha256": sha256_hex(text.as_bytes()),
        "head": truncated,
    })
    .to_string()
}

/// Bound text on a UTF-8 boundary.  The byte count and hash of the original are
/// kept separately by the caller where useful.
pub fn truncate_utf8(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

pub struct BoundedText {
    pub text: String,
    pub original_bytes: usize,
    pub sha256: String,
    pub truncated: bool,
}

pub fn bound_result(text: &str) -> BoundedText {
    let original_bytes = text.len();
    let truncated = original_bytes > MAX_RESULT_BYTES;
    BoundedText {
        text: truncate_utf8(text, MAX_RESULT_BYTES),
        original_bytes,
        sha256: sha256_hex(text.as_bytes()),
        truncated,
    }
}

/// Extract only a short, path-free diagnostic hint from native stderr.  Raw
/// stderr may contain profile/auth material, so it is never retained.
pub fn safe_stderr_summary(stderr: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(stderr);
    let line = text
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    let lower = line.to_ascii_lowercase();
    if lower.contains("authorization")
        || lower.contains("api key")
        || lower.contains("apikey")
        || lower.contains("token")
        || lower.contains("cookie")
        || lower.contains("secret")
    {
        return Some("<redacted native stderr diagnostic>".to_string());
    }
    let cleaned = line.replace('\\', "/");
    let cleaned = cleaned
        .split_whitespace()
        .map(|part| {
            if part.contains(":/") && part.len() > 12 {
                "<path>"
            } else {
                part
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    Some(truncate_utf8(&cleaned, MAX_STDERR_SUMMARY_BYTES))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_hash_is_order_independent() {
        let a = json!({"b": 2, "a": {"z": 1, "y": [true, null]}});
        let b = json!({"a": {"y": [true, null], "z": 1}, "b": 2});
        assert_eq!(crate::ids::canonical_hash(&a), crate::ids::canonical_hash(&b));
        assert_ne!(crate::ids::canonical_hash(&a), crate::ids::canonical_hash(&json!({"a": 1})));
    }

    #[test]
    fn result_is_bounded_on_utf8_boundary() {
        let text = "я".repeat(MAX_RESULT_BYTES);
        let b = bound_result(&text);
        assert!(b.truncated);
        assert!(b.text.len() <= MAX_RESULT_BYTES);
        assert!(b.text.is_char_boundary(b.text.len()));
    }

    #[test]
    fn secret_stderr_is_redacted() {
        let s = safe_stderr_summary(b"Error: Authorization: Bearer abc\n");
        assert!(s.unwrap().contains("redacted"));
    }

    #[test]
    fn plain_stderr_is_short() {
        let s = safe_stderr_summary(b"dsh: permission: unknown preset\n").unwrap();
        assert!(s.contains("unknown preset"));
    }
}
