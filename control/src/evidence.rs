//! Evidence helpers: stable source events with causal refs, bounded text and
//! conservative redaction.  A native schema shape or a model message is not
//! runtime proof; the `epistemic` field keeps that distinction explicit.

use crate::ids::{new_id, now_ms, sha256_hex};
use crate::model::{Event, epistemic};
use serde_json::{Value, json};

pub const MAX_RESULT_BYTES: usize = 16 * 1024;
pub const MAX_EVENT_PAYLOAD_BYTES: usize = 8 * 1024;
pub const MAX_STDERR_SUMMARY_BYTES: usize = 512;

/// Launch metadata only. Native service text and environment values are never
/// part of a persisted failure or a result returned to another CLI.
#[derive(Clone, Debug, serde::Serialize)]
pub struct NativeStartFailure {
    pub code: &'static str,
    pub process_created: bool,
    pub pid: Option<u32>,
    pub os_code: Option<u32>,
    pub cleanup_confirmed: Option<bool>,
}
impl NativeStartFailure {
    pub fn preflight() -> Self {
        Self { code: "native_preflight_failed", process_created: false,
            pid: None, os_code: None, cleanup_confirmed: None }
    }
    pub fn stdio(pid: u32) -> Self {
        Self { code: "native_stdio_unavailable", process_created: true,
            pid: Some(pid), os_code: None, cleanup_confirmed: None }
    }
    pub fn from_process(error: crate::process::ProcessError) -> Self {
        match error {
            crate::process::ProcessError::AfterCreate { code, pid, cleanup_confirmed, .. } =>
                Self { code: "native_spawn_after_create", process_created: true,
                    pid: Some(pid), os_code: Some(code), cleanup_confirmed: Some(cleanup_confirmed) },
            _ => Self { code: "native_spawn_failed", process_created: false,
                pid: None, os_code: None, cleanup_confirmed: None },
        }
    }
}
impl std::fmt::Display for NativeStartFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&serde_json::to_string(self).unwrap_or_else(|_| "native_spawn_failed".into()))
    }
}
impl std::error::Error for NativeStartFailure {}

/// Only protocol-defined numeric codes cross the diagnostic boundary. Message,
/// data, stack and arbitrary native service strings are intentionally excluded.
pub fn safe_native_error(error: &Value) -> String {
    let rpc = error.get("code").and_then(Value::as_i64)
        .filter(|code| (-32768..=-32000).contains(code));
    let http = error.get("httpStatusCode").and_then(Value::as_u64)
        .or_else(|| error.get("statusCode").and_then(Value::as_u64))
        .filter(|code| (400..=599).contains(code));
    json!({"cause": match http { Some(401) => "authentication_required", Some(403) => "access_denied", _ => "native_rpc_rejected" },
        "rpc_code": rpc, "http_status": http, "details_excluded": true}).to_string()
}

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
    if stderr.is_empty() { None } else { Some("native service output; details excluded".into()) }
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
        assert!(!s.unwrap().contains("Bearer abc"));
    }

    #[test]
    fn plain_stderr_is_short() {
        let s = safe_stderr_summary(b"dsh: permission: unknown preset\n").unwrap();
        assert_eq!(s, "native service output; details excluded");
    }
}
