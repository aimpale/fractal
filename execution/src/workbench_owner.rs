//! Stable memory-ownership identity of one Workbench.
//!
//! The identity is a UUID generated once for a confirmed-empty new Workbench and
//! stored as `<home>/owner.json`. A **new** identity is never derived from the
//! path, an IPC home_key, a database row or a content hash. A confirmed legacy
//! Workbench instead preserves its exact historical `local:<ipc::home_key>` as
//! carried compatibility metadata. Path-specific IPC identity, leases and
//! grants stay path-based and are not touched here.
//!
//! Restore is the only path that brings an existing identity into another
//! physical directory: packaging copies the verified bytes (origin
//! `restored`). This module never imports an owner from a detached database and
//! never guesses one for a non-empty legacy home.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const OWNER_FILE: &str = "owner.json";
pub const SCHEMA: &str = "fractal.workbench.owner.v1";
pub const CODE_PROVENANCE_MISSING: &str = "owner_provenance_missing";
pub const CODE_PROVENANCE_MISMATCH: &str = "owner_provenance_mismatch";
pub const CODE_LEGACY_IMPORT_REQUIRED: &str = "owner_legacy_import_required";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OwnerOrigin {
    New,
    Restored { source_owner_id: String, backup_id: String },
    /// Verified import of a trusted legacy home: the historical identity
    /// `local:<hex>` is carried from the confirmed SOURCE HOME by the ordinary
    /// packaged restore (no extra user flag); `--legacy-owner` is only an
    /// override for an archive with independently verified provenance.
    RestoredLegacy { source_owner_id: String, backup_id: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerRecord {
    pub schema: String,
    pub owner_id: String,
    pub created_at_ms: i64,
    pub origin: OwnerOrigin,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OwnerError {
    /// Existing non-empty Workbench without owner metadata.
    ProvenanceMissing,
    /// Restored metadata does not match the verified source.
    ProvenanceMismatch(String),
    /// A legacy home needs the explicit restore/import route.
    LegacyImportRequired,
    /// The file exists but is not a valid owner record.
    Invalid(String),
    Io(String),
}

impl OwnerError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::ProvenanceMissing => CODE_PROVENANCE_MISSING,
            Self::ProvenanceMismatch(_) => CODE_PROVENANCE_MISMATCH,
            Self::LegacyImportRequired => CODE_LEGACY_IMPORT_REQUIRED,
            Self::Invalid(_) => "owner_metadata_invalid",
            Self::Io(_) => "owner_io_error",
        }
    }
}

impl std::fmt::Display for OwnerError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ProvenanceMissing => write!(formatter, "workbench owner metadata is missing; restore must supply verified provenance"),
            Self::ProvenanceMismatch(detail) => write!(formatter, "workbench owner metadata does not match the verified source: {detail}"),
            Self::LegacyImportRequired => write!(formatter, "legacy home has no owner metadata; use the explicit restore route"),
            Self::Invalid(detail) => write!(formatter, "workbench owner metadata is invalid: {detail}"),
            Self::Io(detail) => write!(formatter, "workbench owner metadata i/o: {detail}"),
        }
    }
}

pub fn owner_path(home: &Path) -> PathBuf {
    home.join(OWNER_FILE)
}

pub fn read_record(home: &Path) -> Result<Option<OwnerRecord>, OwnerError> {
    let path = owner_path(home);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(OwnerError::Io(error.to_string())),
    };
    let record: OwnerRecord = serde_json::from_slice(&bytes)
        .map_err(|error| OwnerError::Invalid(error.to_string()))?;
    validate(&record)?;
    Ok(Some(record))
}

fn validate(record: &OwnerRecord) -> Result<(), OwnerError> {
    if record.schema != SCHEMA {
        return Err(OwnerError::Invalid(format!("schema must be {SCHEMA}")));
    }
    match &record.origin {
        OwnerOrigin::New => {
            if !is_uuid_v4(&record.owner_id) {
                return Err(OwnerError::Invalid("new owner_id must be a lowercase UUID v4".into()));
            }
        }
        OwnerOrigin::Restored { source_owner_id, backup_id } => {
            if !is_uuid_v4(&record.owner_id) || !is_uuid_v4(source_owner_id) || backup_id.trim().is_empty() {
                return Err(OwnerError::Invalid("restored origin needs UUID-v4 owner/source ids and backup_id".into()));
            }
        }
        OwnerOrigin::RestoredLegacy { source_owner_id, backup_id } => {
            if backup_id.trim().is_empty() {
                return Err(OwnerError::Invalid("restored_legacy origin needs backup_id".into()));
            }
            if !is_legacy_owner(source_owner_id) {
                return Err(OwnerError::Invalid("restored_legacy source_owner_id must be local:<24 lowercase hex>".into()));
            }
            if record.owner_id != *source_owner_id {
                return Err(OwnerError::Invalid("restored_legacy owner_id must equal source_owner_id".into()));
            }
        }
    }
    Ok(())
}

