//! Whole-home backup and all-or-nothing recovery.
//!
//! The home is the existing Fractal authority directory: `state/state.json`,
//! `control.db`, the command journal, and the memory store under `mem/`.
//! Backup is offline-only; restore stages a complete new directory, applies the
//! current memory revocation register through the existing
//! `fractal_mem::Memory::restore` caller, verifies every component, and only
//! then publishes the new home by one directory rename.
//!
//! Locks and `.tmp` scratch files are never copied. A live home is refused by
//! the existing owner-lock inspection before any copy starts.

use crate::error::{ReleaseError, Result};
use crate::hash::{copy_tree, fingerprint_tree, sha256_file, FileFingerprint};
use crate::manifest::now_ms;
use crate::restore::{run_restore_case, RestoreCaseReport};
use fractal_execution::bounded::{normal_text, scratch_paths, scratch_shape_ok, LEGACY_NOPROJECT_DIR, NOPROJECT_DIR};
use fractal_execution::journal::Journal;
use fractal_execution::store::{classify, inspect_offline, StateClass};
use fractal_execution::STATE_VERSION;
use fractal_mem::Memory;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const BACKUP_MANIFEST: &str = "backup-manifest.json";
const LOCK_NAMES: &[&str] = &["owner.lock", "window.instance.lock"];

