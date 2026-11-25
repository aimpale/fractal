//! Shared, side-effect-free helpers for the native dsh adapter.

use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;

pub(crate) const MAX_SESSION_ID_BYTES: usize = 128;
pub(crate) const MAX_PROFILE_BYTES: usize = 64;

pub(crate) fn sha256_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

pub(crate) fn sha256_file(path: &Path) -> Result<(String, u64), String> {
    let mut file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut bytes = 0u64;
    loop {
        let read = file.read(&mut buffer).map_err(|error| error.to_string())?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        bytes = bytes.saturating_add(read as u64);
    }
    Ok((format!("{:x}", hasher.finalize()), bytes))
}

/// Read at most `limit` bytes; an over-limit file is reported instead of being
/// silently truncated. Used for small native projections/patch files.
pub(crate) fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let metadata = std::fs::metadata(path).map_err(|error| error.to_string())?;
    if metadata.len() > limit {
        return Err(format!(
            "{} is {} bytes, over the {} byte read limit",
            path.display(),
            metadata.len(),
            limit
        ));
    }
    std::fs::read(path).map_err(|error| error.to_string())
}

pub(crate) fn truncate_utf8(text: &str, max_bytes: usize) -> (String, bool) {
    if text.len() <= max_bytes {
        return (text.to_string(), false);
    }
    let mut end = max_bytes.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_string(), true)
}

/// Compare paths after canonicalization when possible. Windows drive-letter
/// case is not an identity change.
pub(crate) fn same_path(left: &Path, right: &Path) -> bool {
    let left = std::fs::canonicalize(left).unwrap_or_else(|_| left.to_path_buf());
    let right = std::fs::canonicalize(right).unwrap_or_else(|_| right.to_path_buf());
    if cfg!(windows) {
        left.to_string_lossy()
            .eq_ignore_ascii_case(&right.to_string_lossy())
    } else {
        left == right
    }
}

pub(crate) fn safe_session_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_SESSION_ID_BYTES
        && !value.contains("..")
        && value != "."
        && value != ".."
        && value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.' | ':'))
}

pub(crate) fn safe_profile_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_PROFILE_BYTES
        && !value.contains("..")
        && value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.'))
}

pub(crate) fn json_u64(value: Option<&serde_json::Value>) -> Option<u64> {
    value.and_then(serde_json::Value::as_u64)
}

pub(crate) fn json_str(value: Option<&serde_json::Value>) -> Option<String> {
    value
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
}

pub(crate) fn json_bool(value: Option<&serde_json::Value>) -> Option<bool> {
    value.and_then(serde_json::Value::as_bool)
}

pub(crate) fn value_at<'a>(value: &'a serde_json::Value, path: &[&str]) -> Option<&'a serde_json::Value> {
    let mut current = value;
    for key in path {
        current = current.get(*key)?;
    }
    Some(current)
}

pub(crate) fn string_at(value: &serde_json::Value, path: &[&str]) -> Option<String> {
    json_str(value_at(value, path))
}

pub(crate) fn u64_at(value: &serde_json::Value, path: &[&str]) -> Option<u64> {
    json_u64(value_at(value, path))
}

pub(crate) fn bool_at(value: &serde_json::Value, path: &[&str]) -> Option<bool> {
    json_bool(value_at(value, path))
}

/// Add one optional bucket only when every contribution reported it.
pub(crate) fn add_optional(left: Option<u64>, right: Option<u64>) -> Option<u64> {
    match (left, right) {
        (Some(a), Some(b)) => Some(a.saturating_add(b)),
        _ => None,
    }
}

/// Replace `\`, `/` and `:` with `-` to reproduce the native session directory
/// tag (`--C-Users-...--`). This is a lookup hint only; `locate_log` also walks
/// the directory when the hint does not match.
pub(crate) fn native_cwd_tag(cwd: &Path) -> String {
    let mut body = String::new();
    for character in cwd.to_string_lossy().chars() {
        if matches!(character, '\\' | '/' | ':') {
            body.push('-');
        } else {
            body.push(character);
        }
    }
    format!("--{body}--")
}