/// `local:` + exactly 12 bytes of lowercase hex (the historical home-key shape).
fn is_legacy_owner(value: &str) -> bool {
    let Some(hex) = value.strip_prefix("local:") else { return false; };
    hex.len() == 24 && hex.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn is_uuid_v4(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes[14] == b'4'
        && bytes[8] == b'-' && bytes[13] == b'-' && bytes[18] == b'-' && bytes[23] == b'-'
        && bytes.iter().enumerate().all(|(index, byte)| {
            matches!(index, 8 | 13 | 18 | 23) || byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()
        })
}

/// A home is confirmed fresh when it has no authoritative Workbench state
/// (`state/state.json`, control DB, memory dir). Lease/scratch/owner-less files
/// that `claim_home` creates before the first memory use do not block the fresh
/// identity, and an arbitrary DB without state is never adopted.
fn is_confirmed_fresh(home: &Path) -> bool {
    if !home.exists() {
        return true;
    }
    !home.join("state").join("state.json").exists()
        && !home.join("control.db").exists()
        && !home.join("mem").exists()
}

/// The stable owner id of this Workbench.
///
/// * existing valid `owner.json` -> that id (also after a verified restore copy),
/// * confirmed-empty new home -> generate and persist one (once),
/// * non-empty home without metadata -> exact provenance error, never a guess.
pub fn owner_id(home: &Path) -> Result<String, OwnerError> {
    if let Some(record) = read_record(home)? {
        return Ok(record.owner_id);
    }
    if !is_confirmed_fresh(home) {
        return Err(OwnerError::ProvenanceMissing);
    }
    let record = OwnerRecord {
        schema: SCHEMA.into(),
        owner_id: uuid::Uuid::new_v4().to_string(),
        created_at_ms: now_ms(),
        origin: OwnerOrigin::New,
    };
    write_new(home, &record)?;
    Ok(record.owner_id)
}

/// Create the metadata for a confirmed-empty new Workbench under the caller's
/// existing home lease. Fails if any metadata already exists.
pub fn write_new(home: &Path, record: &OwnerRecord) -> Result<(), OwnerError> {
    validate(record)?;
    if !matches!(record.origin, OwnerOrigin::New) {
        return Err(OwnerError::Invalid("write_new only writes a new-workbench origin".into()));
    }
    std::fs::create_dir_all(home).map_err(|error| OwnerError::Io(error.to_string()))?;
    let path = owner_path(home);
    let bytes = serde_json::to_vec_pretty(record).map_err(|error| OwnerError::Invalid(error.to_string()))?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    let mut file = options.open(&path).map_err(|error| OwnerError::Io(error.to_string()))?;
    use std::io::Write;
    file.write_all(&bytes).map_err(|error| OwnerError::Io(error.to_string()))?;
    file.sync_all().map_err(|error| OwnerError::Io(error.to_string()))?;
    Ok(())
}

/// Verify restored bytes against the source the restore manifest names. This is
/// the check packaging calls; it does not import anything by itself.
pub fn verify_restored(record: &OwnerRecord, verified_source_owner_id: &str, manifest_backup_id: &str) -> Result<(), OwnerError> {
    validate(record)?;
    if record.owner_id != verified_source_owner_id {
        return Err(OwnerError::ProvenanceMismatch(format!(
            "owner_id {} != verified source owner {verified_source_owner_id}",
            record.owner_id
        )));
    }
    match &record.origin {
        OwnerOrigin::Restored { source_owner_id, backup_id }
            if source_owner_id == verified_source_owner_id && backup_id == manifest_backup_id => Ok(()),
        OwnerOrigin::RestoredLegacy { source_owner_id, backup_id }
            if source_owner_id == verified_source_owner_id && backup_id == manifest_backup_id
                && is_legacy_owner(source_owner_id) => Ok(()),
        OwnerOrigin::Restored { source_owner_id, .. } | OwnerOrigin::RestoredLegacy { source_owner_id, .. }
            if source_owner_id != verified_source_owner_id => {
            Err(OwnerError::ProvenanceMismatch(format!("source_owner_id {source_owner_id} != verified {verified_source_owner_id}")))
        }
        _ => Err(OwnerError::ProvenanceMismatch("owner.json is not a verified restored record".into())),
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_empty_home_generates_one_stable_owner() {
        let temp = tempfile::tempdir().unwrap();
        let first = owner_id(temp.path()).unwrap();
        let second = owner_id(temp.path()).unwrap();
        assert_eq!(first, second);
        let record = read_record(temp.path()).unwrap().unwrap();
        assert_eq!(record.owner_id, first);
        assert_eq!(record.origin, OwnerOrigin::New);
        assert!(is_uuid_v4(&first));
    }

    #[test]
    fn an_existing_record_is_stable_and_restored_bytes_are_honored() {
        let temp = tempfile::tempdir().unwrap();
        let restored = OwnerRecord {
            schema: SCHEMA.into(),
            owner_id: "22222222-2222-4222-8222-222222222222".into(),
            created_at_ms: 7,
            origin: OwnerOrigin::Restored {
                source_owner_id: "22222222-2222-4222-8222-222222222222".into(),
                backup_id: "backup-7".into(),
            },
        };
        write_new(temp.path(), &restored).unwrap_err();
        std::fs::write(owner_path(temp.path()), serde_json::to_vec(&restored).unwrap()).unwrap();
        assert_eq!(owner_id(temp.path()).unwrap(), restored.owner_id);
        verify_restored(&restored, "22222222-2222-4222-8222-222222222222", "backup-7").unwrap();
        assert_eq!(verify_restored(&restored, "33333333-3333-4333-8333-333333333333", "backup-7").unwrap_err().code(), CODE_PROVENANCE_MISMATCH);
    }

    #[test]
    fn a_non_empty_home_without_metadata_is_never_given_an_invented_owner() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(temp.path().join("state")).unwrap();
        std::fs::write(temp.path().join("state").join("state.json"), b"{}").unwrap();
        let error = owner_id(temp.path()).unwrap_err();
        assert_eq!(error.code(), CODE_PROVENANCE_MISSING);
        assert!(!owner_path(temp.path()).exists(), "an owner was invented for a non-empty home");
    }

    #[test]
    fn a_verified_legacy_import_is_accepted_only_with_its_provenance() {
        let temp = tempfile::tempdir().unwrap();
        let legacy = OwnerRecord {
            schema: SCHEMA.into(),
            owner_id: "local:00112233445566778899aabb".into(),
            created_at_ms: 9,
            origin: OwnerOrigin::RestoredLegacy {
                source_owner_id: "local:00112233445566778899aabb".into(),
                backup_id: "legacy-backup-1".into(),
            },
        };
        std::fs::write(owner_path(temp.path()), serde_json::to_vec(&legacy).unwrap()).unwrap();
        assert_eq!(owner_id(temp.path()).unwrap(), legacy.owner_id);
        verify_restored(&legacy, "local:00112233445566778899aabb", "legacy-backup-1").unwrap();
        assert_eq!(verify_restored(&legacy, "local:00112233445566778899aabb", "other-backup").unwrap_err().code(), CODE_PROVENANCE_MISMATCH);
        assert_eq!(verify_restored(&legacy, "local:ffeeddccbbaa998877665544", "legacy-backup-1").unwrap_err().code(), CODE_PROVENANCE_MISMATCH);
    }

    #[test]
    fn a_fresh_home_after_the_writer_lease_still_gets_its_identity() {
        let temp = tempfile::tempdir().unwrap();
        // `claim_home` creates its lease before the first memory use.
        std::fs::write(temp.path().join("home.lock"), b"").unwrap();
        let owner = owner_id(temp.path()).unwrap();
        assert!(is_uuid_v4(&owner));
        assert_eq!(owner_id(temp.path()).unwrap(), owner);
    }

    #[test]
    fn an_existing_workbench_state_without_metadata_keeps_legacy_compatibility() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(temp.path().join("state")).unwrap();
        std::fs::write(temp.path().join("state").join("state.json"), b"{}").unwrap();
        assert_eq!(owner_id(temp.path()).unwrap_err().code(), CODE_PROVENANCE_MISSING);
        assert!(!owner_path(temp.path()).exists());
    }

    #[test]
    fn a_restored_record_with_a_wrong_owner_id_is_rejected() {
        let record = OwnerRecord {
            schema: SCHEMA.into(),
            owner_id: "44444444-4444-4444-8444-444444444444".into(),
            created_at_ms: 1,
            origin: OwnerOrigin::Restored {
                source_owner_id: "22222222-2222-4222-8222-222222222222".into(),
                backup_id: "backup-7".into(),
            },
        };
        assert_eq!(
            verify_restored(&record, "22222222-2222-4222-8222-222222222222", "backup-7").unwrap_err().code(),
            CODE_PROVENANCE_MISMATCH
        );
    }

    #[test]
    fn a_local_identity_is_refused_for_ordinary_or_malformed_records() {
        let _temp = tempfile::tempdir().unwrap();
        let as_new = OwnerRecord {
            schema: SCHEMA.into(),
            owner_id: "local:00112233445566778899aabb".into(),
            created_at_ms: 9,
            origin: OwnerOrigin::New,
        };
        assert_eq!(validate(&as_new).unwrap_err().code(), "owner_metadata_invalid");
        let short_legacy = OwnerRecord {
            schema: SCHEMA.into(),
            owner_id: "local:abcd".into(),
            created_at_ms: 9,
            origin: OwnerOrigin::RestoredLegacy {
                source_owner_id: "local:abcd".into(),
                backup_id: "b".into(),
            },
        };
        assert_eq!(validate(&short_legacy).unwrap_err().code(), "owner_metadata_invalid");
    }
}