/// One no-project conversation whose working files are carried by the backup.
/// `source` is `workbench` for `<home>/noproject/<id>` and `legacy` for the one
/// verified old home-adjacent directory. `files` are the exact bytes copied.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScratchEntry {
    pub session_id: String,
    pub stored: String,
    pub source: String,
    pub files: Vec<FileFingerprint>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackupManifest {
    pub schema: String,
    pub source_home: String,
    pub created_at_ms: u64,
    pub state_version: u32,
    pub control_present: bool,
    pub journal_present: bool,
    pub mem_present: bool,
    pub files: Vec<FileFingerprint>,
    #[serde(default)]
    pub scratch: Vec<ScratchEntry>,
    pub excluded: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct HomeBackupReport {
    pub ok: bool,
    pub source_home: String,
    pub backup_home: String,
    pub state_version: u32,
    pub control_present: bool,
    pub journal_present: bool,
    pub mem_present: bool,
    pub files: Vec<FileFingerprint>,
    pub scratch: Vec<ScratchEntry>,
    pub manifest_sha256: String,
    pub created_at_ms: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct HomeRestoreReport {
    pub ok: bool,
    pub backup_home: String,
    pub authority_home: String,
    pub target_home: String,
    pub state_version: u32,
    pub state_sha256: String,
    pub control_present: bool,
    pub journal_present: bool,
    pub mem_present: bool,
    pub mem_restore: Option<RestoreCaseReport>,
    pub scratch: Vec<ScratchEntry>,
    pub files: Vec<FileFingerprint>,
    pub published: bool,
    pub checked_at_ms: u64,
}

fn absolute(path: &Path) -> Result<PathBuf> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

fn skip_rel(rel: &str, skip_manifest: bool) -> bool {
    if skip_manifest && rel == BACKUP_MANIFEST {
        return true;
    }
    if LOCK_NAMES.contains(&rel) {
        return true;
    }
    // Internal .tmp scratch is dropped, but never a user working file under a
    // conversation directory or an attachment.
    if rel.ends_with(".tmp")
        && !rel.starts_with(&format!("{NOPROJECT_DIR}/"))
        && !rel.starts_with("attachments/")
    {
        return true;
    }
    false
}

fn copy_filtered(src: &Path, dst: &Path, skip_manifest: bool) -> Result<()> {
    if dst.exists() && fs::read_dir(dst)?.next().is_some() {
        return Err(ReleaseError::new(
            "copy_target_not_empty",
            dst.display().to_string(),
        ));
    }
    fs::create_dir_all(dst)?;
    copy_dir(src, dst, "", skip_manifest)
}

fn copy_dir(src: &Path, dst: &Path, rel: &str, skip_manifest: bool) -> Result<()> {
    let mut entries = fs::read_dir(src)?
        .map(|entry| entry.map_err(|e| ReleaseError::new("home_read", e.to_string())))
        .collect::<Result<Vec<_>>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let from = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        let child_rel = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
        if skip_rel(&child_rel, skip_manifest) {
            continue;
        }
        let to = dst.join(entry.file_name());
        let metadata = fs::symlink_metadata(&from)?;
        if metadata.file_type().is_symlink() {
            return Err(ReleaseError::new(
                "symlink_refused",
                format!("{} is a symlink", from.display()),
            ));
        }
        if metadata.is_dir() {
            fs::create_dir_all(&to)?;
            copy_dir(&from, &to, &child_rel, skip_manifest)?;
        } else if metadata.is_file() {
            fs::copy(&from, &to)?;
        } else {
            return Err(ReleaseError::new(
                "non_regular_file_refused",
                from.display().to_string(),
            ));
        }
    }
    Ok(())
}

fn backup_files(backup: &Path) -> Result<Vec<FileFingerprint>> {
    Ok(fingerprint_tree(backup)?
        .into_iter()
        .filter(|file| file.rel != BACKUP_MANIFEST)
        .collect())
}

fn verify_backup(backup: &Path, manifest: &BackupManifest) -> Result<()> {
    if !manifest.schema.starts_with("fractal-home-backup/") {
        return Err(ReleaseError::new(
            "backup_manifest_schema",
            manifest.schema.clone(),
        ));
    }
    let actual = backup_files(backup)?;
    let expected: BTreeMap<&str, &FileFingerprint> = manifest
        .files
        .iter()
        .map(|file| (file.rel.as_str(), file))
        .collect();
    let actual_map: BTreeMap<&str, &FileFingerprint> = actual
        .iter()
        .map(|file| (file.rel.as_str(), file))
        .collect();
    let mut missing: Vec<&str> = expected
        .keys()
        .filter(|rel| !actual_map.contains_key(*rel))
        .copied()
        .collect();
    missing.sort_unstable();
    if !missing.is_empty() {
        return Err(ReleaseError::new(
            "backup_file_missing",
            format!(
                "{} file(s) listed in the backup manifest are absent from the archive: {}",
                missing.len(),
                missing.join(", ")
            ),
        ));
    }
    let mut unlisted: Vec<&str> = actual_map
        .keys()
        .filter(|rel| !expected.contains_key(*rel))
        .copied()
        .collect();
    unlisted.sort_unstable();
    if !unlisted.is_empty() {
        return Err(ReleaseError::new(
            "backup_file_unlisted",
            format!(
                "{} file(s) in the archive are not listed in the backup manifest: {}",
                unlisted.len(),
                unlisted.join(", ")
            ),
        ));
    }
    for (rel, file) in &actual_map {
        let want = expected.get(rel).expect("length and key sets already match");
        if want != file {
            return Err(ReleaseError::new(
                "backup_hash_mismatch",
                format!(
                    "{rel}: listed {} bytes/{}, actual {} bytes/{}",
                    want.bytes, want.sha256, file.bytes, file.sha256
                ),
            ));
        }
    }
    Ok(())
}

fn load_backup_manifest(backup: &Path) -> Result<BackupManifest> {
    let path = backup.join(BACKUP_MANIFEST);
    let bytes = fs::read(&path)
        .map_err(|e| ReleaseError::new("backup_manifest_missing", format!("{}: {e}", path.display())))?;
    serde_json::from_slice(&bytes)
        .map_err(|e| ReleaseError::new("backup_manifest_json", e.to_string()))
}

fn state_value(home: &Path) -> Result<Value> {
    let path = home.join("state").join("state.json");
    let bytes = fs::read(&path)
        .map_err(|e| ReleaseError::new("state_missing", format!("{}: {e}", path.display())))?;
    serde_json::from_slice(&bytes)
        .map_err(|e| ReleaseError::new("state_json", format!("{}: {e}", path.display())))
}

fn write_state_value(home: &Path, value: &Value) -> Result<()> {
    let path = home.join("state").join("state.json");
    let bytes = serde_json::to_vec_pretty(value)?;
    let tmp = path.with_file_name("state.json.restore.tmp");
    fs::write(&tmp, &bytes)?;
    fs::rename(&tmp, &path)?;
    Ok(())
}

fn unbound_scratch_paths(state: &Value) -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    let Some(sessions) = state.get("unbound_sessions").and_then(|value| value.as_array()) else {
        return Ok(out);
    };
    for session in sessions {
        let id = session.get("id").and_then(|value| value.as_str()).unwrap_or("");
        let stored = session
            .get("scratch_path")
            .and_then(|value| value.as_str())
            .unwrap_or("");
        if stored.is_empty() {
            continue;
        }
        if id.is_empty() {
            return Err(ReleaseError::new(
                "state_session_id",
                "an unbound session with a scratch path has no stable id",
            ));
        }
        out.push((id.to_string(), stored.to_string()));
    }
    Ok(out)
}

