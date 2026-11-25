//! Synthetic-home restore with current revocations (withdrawals).
//!
//! The utility does not invent a restore format. It uses the existing
//! `fractal_mem::Memory::restore` caller, which replays the authoritative
//! current inactive status/revision rows over the older snapshot. The preflight
//! refuses to start when the named authority no longer carries the declared
//! current withdrawal, so a stale authority cannot silently resurrect it.

use crate::error::{ReleaseError, Result};
use crate::hash::sha256_file;
use crate::manifest::now_ms;
use fractal_mem::{load_memory, Memory};
use rusqlite::{OpenFlags, OptionalExtension};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize)]
pub struct ExpectedWithdrawal {
    pub id: String,
    pub authority_status: String,
    pub restored_status: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct RestoreCaseReport {
    pub ok: bool,
    pub authority: String,
    pub snapshot: String,
    pub target: String,
    pub schema_version: i64,
    pub integrity: String,
    pub tombstones_replayed: u64,
    pub forgotten_rows_removed: u64,
    pub knowledge_controls_replayed: u64,
    pub knowledge_dependents_stale: u64,
    pub expected: Vec<ExpectedWithdrawal>,
    pub authority_control_rows: usize,
    pub target_sha256: String,
    pub target_bytes: u64,
    pub target_published: bool,
    pub checked_at_ms: u64,
}

fn open_read_only(path: &Path) -> Result<rusqlite::Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI;
    rusqlite::Connection::open_with_flags(path, flags)
        .map_err(|e| ReleaseError::new("mem_open_readonly", format!("{}: {e}", path.display())))
}

fn read_user_version(path: &Path) -> Result<i64> {
    let conn = open_read_only(path)?;
    conn.query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|e| ReleaseError::new("mem_user_version", e.to_string()))
}

/// Read one memory control row without opening the memory writer/preflight.
/// This keeps the stale-authority refusal before any migration or mutation.
fn read_memory_row(path: &Path, id: &str) -> Result<Option<(String, i64, String)>> {
    let conn = open_read_only(path)?;
    conn.query_row(
        "SELECT id,revision,status FROM memories WHERE id=?1",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .optional()
    .map_err(|e| ReleaseError::new("authority_read", e.to_string()))
}

fn read_control_rows(path: &Path) -> Result<Vec<(String, String)>> {
    let conn = open_read_only(path)?;
    let mut stmt = conn
        .prepare("SELECT id,status FROM memories WHERE status!='active'")
        .map_err(|e| ReleaseError::new("authority_read", e.to_string()))?;
    let rows = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(|e| ReleaseError::new("authority_read", e.to_string()))?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|e| ReleaseError::new("authority_read", e.to_string()))?;
    Ok(rows)
}

