use crate::error::{MemError, Result};
use crate::model::*;
use crate::schema;
use crate::{now_ms, sha256_hex};
use rusqlite::{params, Connection, OptionalExtension};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

impl super::Memory {
    /// SQLite-consistent snapshot via `VACUUM INTO`, then integrity/schema/FTS
    /// checks and registration. It never copies a live db/wal/shm separately.
    pub fn snapshot(&mut self, out: impl AsRef<Path>) -> Result<SnapshotInfo> {
        self.seal_revocations()?;
        let guard_lock = Connection::open(&self.guard_path)?;
        guard_lock.busy_timeout(std::time::Duration::from_millis(5000))?;
        guard_lock.execute_batch("BEGIN IMMEDIATE")?;
        let tx = self.conn.transaction()?;
        crate::provenance::sanitize(&tx)?;
        tx.commit()?;
        let out = absolute(out.as_ref())?;
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if ["", "-wal", "-shm", "-journal"].iter().any(|suffix|
            PathBuf::from(format!("{}{suffix}", out.display())).exists()) {
            return Err(MemError::Invalid(format!(
                "snapshot target already exists: {}",
                out.display()
            )));
        }
        let out_text = out.to_string_lossy().to_string();
        let id = new_id("snap");
        let created_at = now_ms();
        // Durable before even creating an empty output, and therefore before
        // VACUUM INTO can leave a full unregistered payload behind.
        self.conn.execute(
            "INSERT INTO snapshots(id,path,sha256,size,schema_version,created_at,state,note) \
             VALUES(?1,?2,'',0,?3,?4,'tainted','snapshot_reserved')",
            params![id, out_text, SCHEMA_VERSION, created_at],
        )?;
        let mut owned: Option<std::fs::File> = None;
        let mut ownership = String::new();
        let result = (|| -> Result<SnapshotInfo> {
            let file = std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(&out)?;
            owned = Some(file);
            let identity = crate::source_copy::identity(owned.as_ref().unwrap())?;
            ownership = serde_json::json!({"owned": [identity.0, identity.1], "phase": "pending_copy"}).to_string();
            self.conn.execute("UPDATE snapshots SET note=?1 WHERE id=?2", params![ownership, id])?;
            self.conn.execute("VACUUM INTO ?1", [&out_text])?;
            self.failpoint("snapshot_after_copy")?;
            self.failpoint("snapshot_cleanup_denied")?;
            self.failpoint("snapshot_verify")?;
            if !crate::source_copy::same_file(owned.as_ref().unwrap(), &out)? {
                return Err(MemError::Invalid("snapshot output identity changed".into()));
            }
            let checked = verify_snapshot(&out)?;
            if checked.schema_version != SCHEMA_VERSION || !checked.ok {
                return Err(MemError::Verify("new snapshot failed schema/integrity verification".into()));
            }
            let size = owned.as_ref().unwrap().metadata()?.len();
            let stored_size = i64::try_from(size).map_err(|_| MemError::Invalid("snapshot size is unsupported".into()))?;
            self.failpoint("snapshot_hash")?;
            let sha = sha256_file(&out)?;
            if !crate::source_copy::same_file(owned.as_ref().unwrap(), &out)? {
                return Err(MemError::Invalid("snapshot output changed before registration".into()));
            }
            self.failpoint("snapshot_register")?;
            let promoted = self.conn.execute(
                "UPDATE snapshots SET sha256=?1,size=?2,state='registered',note='' WHERE id=?3 AND state='tainted'",
                params![sha, stored_size, id])?;
            if promoted != 1 { return Err(MemError::Invalid("snapshot registration was not committed".into())); }
            Ok(SnapshotInfo { id: id.clone(), path: out_text.clone(), sha256: sha, size,
                schema_version: checked.schema_version, created_at })
        })();
        if let Err(error) = result {
            let cleanup = if let Some(file) = owned.as_mut() {
                if self.failpoint.as_deref() == Some("snapshot_cleanup_denied") {
                    Err(MemError::Invalid("controlled snapshot cleanup denied".into()))
                } else { wipe_owned(&out, file) }
            } else { Ok(()) };
            if cleanup.is_err() {
                self.conn.execute("UPDATE snapshots SET note=?1 WHERE id=?2", params![ownership, id])?;
                return Err(MemError::Invalid(format!("snapshot failed; controlled copy cleanup pending at {}: {error}", out.display())));
            }
            self.conn.execute("UPDATE snapshots SET state='missing',note='',sha256='',size=0 WHERE id=?1", [&id])?;
            return Err(error);
        }
        result
    }

