//! State facts used by the release utility. The actual writer/reader
//! classification stays in `fractal_execution::store`.

use crate::error::{ReleaseError, Result};
use fractal_execution::store::{classify, inspect_offline, lock_path, state_path, StateClass};
use fractal_execution::STATE_VERSION;
use serde::Serialize;
use std::fs;
use std::path::Path;

#[derive(Clone, Debug, Serialize)]
pub struct StateFacts {
    pub state_path: String,
    pub state_bytes: u64,
    pub state_sha256: String,
    pub version: u32,
    pub host_epoch_last: u64,
    pub clean_shutdown: bool,
    pub projects: usize,
    pub works: usize,
    pub receipts: usize,
}

pub fn state_class_label(class: &StateClass) -> String {
    match class {
        StateClass::Fresh => "fresh".into(),
        StateClass::Current => "current".into(),
        StateClass::Legacy(v) => format!("legacy:{v}"),
        StateClass::Future(v) => format!("future:{v}"),
        StateClass::Corrupt(reason) => format!("corrupt:{reason}"),
    }
}

/// Offline facts. The caller must ensure the writer is not live; `inspect_offline`
/// refuses a held owner lock rather than substituting a disk snapshot.
pub fn read_state_facts(home: &Path) -> Result<StateFacts> {
    let value = inspect_offline(home).map_err(|e| {
        ReleaseError::new("state_unreadable", format!("{}: {e}", home.display()))
    })?;
    let path = state_path(home);
    let metadata = fs::metadata(&path)
        .map_err(|e| ReleaseError::new("state_missing", format!("{}: {e}", path.display())))?;
    let version = value.get("version").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
    if version != STATE_VERSION {
        return Err(ReleaseError::new(
            "state_not_current",
            format!("state version {version}, expected {STATE_VERSION}"),
        ));
    }
    Ok(StateFacts {
        state_path: path.display().to_string(),
        state_bytes: metadata.len(),
        state_sha256: crate::hash::sha256_file(&path)?,
        version,
        host_epoch_last: value.get("host_epoch_last").and_then(|v| v.as_u64()).unwrap_or(0),
        clean_shutdown: value.get("clean_shutdown").and_then(|v| v.as_bool()).unwrap_or(false),
        projects: value.get("projects").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0),
        works: value.get("works").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0),
        receipts: value.get("receipts").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0),
    })
}

pub fn class_of(home: &Path) -> String {
    state_class_label(&classify(home))
}

/// True when a store is present but is not the current writable schema. The
/// existence of a future/corrupt file is enough to refuse a reader handoff.
pub fn reader_refusal(home: &Path, declared_version: u32) -> Option<String> {
    match classify(home) {
        StateClass::Current => {
            if declared_version < STATE_VERSION {
                Some("old_reader_refuses_current_state".into())
            } else if declared_version > STATE_VERSION {
                Some("declared_reader_is_newer_than_source".into())
            } else {
                None
            }
        }
        StateClass::Legacy(v) => {
            if declared_version == v as u32 {
                None
            } else {
                Some(format!("legacy_state_{v}_read_only"))
            }
        }
        StateClass::Future(v) => Some(format!("future_state_{v}_refused")),
        StateClass::Corrupt(reason) => Some(format!("corrupt_state_refused:{reason}")),
        StateClass::Fresh => Some("state_missing".into()),
    }
}

pub fn lock_exists(home: &Path) -> bool {
    lock_path(home).exists()
}