fn foreign_binding(session_id: &str, stored: &str, source_home: &Path) -> ReleaseError {
    ReleaseError::new(
        "foreign_scratch_binding",
        format!(
            "session {session_id} stores {stored}, which is neither <home>/{NOPROJECT_DIR}/{session_id} nor this home's verified {LEGACY_NOPROJECT_DIR} directory for {}",
            source_home.display()
        ),
    )
}

fn scratch_entry(session_id: &str, stored: &str, source: &str, dir: &Path) -> Result<ScratchEntry> {
    Ok(ScratchEntry {
        session_id: session_id.to_string(),
        stored: stored.to_string(),
        source: source.to_string(),
        files: fingerprint_tree(dir)?,
    })
}

struct ScratchPlan {
    session_id: String,
    stored: String,
    from: PathBuf,
    kind: &'static str,
}

/// Validate every stored no-project binding before the backup directory is
/// touched. A foreign path or a missing working directory refuses the whole
/// backup instead of producing an incomplete archive.
fn plan_scratch(source: &Path, state: &Value) -> Result<Vec<ScratchPlan>> {
    let mut out = Vec::new();
    for (id, stored) in unbound_scratch_paths(state)? {
        if !scratch_shape_ok(&id, &stored) {
            return Err(foreign_binding(&id, &stored, source));
        }
        let (inside, legacy) = scratch_paths(source, &id)
            .map_err(|e| ReleaseError::new("scratch_path", e))?;
        let stored_norm = normal_text(Path::new(&stored));
        let (from, kind) = if stored_norm == normal_text(&inside) {
            (inside, "workbench")
        } else if stored_norm == normal_text(&legacy) {
            // A runtime load may already have adopted the verified legacy
            // directory; then the bytes are in the Workbench layout already.
            if legacy.is_dir() {
                (legacy, "legacy")
            } else {
                (inside, "workbench")
            }
        } else {
            return Err(foreign_binding(&id, &stored, source));
        };
        if !from.is_dir() {
            return Err(ReleaseError::new(
                "scratch_missing",
                format!(
                    "session {id} stores {stored}, but the working directory is absent: {}",
                    from.display()
                ),
            ));
        }
        out.push(ScratchPlan { session_id: id, stored, from, kind });
    }
    Ok(out)
}

/// Carry the planned directories into the backup tree. The current in-home
/// form was already copied with the home; only the verified legacy form needs
/// an explicit copy to the same in-Workbench location.
fn materialize_scratch(backup: &Path, plans: &[ScratchPlan]) -> Result<Vec<ScratchEntry>> {
    let mut out = Vec::new();
    for plan in plans {
        let dest = backup.join(NOPROJECT_DIR).join(&plan.session_id);
        if plan.kind == "legacy" {
            if dest.exists() {
                return Err(ReleaseError::new(
                    "scratch_conflict",
                    format!(
                        "session {} has both {} and a copied {NOPROJECT_DIR} directory",
                        plan.session_id,
                        plan.from.display()
                    ),
                ));
            }
            fs::create_dir_all(dest.parent().expect("noproject parent"))?;
            copy_tree(&plan.from, &dest)?;
        }
        out.push(scratch_entry(&plan.session_id, &plan.stored, plan.kind, &dest)?);
    }
    Ok(out)
}