fn same_path(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

fn ensure_distinct(authority: &Path, snapshot: &Path, target: &Path) -> Result<()> {
    if same_path(target, authority) || same_path(target, snapshot) {
        return Err(ReleaseError::new(
            "restore_target_not_distinct",
            "restore target must differ from the live authority and the snapshot",
        ));
    }
    if target.exists() {
        return Err(ReleaseError::new(
            "restore_target_exists",
            format!("{} already exists; restore never overwrites", target.display()),
        ));
    }
    Ok(())
}

/// Restore `snapshot` into a new `target`, using `authority` as the current
/// revocation register, and verify the declared withdrawals and all current
/// control rows. `expected` names the exact IDs the caller claims are withdrawn.
pub fn run_restore_case(
    authority: &Path,
    snapshot: &Path,
    target: &Path,
    expected: &[String],
) -> Result<RestoreCaseReport> {
    for path in [authority, snapshot] {
        if !path.is_file() {
            return Err(ReleaseError::new(
                "restore_input_missing",
                path.display().to_string(),
            ));
        }
    }
    let guard = authority.with_file_name("guard.db");
    if !guard.is_file() {
        return Err(ReleaseError::new(
            "authority_guard_missing",
            guard.display().to_string(),
        ));
    }
    ensure_distinct(authority, snapshot, target)?;

    // Never let `Memory::open` migrate a legacy/future authority in place.
    let authority_version = read_user_version(authority)?;
    if authority_version != 4 {
        return Err(ReleaseError::new(
            "authority_not_current_schema",
            format!("authority user_version={authority_version}, expected 4"),
        ));
    }
    let snapshot_version = read_user_version(snapshot)?;
    if snapshot_version != 3 && snapshot_version != 4 {
        return Err(ReleaseError::new(
            "incompatible_snapshot_schema",
            format!("snapshot user_version={snapshot_version}, expected a known 3 or 4"),
        ));
    }

    // Preflight is deliberately read-only: a stale or future authority must be
    // refused before `Memory::open` can migrate or touch its bytes.
    let mut expected_rows = Vec::with_capacity(expected.len());
    for id in expected {
        let Some((row_id, _revision, status)) = read_memory_row(authority, id)? else {
            return Err(ReleaseError::new(
                "expected_withdrawal_missing",
                format!("{id} is absent from the named authority"),
            ));
        };
        if status == "active" {
            return Err(ReleaseError::new(
                "stale_withdrawal_authority",
                format!(
                    "{id} is still '{status}' in the named authority; refusing to restore from a stale revocation register"
                ),
            ));
        }
        expected_rows.push(ExpectedWithdrawal {
            id: row_id,
            authority_status: status,
            restored_status: String::new(),
        });
    }
    let controls = read_control_rows(authority)?;
    if expected.is_empty() && !controls.is_empty() {
        return Err(ReleaseError::new(
            "unverified_withdrawals",
            format!(
                "authority carries {} inactive control row(s); name at least one --expect-retracted so a stale register cannot pass",
                controls.len()
            ),
        ));
    }

    let mut authority_mem = Memory::open(authority).map_err(|e| {
        ReleaseError::new(
            "authority_open_failed",
            format!("{}: {e}", authority.display()),
        )
    })?;
    let authority_status = authority_mem
        .status()
        .map_err(|e| ReleaseError::new("authority_status_failed", e.to_string()))?;
    if authority_status.schema_version != 4 {
        return Err(ReleaseError::new(
            "authority_not_current_schema",
            format!("authority schema={}, expected 4", authority_status.schema_version),
        ));
    }

    let report = authority_mem
        .restore(snapshot, target, false)
        .map_err(|e| ReleaseError::new("restore_call_failed", e.to_string()))?;
    if !report.ok {
        return Err(ReleaseError::new(
            "restore_not_ok",
            "memory restore reported ok=false",
        ));
    }
    let target_published = target.is_file();
    if !target_published {
        return Err(ReleaseError::new(
            "restore_target_missing",
            target.display().to_string(),
        ));
    }

    let restored = Memory::open(target)
        .map_err(|e| ReleaseError::new("restored_open_failed", e.to_string()))?;
    let verify = restored
        .verify()
        .map_err(|e| ReleaseError::new("restored_verify_failed", e.to_string()))?;
    if !verify.ok {
        return Err(ReleaseError::new(
            "restore_verify_failed",
            format!("{} / {}", verify.integrity, verify.fts_integrity),
        ));
    }
    if restored.status()?.schema_version != 4 {
        return Err(ReleaseError::new(
            "restored_schema",
            "restored store is not schema 4",
        ));
    }

    for row in &mut expected_rows {
        let record = load_memory(restored.connection(), &row.id).map_err(|e| {
            ReleaseError::new(
                "restored_withdrawal_missing",
                format!("{}: {e}", row.id),
            )
        })?;
        row.restored_status = record.status.clone();
        if record.status == "active" {
            return Err(ReleaseError::new(
                "withdrawal_not_replayed",
                format!("{} is active in the restored store", row.id),
            ));
        }
    }

    for (id, status) in &controls {
        if let Ok(record) = load_memory(restored.connection(), id) {
            if record.status == "active" && status != "active" {
                return Err(ReleaseError::new(
                    "control_not_replayed",
                    format!("{id} is '{}' in the authority but active after restore", status),
                ));
            }
        }
    }

    let metadata = fs::metadata(target)?;
    Ok(RestoreCaseReport {
        ok: true,
        authority: authority.display().to_string(),
        snapshot: snapshot.display().to_string(),
        target: target.display().to_string(),
        schema_version: report.schema_version,
        integrity: report.integrity,
        tombstones_replayed: report.tombstones_replayed,
        forgotten_rows_removed: report.forgotten_rows_removed,
        knowledge_controls_replayed: report.knowledge_controls_replayed,
        knowledge_dependents_stale: report.knowledge_dependents_stale,
        expected: expected_rows,
        authority_control_rows: controls.len(),
        target_sha256: sha256_file(target)?,
        target_bytes: metadata.len(),
        target_published,
        checked_at_ms: now_ms(),
    })
}

/// Build a stale authority copy *before* a withdrawal, for the explicit
/// counterexample. The caller owns the copy directory.
pub fn copy_authority_pair(authority: &Path, destination_dir: &Path) -> Result<(PathBuf, PathBuf)> {
    fs::create_dir_all(destination_dir)?;
    let db = destination_dir.join("store.db");
    let guard = destination_dir.join("guard.db");
    if db.exists() || guard.exists() {
        return Err(ReleaseError::new(
            "stale_copy_exists",
            destination_dir.display().to_string(),
        ));
    }
    fs::copy(authority, &db)?;
    fs::copy(authority.with_file_name("guard.db"), &guard)?;
    Ok((db, guard))
}
