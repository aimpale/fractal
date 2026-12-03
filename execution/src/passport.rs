//! Address of the release passport a card decision authorizes.
//!
//! The ordinary card decision is the independent issuance: the window verified
//! exactly one object and states its path, bytes digest and source revision. A
//! caller that presents a passport presents that address; the address is never
//! taken from the caller's own request. The recipient compares the issued
//! address with the bytes read at that address before any content inspection,
//! so a substituted but formally valid passport is refused while its content
//! was never deeply inspected.

use crate::model::PassportAddress;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;

/// Same ceiling as the release manifest reader: the address covers exactly the
/// bytes that fit this budget, and a larger file is not an addressable object.
pub const MAX_PASSPORT_BYTES: u64 = 1024 * 1024;

/// One observation of the addressed bytes. The digest covers exactly the bytes
/// that were read, so later checks never reopen the file to learn the digest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObservedPassport {
    pub path: String,
    pub sha256: String,
    pub source: String,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn is_sha256_hex(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn is_source_hex(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn normalize_sha256(text: &str) -> String {
    text.trim().to_ascii_lowercase()
}

/// Bounded read of the addressed object. Refuses a directory, an unreadable
/// path, an oversized file and a manifest without a commit-shaped `source`.
pub fn read_observed(path: &Path) -> Result<ObservedPassport, String> {
    let canonical = std::fs::canonicalize(path)
        .map_err(|error| format!("passport_path_unavailable: {}: {error}", path.display()))?;
    let metadata = std::fs::metadata(&canonical)
        .map_err(|error| format!("passport_path_unavailable: {}: {error}", canonical.display()))?;
    if !metadata.is_file() {
        return Err(format!("passport_not_file: {}", canonical.display()));
    }
    if metadata.len() > MAX_PASSPORT_BYTES {
        return Err(format!("passport_too_large: {} exceeds {MAX_PASSPORT_BYTES} bytes", canonical.display()));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&canonical)
        .map_err(|error| format!("passport_unreadable: {}: {error}", canonical.display()))?
        .take(MAX_PASSPORT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("passport_unreadable: {}: {error}", canonical.display()))?;
    if bytes.len() as u64 > MAX_PASSPORT_BYTES {
        return Err(format!("passport_too_large: {} exceeds {MAX_PASSPORT_BYTES} bytes", canonical.display()));
    }
    let declared: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|error| format!("passport_json: {}: {error}", canonical.display()))?;
    let source = declared.get("source").and_then(|value| value.as_str()).unwrap_or("").trim().to_ascii_lowercase();
    if !is_source_hex(&source) {
        return Err(format!("passport_source_invalid: {} declares no commit-shaped source", canonical.display()));
    }
    Ok(ObservedPassport {
        path: canonical.display().to_string(),
        sha256: sha256_hex(&bytes),
        source,
    })
}

/// Compare a trusted issued address with the bytes read at that address. The
/// returned observation carries the digest of exactly those bytes, so a later
/// content check can re-confirm the same address instead of opening a new
/// substitution window.
pub fn check_issued(issued: &PassportAddress) -> Result<ObservedPassport, String> {
    if !is_sha256_hex(&issued.sha256) || !is_source_hex(&issued.source) || issued.path.trim().is_empty() {
        return Err("issued_passport_malformed".into());
    }
    let observed = read_observed(Path::new(&issued.path))?;
    if normalize_sha256(&observed.sha256) != normalize_sha256(&issued.sha256) {
        return Err(format!(
            "passport_bytes_mismatch: issued sha256 {} observed {} at {}",
            normalize_sha256(&issued.sha256), observed.sha256, observed.path
        ));
    }
    if observed.source != issued.source.trim().to_ascii_lowercase() {
        return Err(format!(
            "passport_source_mismatch: issued source {} observed {} at {}",
            issued.source.trim().to_ascii_lowercase(), observed.source, observed.path
        ));
    }
    Ok(observed)
}

/// Re-check that the addressed bytes are still the ones whose digest was
/// compared, after a content inspection of the same canonical path.
pub fn confirm_unchanged(observed: &ObservedPassport) -> Result<(), String> {
    let again = read_observed(Path::new(&observed.path))?;
    if again.sha256 != observed.sha256 {
        return Err(format!(
            "passport_changed_during_check: {} was {} now {}",
            observed.path, observed.sha256, again.sha256
        ));
    }
    Ok(())
}

/// Canonical address of a named path without reading its bytes. The recipient
/// compares this with the issued address first; only a matching address is
/// ever opened.
pub fn canonical_address(path: &str) -> Result<String, String> {
    if path.trim().is_empty() {
        return Err("passport_path_empty".into());
    }
    let canonical = std::fs::canonicalize(path)
        .map_err(|error| format!("passport_path_unavailable: {}: {error}", path))?;
    Ok(normalize_windows_path_string(&canonical))
}

/// Whether two address strings name the same canonical object. Equal digests of
/// different paths never count as the same address.
pub fn same_address(a: &str, b: &str) -> bool {
    if a.trim().is_empty() || b.trim().is_empty() {
        return false;
    }
    let left = canonical_address(a);
    let right = canonical_address(b);
    match (left, right) {
        (Ok(left), Ok(right)) => left.eq_ignore_ascii_case(&right),
        // A path that stopped resolving is not the issued object.
        _ => a.trim().eq_ignore_ascii_case(b.trim()),
    }
}

fn normalize_windows_path_string(path: &std::path::Path) -> String {
    let text = path.display().to_string();
    match text.strip_prefix(r"\\?\") {
        Some(rest) => rest.to_string(),
        None => text,
    }
}

/// Typed verification of the whole declared bundle at the issued address: the
/// manifest bytes, every artifact and every runtime resource. This is the same
/// validator the packager uses; there is no second, weaker one.
pub fn check_issued_bundle(issued: &PassportAddress) -> Result<ObservedPassport, String> {
    let observed = check_issued(issued)?;
    let report = crate::release_bundle::verify_manifest(Path::new(&observed.path)).map_err(|error| {
        format!("passport_bundle_rejected: {}: {}", error.code, error.detail)
    })?;
    if normalize_sha256(&report.manifest_sha256) != normalize_sha256(&observed.sha256) {
        return Err(format!(
            "passport_changed_during_check: {} was {} now {}",
            observed.path, observed.sha256, report.manifest_sha256
        ));
    }
    confirm_unchanged(&observed)?;
    Ok(observed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn passport(dir: &Path, source: &str) -> std::path::PathBuf {
        let path = dir.join("release.json");
        let mut file = std::fs::File::create(&path).unwrap();
        write!(file, r#"{{"source":"{source}","artifacts":[]}}"#).unwrap();
        path
    }

    #[test]
    fn address_covers_the_bytes_that_were_read() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = passport(dir.path(), "0123456789abcdef0123456789abcdef01234567");
        let observed = read_observed(&path).unwrap();
        assert!(is_sha256_hex(&observed.sha256));
        assert_eq!(observed.source, "0123456789abcdef0123456789abcdef01234567");
        let issued = PassportAddress {
            path: observed.path.clone(), sha256: observed.sha256.clone(), source: observed.source.clone(),
        };
        assert_eq!(check_issued(&issued).unwrap(), observed);
        confirm_unchanged(&observed).unwrap();
    }

    #[test]
    fn another_valid_passport_is_refused_by_address() {
        let dir = tempfile::TempDir::new().unwrap();
        let first = passport(dir.path(), "0123456789abcdef0123456789abcdef01234567");
        let observed = read_observed(&first).unwrap();
        let issued = PassportAddress {
            path: observed.path.clone(), sha256: observed.sha256.clone(), source: observed.source.clone(),
        };
        assert!(check_issued(&issued).is_ok(), "the issued address matches the bytes it was issued from");
        // Substitute different, formally valid bytes at the same issued path.
        let other_source = "89abcdef0123456789abcdef0123456789abcdef";
        std::fs::write(&first, format!(r#"{{"source":"{other_source}","artifacts":[]}}"#)).unwrap();
        let error = check_issued(&issued).unwrap_err();
        assert!(error.starts_with("passport_bytes_mismatch"), "{error}");
        // The substitute is formally valid on its own address: it is the issued
        // address, not the object's own validity, that authorizes.
        let other_dir = dir.path().join("other");
        std::fs::create_dir_all(&other_dir).unwrap();
        let other = other_dir.join("release.json");
        std::fs::write(&other, format!(r#"{{"source":"{other_source}","artifacts":[]}}"#)).unwrap();
        let substituted = PassportAddress {
            path: other.display().to_string(),
            sha256: read_observed(&other).unwrap().sha256,
            source: other_source.into(),
        };
        assert!(check_issued(&substituted).is_ok());
        assert_ne!(substituted.sha256, issued.sha256);
    }

    #[test]
    fn oversized_or_sourceless_objects_are_not_addresses() {
        let dir = tempfile::TempDir::new().unwrap();
        let big = dir.path().join("big.json");
        std::fs::write(&big, vec![b'x'; (MAX_PASSPORT_BYTES + 1) as usize]).unwrap();
        assert!(read_observed(&big).unwrap_err().starts_with("passport_too_large"));
        let no_source = dir.path().join("nosource.json");
        std::fs::write(&no_source, r#"{"source":"main","artifacts":[]}"#).unwrap();
        assert!(read_observed(&no_source).unwrap_err().starts_with("passport_source_invalid"));
    }
}