/// Rewrite stored no-project paths after the home has moved, and require every
/// referenced directory to exist in the staged copy before publication.
fn bind_restored_scratch(
    staging: &Path,
    source_home: &Path,
) -> Result<Vec<ScratchEntry>> {
    let mut state = state_value(staging)?;
    let bindings = unbound_scratch_paths(&state)?;
    if bindings.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let Some(sessions) = state.get_mut("unbound_sessions").and_then(|value| value.as_array_mut())
    else {
        return Err(ReleaseError::new(
            "state_sessions",
            "state has no unbound_sessions array",
        ));
    };
    for session in sessions.iter_mut() {
        let stored = session
            .get("scratch_path")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .to_string();
        if stored.is_empty() {
            continue;
        }
        let id = session
            .get("id")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .to_string();
        if id.is_empty() || !scratch_shape_ok(&id, &stored) {
            return Err(foreign_binding(&id, &stored, source_home));
        }
        let (old_inside, old_legacy) = scratch_paths(source_home, &id)
            .map_err(|e| ReleaseError::new("scratch_path", e))?;
        let stored_norm = normal_text(Path::new(&stored));
        if stored_norm != normal_text(&old_inside) && stored_norm != normal_text(&old_legacy) {
            return Err(foreign_binding(&id, &stored, source_home));
        }
        let rel = format!("{NOPROJECT_DIR}/{id}");
        let in_staging = staging.join(NOPROJECT_DIR).join(&id);
        if !in_staging.is_dir() {
            return Err(ReleaseError::new(
                "scratch_missing_in_backup",
                format!(
                    "session {id} requires {rel}, which the archive does not contain (stored {stored})"
                ),
            ));
        }
        let new_path = staging.join(NOPROJECT_DIR).join(&id);
        session["scratch_path"] = Value::String(new_path.display().to_string());
        let source = if stored_norm == normal_text(&old_legacy) { "legacy" } else { "workbench" };
        out.push(scratch_entry(&id, &stored, source, &in_staging)?);
    }
    write_state_value(staging, &state)?;
    Ok(out)
}

