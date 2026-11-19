//! Reader compatibility probes.
//!
//! Two separate facts are checked:
//! - the current source reader refuses a future/corrupt store before any write;
//! - a named older reader binary refuses a current store and leaves every byte
//!   unchanged. The old binary is run on a private copy, never on a live home.

use crate::error::{ReleaseError, Result};
use crate::hash::{copy_tree, excerpt, fingerprint_tree, FileFingerprint};
use crate::manifest::now_ms;
use crate::state::{class_of, lock_exists, reader_refusal};
use fractal_execution::store::StateClass;
use fractal_execution::STATE_VERSION;
use rusqlite::OpenFlags;
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Debug, Serialize)]
pub struct OldReaderReport {
    pub ok: bool,
    pub exe: String,
    pub source_home: String,
    pub copy_home: String,
    pub exit_code: Option<i32>,
    pub refused: bool,
    pub bytes_unchanged: bool,
    pub changed_files: Vec<String>,
    pub before_files: usize,
    pub after_files: usize,
    pub stdout_excerpt: String,
    pub stderr_excerpt: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct ReaderCheckReport {
    pub ok: bool,
    pub home: String,
    pub declared_state_version: u32,
    pub declared_mem_version: Option<i64>,
    pub actual_state_version: Option<u32>,
    pub state_class: String,
    pub compatible: bool,
    pub refusal: Option<String>,
    pub bytes_unchanged: bool,
    pub lock_before: bool,
    pub lock_created: bool,
    pub mem_schema_version: Option<i64>,
    pub mem_compatible: Option<bool>,
    pub old_reader: Option<OldReaderReport>,
    pub checked_at_ms: u64,
}

fn changed(before: &[FileFingerprint], after: &[FileFingerprint]) -> Vec<String> {
    let before_map: BTreeMap<&str, &FileFingerprint> =
        before.iter().map(|f| (f.rel.as_str(), f)).collect();
    let after_map: BTreeMap<&str, &FileFingerprint> =
        after.iter().map(|f| (f.rel.as_str(), f)).collect();
    let mut out = Vec::new();
    for (rel, entry) in &before_map {
        match after_map.get(rel) {
            Some(other) if other == entry => {}
            _ => out.push((*rel).to_string()),
        }
    }
    for rel in after_map.keys() {
        if !before_map.contains_key(rel) {
            out.push((*rel).to_string());
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Run a named older reader against a private copy of `home`.
pub fn run_old_reader(exe: &Path, home: &Path, work_dir: &Path) -> Result<OldReaderReport> {
    if !exe.is_file() {
        return Err(ReleaseError::new("old_reader_missing", exe.display().to_string()));
    }
    fs::create_dir_all(work_dir)?;
    let copy = work_dir.join(format!("old-reader-home-{}", now_ms()));
    copy_tree(home, &copy)?;
    let before = fingerprint_tree(&copy)?;
    let output = Command::new(exe)
        .arg("status")
        .arg("--home")
        .arg(&copy)
        .output()
        .map_err(|e| ReleaseError::new("old_reader_spawn", format!("{}: {e}", exe.display())))?;
    let after = fingerprint_tree(&copy)?;
    let changed_files = changed(&before, &after);
    let refused = !output.status.success();
    Ok(OldReaderReport {
        ok: refused && changed_files.is_empty(),
        exe: exe.display().to_string(),
        source_home: home.display().to_string(),
        copy_home: copy.display().to_string(),
        exit_code: output.status.code(),
        refused,
        bytes_unchanged: changed_files.is_empty(),
        changed_files,
        before_files: before.len(),
        after_files: after.len(),
        stdout_excerpt: excerpt(&output.stdout, 4 * 1024),
        stderr_excerpt: excerpt(&output.stderr, 4 * 1024),
    })
}

fn mem_schema_version(home: &Path) -> Result<Option<i64>> {
    let db = home.join("mem").join("store.db");
    if !db.is_file() {
        return Ok(None);
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI;
    let conn = rusqlite::Connection::open_with_flags(&db, flags)
        .map_err(|e| ReleaseError::new("mem_reader_open", format!("{}: {e}", db.display())))?;
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|e| ReleaseError::new("mem_reader_version", e.to_string()))?;
    Ok(Some(version))
}

/// Check a declared reader against the actual current store, plus an optional
/// older reader executable. The home is fingerprinted before and after.
pub fn reader_check(
    home: &Path,
    declared_state_version: u32,
    declared_mem_version: Option<i64>,
    old_reader_exe: Option<&Path>,
    work_dir: Option<&Path>,
) -> Result<ReaderCheckReport> {
    if !home.is_dir() {
        return Err(ReleaseError::new("home_missing", home.display().to_string()));
    }
    let before = fingerprint_tree(home)?;
    let lock_before = lock_exists(home);
    let class = fractal_execution::store::classify(home);
    let state_class = class_of(home);
    let actual_state_version = match class {
        StateClass::Current => Some(STATE_VERSION),
        StateClass::Legacy(v) => Some(v as u32),
        StateClass::Future(v) => Some(v as u32),
        StateClass::Fresh => None,
        StateClass::Corrupt(_) => None,
    };
    let mut refusal = reader_refusal(home, declared_state_version);

    let mem_version = mem_schema_version(home)?;
    let mem_compatible = match (mem_version, declared_mem_version) {
        (Some(actual), Some(declared)) => Some(actual <= declared),
        (Some(_), None) => None,
        (None, _) => None,
    };
    if mem_compatible == Some(false) {
        refusal = Some(format!(
            "old_reader_refuses_mem_schema_{}",
            mem_version.unwrap_or_default()
        ));
    }

    let old_reader = match old_reader_exe {
        Some(exe) => {
            let work_dir = work_dir
                .map(Path::to_path_buf)
                .unwrap_or_else(|| std::env::temp_dir().join("fractal-release-old-reader"));
            let report = run_old_reader(exe, home, &work_dir)?;
            if !report.bytes_unchanged {
                refusal = Some("old_reader_mutated_store".into());
            } else if !report.refused {
                refusal = Some("old_reader_did_not_refuse_current_store".into());
            }
            Some(report)
        }
        None => None,
    };

    let after = fingerprint_tree(home)?;
    let bytes_unchanged = before == after;
    let lock_created = !lock_before && lock_exists(home);
    let old_ok = old_reader.as_ref().map(|r| r.ok).unwrap_or(true);
    let compatible = refusal.is_none() && bytes_unchanged && !lock_created && old_ok
        && mem_compatible != Some(false);
    Ok(ReaderCheckReport {
        ok: compatible,
        home: home.display().to_string(),
        declared_state_version,
        declared_mem_version,
        actual_state_version,
        state_class,
        compatible,
        refusal,
        bytes_unchanged,
        lock_before,
        lock_created,
        mem_schema_version: mem_version,
        mem_compatible,
        old_reader,
        checked_at_ms: now_ms(),
    })
}

/// Build a private copy for compatibility evidence without touching the source.
pub fn private_copy(source: &Path, work_dir: &Path, tag: &str) -> Result<PathBuf> {
    fs::create_dir_all(work_dir)?;
    let copy = work_dir.join(format!("{tag}-{}", now_ms()));
    copy_tree(source, &copy)?;
    Ok(copy)
}