    pub fn list_snapshots(&self) -> Result<Vec<SnapshotInfo>> {
        let mut stmt = self.conn.prepare(
            "SELECT id,path,sha256,size,schema_version,created_at FROM snapshots \
             WHERE state='registered' ORDER BY created_at, id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(SnapshotInfo {
                id: r.get(0)?,
                path: r.get(1)?,
                sha256: r.get(2)?,
                size: r.get::<_, i64>(3)? as u64,
                schema_version: r.get(4)?,
                created_at: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Restore into a *different* file, then replay the current revocation register
    /// over it. Never silently overwrites a live store.
    pub fn restore(
        &mut self,
        snapshot: impl AsRef<Path>,
        target: impl AsRef<Path>,
        _overwrite: bool,
    ) -> Result<RestoreReport> {
        let snapshot = absolute(snapshot.as_ref())?;
        let target = absolute(target.as_ref())?;
        if same_path(&target, &self.db_path) || same_path(&target, &snapshot) {
            return Err(MemError::Invalid("restore requires a distinct new target file".into()));
        }
        // Retain an existing target, even when a historical caller sets overwrite.
        // Deleting it before validating/sanitizing an archive is not safe restore.
        if target.exists() { return Err(MemError::Invalid("restore target exists; choose a new file".into())); }
        let mut source = crate::source_copy::SourcePair::open(&snapshot, std::time::Instant::now())?;
        let parent = target.parent().ok_or_else(|| MemError::Invalid("restore target has no parent".into()))?;
        std::fs::create_dir_all(parent)?;
        let nonce = new_id("restore");
        let stage = parent.join(format!(".{nonce}-private.db"));
        let ready = parent.join(format!(".{nonce}-sanitized.db"));
        let target_guard = target.with_file_name("guard.db");
        let same_guard = same_path(&target_guard, &self.guard_path);
        let result = (|| -> Result<RestoreReport> {
            source.inspect(false, |src, _| {
                schema::validate_main(src)?;
                let version = schema::schema_version(src)?;
                if version != SCHEMA_VERSION {
                    return Err(MemError::Incompatible("restore requires the current snapshot schema".into()));
                }
                let integrity: String = src.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
                if integrity != "ok" { return Err(MemError::Verify("snapshot integrity check failed".into())); }
                src.execute("VACUUM INTO ?1", [stage.to_string_lossy().to_string()])?;
                Ok(())
            })?;
            schema::init_guard(&target_guard)?;
            if !same_guard { self.copy_guard_to(&target_guard)?; }
            let mut staged = super::Memory::open_with_guard(&stage, &target_guard)?;
            // Seal archive-only duplicate copies into the fresh guard. Hold the
            // guard writer lock(s) from the final check through publication, so a
            // concurrent revocation cannot land between sanitization and publish.
            let mut locks = Vec::new();
            for _ in 0..4 {
                staged.seal_revocations()?;
                let source_lock = Connection::open(&self.guard_path)?;
                source_lock.busy_timeout(std::time::Duration::from_millis(5000))?;
                source_lock.execute_batch("BEGIN IMMEDIATE")?;
                locks.push(source_lock);
                if !same_guard {
                    self.copy_guard_to(&target_guard)?;
                    let target_lock = Connection::open(&target_guard)?;
                    target_lock.busy_timeout(std::time::Duration::from_millis(5000))?;
                    target_lock.execute_batch("BEGIN IMMEDIATE")?;
                    locks.push(target_lock);
                }
                if crate::provenance::unsealed_roots(staged.connection())?.is_empty() { break; }
                locks.clear();
            }
            if locks.is_empty() { return Err(MemError::Busy("guard changed during restore; target unpublished".into())); }
            let tombstones = staged.connection().query_row("SELECT count(*) FROM guard.tombstones", [], |r| r.get::<_, i64>(0))? as u64;
            let removed = staged.connection().query_row("SELECT count(*) FROM memories WHERE id IN (SELECT memory_id FROM guard.tombstones)", [], |r| r.get::<_, i64>(0))? as u64;
            let affected = {
                // The separate guard writer lock is already held. DEFERRED
                // obtains a writer only on main; BEGIN IMMEDIATE would also try
                // to lock the attached guard and wait on our own cutoff lock.
                let tx = staged.conn.transaction()?;
                let ids = crate::provenance::sanitize(&tx)?;
                tx.execute("DELETE FROM snapshots", [])?;
                tx.commit()?;
                ids
            };
            self.failpoint("restore_after_sanitize")?;
            let checkpoint = staged.checkpoint()?;
            if checkpoint.0 != 0 { return Err(MemError::Busy("restore staging checkpoint busy; target unpublished".into())); }
            staged.connection().execute("VACUUM INTO ?1", [ready.to_string_lossy().to_string()])?;
            let checked = verify_snapshot(&ready)?;
            if !checked.ok { return Err(MemError::Verify(format!("sanitized restore failed verification: {} / {}", checked.integrity, checked.fts_integrity))); }
            drop(staged);
            // Wipe the raw staging files BEFORE the requested name exists.
            cleanup_private_stage(&stage)?;
            std::fs::OpenOptions::new().read(true).write(true).open(&ready)?.sync_all()?;
            source.verify()?;
            // Same-directory hard-link publication refuses to clobber a target
            // created concurrently. The ready file already contains sanitized data.
            std::fs::hard_link(&ready, &target)?;
            std::fs::remove_file(&ready)?;
            Ok(RestoreReport {
                from: snapshot.to_string_lossy().to_string(),
                to: target.to_string_lossy().to_string(),
                schema_version: SCHEMA_VERSION, integrity: checked.integrity,
                tombstones_replayed: tombstones, forgotten_rows_removed: removed,
                dependents_stale: (affected.len() as u64).saturating_sub(removed), ok: true,
            })
        })();
        if result.is_err() {
            if let Err(cleanup) = cleanup_private_stage(&stage) {
                return Err(MemError::Invalid(format!("restore failed: {}; private staging cleanup pending: {cleanup}", result.as_ref().unwrap_err())));
            }
            // This file was produced only from sanitized rows. Never overwrite
            // its bytes: after publication it may be a hard link to the target.
            if ready.exists() { std::fs::remove_file(&ready)?; }
        }
        result
    }

    fn copy_guard_to(&self, target_guard: &Path) -> Result<()> {
        let mut dst = Connection::open(target_guard)?;
        dst.busy_timeout(std::time::Duration::from_millis(5000))?;
        dst.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA secure_delete=1;",
        )?;
        let tx = dst.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let rows: Vec<(String, i64, i64, String)> = {
            let mut stmt = self.conn.prepare(
                "SELECT memory_id,epoch,at,reason FROM guard.tombstones",
            )?;
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        for (id, epoch, at, reason) in rows {
            tx.execute(
                "INSERT INTO tombstones(memory_id,epoch,at,reason) VALUES(?1,?2,?3,?4) \
                 ON CONFLICT(memory_id) DO UPDATE SET epoch=MAX(epoch,excluded.epoch)",
                params![id, epoch, at, reason],
            )?;
        }
        let cancelled: Vec<(String, i64, i64, String)> = {
            let mut stmt = self.conn.prepare(
                "SELECT event_uid,epoch,at,reason FROM guard.event_cancellations",
            )?;
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        for (uid, epoch, at, reason) in cancelled {
            tx.execute(
                "INSERT INTO event_cancellations(event_uid,epoch,at,reason) VALUES(?1,?2,?3,?4) \
                 ON CONFLICT(event_uid) DO UPDATE SET epoch=MAX(epoch,excluded.epoch)",
                params![uid, epoch, at, reason],
            )?;
        }
        let epoch: i64 = self.conn.query_row(
            "SELECT CAST(value AS INTEGER) FROM guard.meta WHERE key='epoch'",
            [],
            |r| r.get(0),
        )?;
        tx.execute(
            "UPDATE meta SET value=MAX(CAST(value AS INTEGER),?1) WHERE key='epoch'",
            [epoch],
        )?;
        tx.commit()?;
        Ok(())
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct SnapshotInfo {
    pub id: String,
    pub path: String,
    pub sha256: String,
    pub size: u64,
    pub schema_version: i64,
    pub created_at: i64,
}

fn absolute(path: &Path) -> Result<PathBuf> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

fn wipe_owned(path: &Path, file: &mut std::fs::File) -> Result<()> {
    if has_sidecars(path) {
        return Err(MemError::Invalid("snapshot sidecar residue needs confirmed cleanup".into()));
    }
    if !crate::source_copy::same_file(file, path)? {
        return Err(MemError::Invalid("snapshot cleanup target is no longer owned".into()));
    }
    let mut remaining = file.metadata()?.len();
    file.seek(SeekFrom::Start(0))?;
    let zeros = [0_u8; 64 * 1024];
    while remaining > 0 {
        let count = remaining.min(zeros.len() as u64) as usize;
        file.write_all(&zeros[..count])?;
        remaining -= count as u64;
    }
    file.flush()?;
    file.sync_all()?;
    if !crate::source_copy::same_file(file, path)? {
        return Err(MemError::Invalid("snapshot cleanup target changed before removal".into()));
    }
    std::fs::remove_file(path)?;
    Ok(())
}

pub(crate) fn has_sidecars(path: &Path) -> bool {
    ["-wal", "-shm", "-journal"].iter().any(|suffix|
        PathBuf::from(format!("{}{suffix}", path.display())).exists())
}

pub(crate) fn cleanup_expected(path: &Path, expected: (u64, u64)) -> Result<()> {
    let mut file = std::fs::OpenOptions::new().read(true).write(true).open(path)?;
    if crate::source_copy::identity(&file)? != expected {
        return Err(MemError::Invalid("snapshot cleanup path names a different file".into()));
    }
    wipe_owned(path, &mut file)
}

pub(crate) fn cleanup_tainted(path: &Path, note: &str) -> Result<()> {
    let value: serde_json::Value = serde_json::from_str(note)
        .map_err(|_| MemError::Invalid("tainted snapshot ownership is unconfirmed".into()))?;
    let owned = value.get("owned").and_then(|value| value.as_array())
        .filter(|values| values.len() == 2)
        .and_then(|values| Some((values[0].as_u64()?, values[1].as_u64()?)))
        .ok_or_else(|| MemError::Invalid("tainted snapshot has no owned file identity".into()))?;
    cleanup_expected(path, owned)
}

fn sha256_file(path: &Path) -> Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut buf = [0u8; 128 * 1024];
    let mut data = Vec::new();
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        data.extend_from_slice(&buf[..n]);
    }
    Ok(sha256_hex(&data))
}

fn verify_snapshot(path: &Path) -> Result<VerifyReport> {
    // FTS5 `integrity-check` is entered through an INSERT command. On a read-only
    // SQLite connection SQLite rejects it before running the check, so verification
    // opens the snapshot writable. The command checks the index; it does not edit
    // the logical memory rows.
    let conn = Connection::open(path)?;
    conn.busy_timeout(std::time::Duration::from_millis(5000))?;
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let integrity: String = conn.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
    let mut fk = Vec::new();
    {
        let mut stmt = conn.prepare("PRAGMA foreign_key_check")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            fk.push(format!(
                "{}#{} -> {} ({})",
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?
            ));
        }
    }
    // FTS integrity-check with rank=1 is a command, not an index write. On a
    // read-only snapshot it may report a readonly error; that is reported honestly.
    let fts = match conn.execute(
        "INSERT INTO memory_fts(memory_fts, rank) VALUES('integrity-check', 1)",
        [],
    ) {
        Ok(_) => "ok".to_string(),
        Err(e) => {
            let msg = e.to_string();
            if msg.contains("readonly") || msg.contains("read-only") {
                let fts_sql: Option<String> = conn
                    .query_row("SELECT sql FROM sqlite_master WHERE name='memory_fts'", [], |r| {
                        r.get(0)
                    })
                    .optional()?;
                if fts_sql
                    .as_deref()
                    .map(|s| s.to_lowercase().contains("secure-delete"))
                    .unwrap_or(false)
                {
                    "unverified-readonly".to_string()
                } else {
                    format!("error: {e}")
                }
            } else {
                format!("error: {e}")
            }
        }
    };
    Ok(VerifyReport {
        ok: integrity == "ok" && fk.is_empty() && (fts == "ok" || fts == "unverified-readonly"),
        integrity,
        foreign_key_errors: fk,
        fts_integrity: fts,
        schema_version: version,
        checked_at: now_ms(),
    })
}

fn cleanup_private_stage(stage: &Path) -> Result<()> {
    for path in [stage.to_path_buf(), PathBuf::from(format!("{}-wal",stage.display())), PathBuf::from(format!("{}-shm",stage.display()))] {
        if path.exists() {
            crate::lifecycle::secure_delete_file(&path).map_err(|e| MemError::Invalid(format!("{}: {e}",path.display())))?;
        }
    }
    Ok(())
}