/// The staged home is validated and fingerprinted before publication. Rewrite
/// each staged no-project path to the final home now, as the last fallible
/// state write before the one publishing rename.
fn retarget_scratch(staging: &Path, target: &Path) -> Result<()> {
    let mut state = state_value(staging)?;
    let Some(sessions) = state.get_mut("unbound_sessions").and_then(|value| value.as_array_mut())
    else {
        return Ok(());
    };
    let mut changed = false;
    for session in sessions.iter_mut() {
        let stored = session
            .get("scratch_path")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .to_string();
        if stored.is_empty() {
            continue;
        }
        let id = session
            .get("id")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .to_string();
        let staged = staging.join(NOPROJECT_DIR).join(&id);
        if !scratch_shape_ok(&id, &stored) || normal_text(Path::new(&stored)) != normal_text(&staged) {
            return Err(ReleaseError::new(
                "scratch_retarget",
                format!("session {id} stage {stored} is not the staged no-project directory"),
            ));
        }
        let published = target.join(NOPROJECT_DIR).join(&id);
        session["scratch_path"] = Value::String(published.display().to_string());
        changed = true;
    }
    if !changed {
        return Ok(());
    }
    write_state_value(staging, &state)
}
/// Copy an offline current home, excluding locks/tmp scratch, and write a
/// content manifest. No SQLite writer is started.
pub fn backup_home(source: &Path, backup: &Path) -> Result<HomeBackupReport> {
    let source = absolute(source)?;
    let backup = absolute(backup)?;
    if !source.is_dir() {
        return Err(ReleaseError::new("home_missing", source.display().to_string()));
    }
    if backup.exists() {
        if !backup.is_dir() {
            return Err(ReleaseError::new("backup_not_directory", backup.display().to_string()));
        }
        if fs::read_dir(&backup)?.next().is_some() {
            return Err(ReleaseError::new(
                "backup_not_empty",
                format!("{} already contains files", backup.display()),
            ));
        }
    } else {
        fs::create_dir_all(&backup)?;
    }
    // Resolve the exact stored session bindings first: a foreign or missing
    // no-project directory is named precisely instead of as a generic
    // "corrupt state", and no archive byte is written before that check.
    let source_state = state_value(&source)?;
    let scratch_plans = plan_scratch(&source, &source_state)?;
    let class = classify(&source);
    if !matches!(class, StateClass::Current) {
        return Err(ReleaseError::new(
            "source_state_not_current",
            crate::state::state_class_label(&class),
        ));
    }
    inspect_offline(&source).map_err(|e| {
        ReleaseError::new(
            "source_live_or_unreadable",
            format!("backup requires an offline readable home: {e}"),
        )
    })?;
    Journal::preflight(&source, true).map_err(|e| {
        ReleaseError::new("source_journal", format!("journal preflight failed: {e}"))
    })?;
    fractal_control::Store::preflight(&source).map_err(|e| {
        ReleaseError::new("source_control", format!("control preflight failed: {e}"))
    })?;

    copy_filtered(&source, &backup, false)?;
    let scratch = materialize_scratch(&backup, &scratch_plans)?;
    let files = backup_files(&backup)?;
    let control_present = backup.join("control.db").is_file();
    let journal_present = backup.join("command-journal-v1.jsonl").is_file();
    let mem_present = backup.join("mem").join("store.db").is_file();
    let created_at_ms = now_ms();
    let manifest = BackupManifest {
        schema: "fractal-home-backup/2".into(),
        source_home: source.display().to_string(),
        created_at_ms,
        state_version: STATE_VERSION,
        control_present,
        journal_present,
        mem_present,
        files: files.clone(),
        scratch: scratch.clone(),
        excluded: LOCK_NAMES.iter().map(|s| (*s).to_string()).collect(),
    };
    let bytes = serde_json::to_vec_pretty(&manifest)?;
    fs::write(backup.join(BACKUP_MANIFEST), &bytes)?;
    Ok(HomeBackupReport {
        ok: true,
        source_home: source.display().to_string(),
        backup_home: backup.display().to_string(),
        state_version: STATE_VERSION,
        control_present,
        journal_present,
        mem_present,
        files,
        scratch,
        manifest_sha256: crate::hash::sha256_bytes(&bytes),
        created_at_ms,
    })
}

/// Restore a backup into a new home directory. The staging directory is
/// complete and verified before one rename publishes it; a failure leaves the
/// requested target absent.
pub fn restore_home(
    backup: &Path,
    authority: &Path,
    target: &Path,
    expected: &[String],
) -> Result<HomeRestoreReport> {
    let backup = absolute(backup)?;
    let authority = absolute(authority)?;
    let target = absolute(target)?;
    if !backup.is_dir() {
        return Err(ReleaseError::new("backup_missing", backup.display().to_string()));
    }
    if !authority.is_dir() {
        return Err(ReleaseError::new("authority_missing", authority.display().to_string()));
    }
    if target.exists() {
        return Err(ReleaseError::new(
            "restore_target_exists",
            format!("{} already exists; restore never overwrites", target.display()),
        ));
    }
    let manifest = load_backup_manifest(&backup)?;
    verify_backup(&backup, &manifest)?;
    let parent = target
        .parent()
        .ok_or_else(|| ReleaseError::new("restore_target_parent", target.display().to_string()))?;
    fs::create_dir_all(parent)?;
    let staging = parent.join(format!(".fractal-restore-{}-{}", std::process::id(), now_ms()));
    if staging.exists() {
        return Err(ReleaseError::new(
            "restore_staging_exists",
            staging.display().to_string(),
        ));
    }
    copy_filtered(&backup, &staging, true)?;

    let result = (|| -> Result<HomeRestoreReport> {
        let scratch = bind_restored_scratch(&staging, Path::new(&manifest.source_home))?;
        let mem_present = staging.join("mem").join("store.db").is_file();
        let mut mem_restore = None;
        if mem_present {
            let authority_mem = authority.join("mem").join("store.db");
            if !authority_mem.is_file() {
                return Err(ReleaseError::new(
                    "authority_mem_missing",
                    authority_mem.display().to_string(),
                ));
            }
            let restored = staging.join("mem").join(".restored.db");
            let mut report = run_restore_case(
                &authority_mem,
                &staging.join("mem").join("store.db"),
                &restored,
                expected,
            )?;
            for suffix in ["", "-wal", "-shm"] {
                let old = staging.join("mem").join(format!("store.db{suffix}"));
                if old.exists() {
                    fs::remove_file(&old)?;
                }
            }
            fs::rename(&restored, staging.join("mem").join("store.db"))?;
            for suffix in ["-wal", "-shm"] {
                let sidecar = staging.join("mem").join(format!(".restored.db{suffix}"));
                if sidecar.exists() {
                    fs::remove_file(&sidecar)?;
                }
            }
            report.target = staging.join("mem").join("store.db").display().to_string();
            mem_restore = Some(report);
        } else if !expected.is_empty() {
            return Err(ReleaseError::new(
                "no_mem_store_for_withdrawals",
                "the backup has no memory store; declared withdrawals cannot be verified",
            ));
        }

        let class = classify(&staging);
        if !matches!(class, StateClass::Current) {
            return Err(ReleaseError::new(
                "restored_state_not_current",
                crate::state::state_class_label(&class),
            ));
        }
        inspect_offline(&staging).map_err(|e| {
            ReleaseError::new("restored_state_unreadable", e.to_string())
        })?;
        Journal::preflight(&staging, true).map_err(|e| {
            ReleaseError::new("restored_journal", format!("journal preflight failed: {e}"))
        })?;
        let control_present = staging.join("control.db").is_file();
        if control_present {
            fractal_control::Store::preflight(&staging).map_err(|e| {
                ReleaseError::new("restored_control", format!("control preflight failed: {e}"))
            })?;
        }
        if mem_present {
            let memory = Memory::open_ready(staging.join("mem").join("store.db"))
                .map_err(|e| ReleaseError::new("restored_mem_open", e.to_string()))?;
            let verify = memory
                .verify()
                .map_err(|e| ReleaseError::new("restored_mem_verify", e.to_string()))?;
            if !verify.ok {
                return Err(ReleaseError::new(
                    "restored_mem_verify",
                    format!("{} / {}", verify.integrity, verify.fts_integrity),
                ));
            }
            if memory
                .status()
                .map_err(|e| ReleaseError::new("restored_mem_status", e.to_string()))?
                .schema_version
                != 4
            {
                return Err(ReleaseError::new(
                    "restored_mem_schema",
                    "restored memory store is not schema 4",
                ));
            }
        }

        // All fallible verification is complete before the single publish.
        // No fallible operation may follow the rename, so a failure cannot
        // leave a half-restored target behind.
        retarget_scratch(&staging, &target)?;
        let state_file = staging.join("state").join("state.json");
        let state_sha256 = sha256_file(&state_file)?;
        let files = fingerprint_tree(&staging)?;
        let journal_present = staging.join("command-journal-v1.jsonl").is_file();
        fs::rename(&staging, &target).map_err(|e| {
            ReleaseError::new(
                "restore_publish",
                format!("cannot publish {}: {e}", target.display()),
            )
        })?;
        Ok(HomeRestoreReport {
            ok: true,
            backup_home: backup.display().to_string(),
            authority_home: authority.display().to_string(),
            target_home: target.display().to_string(),
            state_version: STATE_VERSION,
            state_sha256,
            control_present,
            journal_present,
            mem_present,
            mem_restore,
            scratch,
            files,
            published: true,
            checked_at_ms: now_ms(),
        })
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    result
}
