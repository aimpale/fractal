use crate::error::{MemError, Result};
use crate::model::*;
use crate::schema;
use crate::{new_id, now_ms, sha256_hex};
use rusqlite::{params, Connection, OptionalExtension};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RestorePoint { Staged, Cutoff, Published }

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
        self.restore_inner(snapshot.as_ref(), target.as_ref(), _overwrite, |_| {})
    }

    // The private checkpoint makes the actual staging/cutoff boundary testable
    // with another Memory connection, without a new public execution API.
    fn restore_inner(
        &mut self,
        snapshot: &Path,
        target: &Path,
        _overwrite: bool,
        mut checkpoint: impl FnMut(RestorePoint),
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
                if version != 3 && version != SCHEMA_VERSION {
                    return Err(MemError::Incompatible("restore requires a known v3 or current snapshot schema".into()));
                }
                let integrity: String = src.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
                if integrity != "ok" { return Err(MemError::Verify("snapshot integrity check failed".into())); }
                src.execute("VACUUM INTO ?1", [stage.to_string_lossy().to_string()])?;
                Ok(())
            })?;
            schema::init_guard(&target_guard)?;
            if !same_guard { self.copy_guard_to(&target_guard)?; }
            let mut staged = super::Memory::open_with_guard(&stage, &target_guard)?;
            checkpoint(RestorePoint::Staged);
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
            checkpoint(RestorePoint::Cutoff);
            // All public knowledge writers use BEGIN IMMEDIATE with this guard
            // attached. Its held writer lock fences their main-only writes too.
            // Read controls only after cutoff, then keep the fence through
            // publication. A guard alone cannot recover knowledge status; this
            // restore requires the retained current authoritative main store.
            let controls: Vec<(String, i64, String, i64, Option<String>)> = self.conn
                .prepare("SELECT id,revision,status,updated_at,retracted_reason FROM memories WHERE status!='active'")?
                .query_map([], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?)))?
                .collect::<rusqlite::Result<_>>()?;
            let tombstones = staged.connection().query_row("SELECT count(*) FROM guard.tombstones", [], |r| r.get::<_, i64>(0))? as u64;
            let removed = staged.connection().query_row("SELECT count(*) FROM memories WHERE id IN (SELECT memory_id FROM guard.tombstones)", [], |r| r.get::<_, i64>(0))? as u64;
            let (affected, knowledge_controls_replayed, knowledge_dependents_stale) = {
                // The separate guard writer lock is already held. DEFERRED
                // obtains a writer only on main; BEGIN IMMEDIATE would also try
                // to lock the attached guard and wait on our own cutoff lock.
                let tx = staged.conn.transaction()?;
                let mut replayed = 0u64;
                let mut dependents = 0u64;
                for (id, revision, status, updated_at, reason) in &controls {
                    let changed = tx.execute("UPDATE memories SET status=?2,revision=MAX(revision,?3),updated_at=MAX(updated_at,?4),retracted_reason=?5 \
                        WHERE id=?1 AND (status!=?2 OR revision<?3)", params![id,status,revision,updated_at,reason])?;
                    if changed != 0 {
                        replayed += 1;
                        dependents += crate::stale_dependents_tx(&tx, id, now_ms())? as u64;
                        tx.execute("UPDATE turns SET state='unknown',revision=revision+1 WHERE state IN ('prepared','delivered') \
                            AND id IN (SELECT turn_id FROM delivery_items WHERE memory_id=?1)", [id])?;
                    }
                }
                crate::e1::replay_into(&self.conn, &tx)?;
                let ids = crate::provenance::sanitize(&tx)?;
                tx.execute("DELETE FROM snapshots", [])?;
                tx.commit()?;
                (ids, replayed, dependents)
            };
            self.failpoint("restore_after_sanitize")?;
            let wal_checkpoint = staged.checkpoint()?;
            if wal_checkpoint.0 != 0 { return Err(MemError::Busy("restore staging checkpoint busy; target unpublished".into())); }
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
            checkpoint(RestorePoint::Published);
            Ok(RestoreReport {
                from: snapshot.to_string_lossy().to_string(),
                to: target.to_string_lossy().to_string(),
                schema_version: SCHEMA_VERSION, integrity: checked.integrity,
                tombstones_replayed: tombstones, forgotten_rows_removed: removed,
                dependents_stale: (affected.len() as u64).saturating_sub(removed), ok: true,
                knowledge_controls_replayed, knowledge_dependents_stale,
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

/// Private, non-mutating capture of the live memory authority pair for
/// packaging/restore. The source is only read as bytes; it is never opened by
/// SQLite, never hardened and never migrated. `observed_owner_ids` is an
/// observation of the copied ledger, not an authority: the verified
/// `owner.json` from native remains the owner source.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct AuthoritySnapshot {
    pub store_path: PathBuf,
    pub guard_path: PathBuf,
    pub store_sha256: String,
    pub guard_sha256: String,
    pub wal_sha256: String,
    pub epoch: i64,
    pub source_fingerprint: String,
    pub observed_owner_ids: Vec<String>,
}

const AUTHORITY_MAX_BYTES: u64 = 256 * 1024 * 1024;
const AUTHORITY_MAX_TIME: std::time::Duration = std::time::Duration::from_secs(10);

/// Deterministic test-only handshake used by restore's
/// `restore_refuses_authority_change_during_snapshot`. No effect unless
/// `FRACTAL_MEM_AUTHORITY_FAILPOINT=hold-after-copy`: the caller writes the
/// READY file, waits for the GO file, then continues. Production never sets it.
fn authority_hold_after_copy() {
    if std::env::var("FRACTAL_MEM_AUTHORITY_FAILPOINT").as_deref() != Ok("hold-after-copy") {
        return;
    }
    let (Ok(ready), Ok(go)) = (
        std::env::var("FRACTAL_MEM_AUTHORITY_FAILPOINT_READY"),
        std::env::var("FRACTAL_MEM_AUTHORITY_FAILPOINT_GO"),
    ) else {
        return;
    };
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let token = (SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1).to_string();
    let _ = std::fs::write(&ready, token.as_bytes());
    let deadline = std::time::Instant::now() + AUTHORITY_MAX_TIME;
    while std::time::Instant::now() < deadline {
        if std::fs::read_to_string(&go).map(|value| value.trim() == token).unwrap_or(false) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn authority_changed() -> MemError {
    MemError::Busy("authority changed during snapshot; retry".into())
}

fn authority_size(path: &Path) -> Result<Option<u64>> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            Err(MemError::Invalid(format!("authority path is a symlink: {}", path.display())))
        }
        Ok(metadata) => Ok(Some(metadata.len())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn read_authority_file(path: &Path, started: std::time::Instant) -> Result<Option<Vec<u8>>> {
    let Some(size) = authority_size(path)? else { return Ok(None) };
    if size > AUTHORITY_MAX_BYTES {
        return Err(MemError::Incompatible("authority file exceeds 256 MiB".into()));
    }
    let mut file = std::fs::File::open(path)?;
    let mut bytes = Vec::with_capacity(size as usize);
    let mut chunk = [0_u8; 128 * 1024];
    loop {
        if started.elapsed() > AUTHORITY_MAX_TIME {
            return Err(MemError::Incompatible("authority snapshot time budget exceeded".into()));
        }
        let read = file.read(&mut chunk)?;
        if read == 0 { break; }
        bytes.extend_from_slice(&chunk[..read]);
        if bytes.len() as u64 > AUTHORITY_MAX_BYTES {
            return Err(MemError::Incompatible("authority file exceeds 256 MiB".into()));
        }
    }
    Ok(Some(bytes))
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    PathBuf::from(format!("{}{suffix}", path.display()))
}

fn file_fingerprint(path: &Path) -> Result<serde_json::Value> {
    match read_authority_file(path, std::time::Instant::now())? {
        Some(bytes) => Ok(serde_json::json!({"bytes": bytes.len(), "sha256": sha256_hex(&bytes)})),
        None => Ok(serde_json::Value::Null),
    }
}

fn authority_fingerprint(store: &Path, guard: &Path) -> Result<serde_json::Value> {
    let mut value = serde_json::Map::new();
    for (name, path) in [
        ("store", store.to_path_buf()),
        ("store_wal", sidecar(store, "-wal")),
        ("store_shm", sidecar(store, "-shm")),
        ("guard", guard.to_path_buf()),
        ("guard_wal", sidecar(guard, "-wal")),
        ("guard_shm", sidecar(guard, "-shm")),
    ] {
        value.insert(name.into(), file_fingerprint(&path)?);
    }
    Ok(serde_json::Value::Object(value))
}

fn write_private_copy(stage: &Path, name: &str, db: &[u8], wal: Option<&[u8]>) -> Result<PathBuf> {
    std::fs::create_dir_all(stage)?;
    let path = stage.join(name);
    std::fs::write(&path, db)?;
    if let Some(wal) = wal {
        if !wal.is_empty() {
            std::fs::write(sidecar(&path, "-wal"), wal)?;
        }
    }
    Ok(path)
}

/// Materialize a consistent single-file snapshot from a private db+wal copy.
fn vacuum_private_copy(private: &Path, out: &Path) -> Result<()> {
    let conn = Connection::open(private)?;
    conn.busy_timeout(std::time::Duration::from_millis(5000))?;
    conn.execute("VACUUM INTO ?1", [out.to_string_lossy().to_string()])?;
    drop(conn);
    Ok(())
}

impl super::Memory {
    /// Read-only capture of a live `store.db`/`guard.db` pair for restore
    /// packaging. Only plain file reads touch the source: each database is
    /// copied with its `-wal` into a private stage, the source fingerprint is
    /// compared before/after, and only the private copy is opened (read-write,
    /// private) to run `VACUUM INTO` into `out_dir`. The latest committed WAL
    /// frames, including a late withdrawal, are materialized; a torn or mixed
    /// cut is refused, never replaced by an older view. The source, its
    /// `-shm`, and any backup are never written or ACL-modified.
    pub fn snapshot_authority_readonly(
        store: &Path,
        guard: &Path,
        out_dir: &Path,
    ) -> Result<AuthoritySnapshot> {
        let store = absolute(store)?;
        let guard = absolute(guard)?;
        let out_dir = absolute(out_dir)?;
        let authority_dir = store.parent().ok_or_else(|| MemError::Invalid("authority store has no parent".into()))?;
        if out_dir == authority_dir || out_dir.starts_with(authority_dir) {
            return Err(MemError::Invalid(
                "authority snapshot output must be outside the authority directory".into(),
            ));
        }
        if !store.exists() {
            return Err(MemError::Invalid("authority store is absent".into()));
        }
        let store_out = out_dir.join("store.db");
        let guard_out = out_dir.join("guard.db");
        for existing in [&store_out, &guard_out] {
            if existing.exists() {
                return Err(MemError::Invalid(format!(
                    "authority snapshot target exists: {}",
                    existing.display()
                )));
            }
        }
        std::fs::create_dir_all(&out_dir)?;

        let started = std::time::Instant::now();
        let mut last: Option<MemError> = None;
        for attempt in 0..3 {
            let before = authority_fingerprint(&store, &guard)?;
            let db = read_authority_file(&store, started)?
                .ok_or_else(|| MemError::Invalid("authority store is empty".into()))?;
            if db.is_empty() {
                return Err(MemError::Invalid("authority store is empty".into()));
            }
            let wal = read_authority_file(&sidecar(&store, "-wal"), started)?;
            let guard_db = read_authority_file(&guard, started)?;
            let guard_wal = read_authority_file(&sidecar(&guard, "-wal"), started)?;
            authority_hold_after_copy();
            let after = authority_fingerprint(&store, &guard)?;
            if before != after {
                last = Some(authority_changed());                if attempt < 2 && started.elapsed() < AUTHORITY_MAX_TIME {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                    continue;
                }
                return Err(last.unwrap());
            }
            let stage = out_dir.join(format!(".authority-{}", new_id("snap")));
            let result = (|| -> Result<AuthoritySnapshot> {
                let private_store = write_private_copy(&stage, "store.db", &db, wal.as_deref())?;
                vacuum_private_copy(&private_store, &store_out)?;
                match guard_db {
                    Some(ref guard_db) if !guard_db.is_empty() => {
                        let private_guard = write_private_copy(&stage, "guard.db", guard_db, guard_wal.as_deref())?;
                        vacuum_private_copy(&private_guard, &guard_out)?;
                    }
                    _ => {
                        if guard_out.exists() { std::fs::remove_file(&guard_out)?; }
                        schema::init_guard(&guard_out)?;
                    }
                }
                let checked = verify_snapshot(&store_out)?;
                if !checked.ok || checked.schema_version != SCHEMA_VERSION {
                    return Err(MemError::Verify("authority snapshot failed schema/integrity verification".into()));
                }
                let conn = Connection::open(&store_out)?;
                conn.busy_timeout(std::time::Duration::from_millis(5000))?;
                let (known, epoch): (i64, i64) = conn
                    .query_row(
                        "SELECT withdrawals_known, withdrawal_epoch FROM e1_authority WHERE id=1",
                        [],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .optional()?
                    .unwrap_or((1, 0));
                if known != 1 {
                    return Err(MemError::Incompatible(
                        "authority snapshot has unknown withdrawal actuality".into(),
                    ));
                }
                let mut owners = Vec::new();
                {
                    let mut stmt = conn.prepare(
                        "SELECT DISTINCT owner_id FROM e1_rule_revisions ORDER BY owner_id",
                    )?;
                    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
                    for row in rows { owners.push(row?); }
                }
                let guard_check = Connection::open(&guard_out)?;
                guard_check.busy_timeout(std::time::Duration::from_millis(5000))?;
                let guard_version: i64 = guard_check.query_row("PRAGMA user_version", [], |row| row.get(0))?;
                if guard_version != 0 && guard_version != GUARD_SCHEMA_VERSION {
                    return Err(MemError::Incompatible(format!(
                        "authority snapshot guard schema {guard_version} is unsupported"
                    )));
                }
                let guard_integrity: String = guard_check.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
                if guard_integrity != "ok" {
                    return Err(MemError::Verify("authority snapshot guard integrity check failed".into()));
                }
                let guard_epoch: i64 = guard_check
                    .query_row("SELECT CAST(value AS INTEGER) FROM meta WHERE key='epoch'", [], |row| row.get(0))
                    .optional()?
                    .unwrap_or(0);
                if guard_epoch > epoch {
                    return Err(MemError::Incompatible(
                        "authority snapshot cut is mixed: guard epoch is ahead of store".into(),
                    ));
                }
                drop(guard_check);
                let store_sha256 = crate::sha256_hex(&std::fs::read(&store_out)?);
                let guard_sha256 = crate::sha256_hex(&std::fs::read(&guard_out)?);
                let wal_sha256 = wal.as_ref().map(|bytes| crate::sha256_hex(bytes)).unwrap_or_default();
                let source_fingerprint = serde_json::json!({"before": before, "after": after}).to_string();
                Ok(AuthoritySnapshot {
                    store_path: store_out.clone(),
                    guard_path: guard_out.clone(),
                    store_sha256,
                    guard_sha256,
                    wal_sha256,
                    epoch,
                    source_fingerprint,
                    observed_owner_ids: owners,
                })
            })();
            match result {
                Ok(snapshot) => {
                    let _ = std::fs::remove_dir_all(&stage);
                    return Ok(snapshot);
                }
                Err(error) => {
                    let _ = std::fs::remove_dir_all(&stage);
                    for leftover in [&store_out, &guard_out] {
                        let _ = std::fs::remove_file(leftover);
                    }
                    last = Some(error);
                    let retryable = matches!(&last, Some(MemError::Busy(message)) if message.contains("changed"));
                    if retryable && attempt < 2 && started.elapsed() < AUTHORITY_MAX_TIME {
                        continue;
                    }
                    return Err(last.unwrap());
                }
            }
        }
        Err(last.unwrap_or_else(authority_changed))
    }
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

#[cfg(test)]
mod restore_controls_tests {
    use super::*;
    use crate::{Memory, ProjectRef, RememberRequest, load_memory};
    use std::sync::{Arc, atomic::{AtomicBool, Ordering}, mpsc};
    use std::time::Duration;

    fn record(memory: &mut Memory, project: &ProjectRef, text: &str, event: &str) -> MemoryRecord {
        memory.remember(&RememberRequest {project:project.clone(),text:text.into(),source_event_id:event.into(),..Default::default()}).unwrap()
    }

    #[test]
    fn correction_and_retraction_committed_after_staging_survive_known_v3_restore() {
        for correction in [false, true] {
            let dir=tempfile::tempdir().unwrap(); let db=dir.path().join("store.db");
            let mut current=Memory::open(&db).unwrap();
            let project=ProjectRef::for_path(dir.path().join("project"));
            let root=record(&mut current,&project,"Root operation observation","root");
            let dependent=current.remember_derived(&root.id,&RememberRequest {project:project.clone(),text:"Dependent operation note".into(),source_event_id:"dependent".into(),..Default::default()}).unwrap();
            let alternative=current.remember_derived(&root.id,&RememberRequest {project:project.clone(),text:"Alternative independently confirmed note".into(),source_event_id:"alternative-derived".into(),..Default::default()}).unwrap();
            let independent=current.remember_independent(&RememberRequest {project:project.clone(),text:alternative.body.clone(),source_event_id:"independent-observation".into(),..Default::default()}).unwrap();
            assert_eq!(alternative.id,independent.id);
            let unrelated=record(&mut current,&project,"Unrelated preserved note","unrelated");
            let snapshot=dir.path().join("snapshot.db"); current.snapshot(&snapshot).unwrap();
            let archive=dir.path().join("known-v3.db"); std::fs::copy(&snapshot,&archive).unwrap();
            let old=Connection::open(&archive).unwrap(); old.pragma_update(None,"user_version",3).unwrap(); drop(old);
            let old_hash=sha256_file(&archive).unwrap();
            let mut peer=Memory::open(&db).unwrap();
            let mut replacement=None;
            let target=dir.path().join("restored/store.db");
            let report=current.restore_inner(&archive,&target,false,|point| {
                if point==RestorePoint::Staged {
                    if correction { replacement=Some(peer.correct(&root.id,root.revision,"Corrected current observation","correction").unwrap()); }
                    else { peer.retract(&root.id,root.revision,"withdraw current observation").unwrap(); }
                }
            }).unwrap();
            assert!(report.knowledge_controls_replayed>=1,"{report:?}");
            assert!(report.knowledge_dependents_stale>=1,"{report:?}");
            assert_eq!(sha256_file(&archive).unwrap(),old_hash,"input archive was migrated in place");
            let restored=Memory::open(&target).unwrap();
            assert_eq!(restored.status().unwrap().schema_version,4);
            assert_eq!(load_memory(restored.connection(),&root.id).unwrap().status,if correction{"superseded"}else{"retracted"});
            assert_eq!(load_memory(restored.connection(),&dependent.id).unwrap().status,"stale");
            let eligible=restored.eligible(&project.key,false).unwrap();
            assert!(eligible.iter().any(|row|row.id==alternative.id));
            assert!(eligible.iter().any(|row|row.id==unrelated.id));
            if let Some(replacement)=replacement { assert!(load_memory(restored.connection(),&replacement).is_err(),"new correction absent from old snapshot was silently imported"); }
        }
    }

    #[test]
    fn second_memory_main_only_control_is_fenced_until_restore_publication() {
        for correction in [false,true] {
            let dir=tempfile::tempdir().unwrap(); let db=dir.path().join("store.db");
            let mut current=Memory::open(&db).unwrap(); let project=ProjectRef::for_path(dir.path().join("project"));
            let root=record(&mut current,&project,"Cutoff root observation","root");
            let snapshot=dir.path().join("snapshot.db"); current.snapshot(&snapshot).unwrap();
            let mut peer=Memory::open(&db).unwrap(); peer.set_busy_timeout(250).unwrap();
            let (start_tx,start_rx)=mpsc::channel(); let (attempt_tx,attempt_rx)=mpsc::channel(); let (done_tx,done_rx)=mpsc::channel();
            let published=Arc::new(AtomicBool::new(false)); let peer_published=published.clone(); let id=root.id.clone();
            let worker=std::thread::spawn(move || {
                start_rx.recv().unwrap(); attempt_tx.send(()).unwrap();
                let result=if correction { peer.correct(&id,1,"Later corrected observation","late-correction").map(|_|()) }
                    else { peer.retract(&id,1,"later current withdrawal").map(|_|()) };
                done_tx.send((result,peer_published.load(Ordering::SeqCst))).unwrap();
            });
            let target=dir.path().join("restored/store.db");
            current.restore_inner(&snapshot,&target,false,|point| match point {
                RestorePoint::Cutoff=>{
                    start_tx.send(()).unwrap(); attempt_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                    assert!(matches!(done_rx.recv_timeout(Duration::from_millis(80)),Err(mpsc::RecvTimeoutError::Timeout)),"main-only control crossed held cutoff");
                }
                RestorePoint::Published=>published.store(true,Ordering::SeqCst),
                RestorePoint::Staged=>{},
            }).unwrap();
            let (result,after_publication)=done_rx.recv_timeout(Duration::from_secs(4)).unwrap(); result.unwrap();
            assert!(after_publication,"control committed before publication"); worker.join().unwrap();
            // The copy represents the cutoff, not a promise to synchronize all
            // future controls after its publication.
            assert_eq!(load_memory(Memory::open(&target).unwrap().connection(),&root.id).unwrap().status,"active");
            assert_ne!(load_memory(current.connection(),&root.id).unwrap().status,"active");
        }
    }
}


#[cfg(test)]
mod authority_readonly_tests {
    use super::*;
    use crate::model::*;
    use crate::Memory;
    use rusqlite::Connection;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    fn ctx(dir: &Path, owner: &str, session: &str, origin: &str, thread: &str) -> E1Context {
        E1Context {
            turn: E1TurnIdentity {
                session_id: session.into(),
                attempt_id: format!("attempt-{origin}"),
                origin_id: origin.into(),
                owner_epoch: 1,
                client_generation: 1,
                context_generation: 1,
            },
            owner_id: owner.into(),
            cwd: dir.to_path_buf(),
            scope: E1Scope::NoProject,
            native: Some(E1NativeBinding {
                adapter: "codex".into(),
                connection_id: "conn-1".into(),
                thread_id: thread.into(),
                turn_id: None,
            }),
        }
    }

    fn confirm(memory: &mut Memory, dir: &Path, origin: &str, instruction: &str, condition: &str) -> E1Revision {
        let mut context = ctx(dir, "owner-a", "session-1", origin, "thread-1");
        context.turn.origin_id = origin.into();
        context.turn.attempt_id = format!("attempt-{origin}");
        memory
            .e1_rule(&E1RuleCommand {
                event_id: format!("{origin}/confirm"),
                context,
                user_text: format!("Подтверждаю: {instruction}"),
                change: E1RuleChange::Confirm {
                    rule: E1RuleText {
                        instruction: instruction.into(),
                        condition: condition.into(),
                        exceptions: vec![],
                    },
                },
            })
            .unwrap()
            .revision
    }

    fn withdraw(memory: &mut Memory, dir: &Path, origin: &str, target: &E1Revision) {
        let mut context = ctx(dir, "owner-a", "session-1", origin, "thread-1");
        context.turn.origin_id = origin.into();
        context.turn.attempt_id = format!("attempt-{origin}");
        memory
            .e1_rule(&E1RuleCommand {
                event_id: format!("{origin}/withdraw"),
                context,
                user_text: "Отзываю прежнее требование.".into(),
                change: E1RuleChange::Withdraw { target: target.clone() },
            })
            .unwrap();
    }

    fn digest(path: &Path) -> String {
        match std::fs::read(path) {
            Ok(bytes) => sha256_hex(&bytes),
            Err(_) => "<absent>".into(),
        }
    }

    fn status(conn: &Connection, revision: &E1Revision) -> String {
        conn.query_row(
            "SELECT status FROM e1_rule_revisions WHERE memory_id=?1 AND revision=?2",
            rusqlite::params![revision.memory_id, revision.revision],
            |row| row.get(0),
        )
        .unwrap()
    }

    #[test]
    fn readonly_snapshot_preserves_authority_and_carries_wal_withdrawal() {
        let _serial = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let authority = tempfile::tempdir().unwrap();
        let store = authority.path().join("store.db");
        let guard = authority.path().join("guard.db");
        let mut memory = Memory::open(&store).unwrap();
        let a = confirm(&mut memory, authority.path(), "a-origin", "Сначала строка «Итог».", "сводка A");
        let b = confirm(&mut memory, authority.path(), "b-origin", "Сначала строка «Решения».", "сводка B");
        withdraw(&mut memory, authority.path(), "w-origin", &a);
        let wal = sidecar(&store, "-wal");
        assert!(wal.exists() && std::fs::metadata(&wal).unwrap().len() > 0, "late withdrawal must still be in WAL");

        let watched = [store.clone(), guard.clone(), wal.clone(), sidecar(&store, "-shm")];
        let before: Vec<String> = watched.iter().map(|path| digest(path)).collect();
        let out = tempfile::tempdir().unwrap();
        let snapshot = Memory::snapshot_authority_readonly(&store, &guard, &out.path().join("capture")).unwrap();
        let after: Vec<String> = watched.iter().map(|path| digest(path)).collect();
        assert_eq!(before, after, "authority bytes changed during read-only snapshot");
        assert_eq!(snapshot.wal_sha256, digest(&wal));
        assert_eq!(snapshot.observed_owner_ids, vec!["owner-a".to_string()]);
        assert!(snapshot.epoch >= 1);

        let conn = Connection::open(&snapshot.store_path).unwrap();
        assert_eq!(status(&conn, &a), "superseded");
        let withdrawn = E1Revision {
            source_id: a.source_id.clone(),
            memory_id: a.memory_id.clone(),
            revision: a.revision + 1,
        };
        assert_eq!(status(&conn, &withdrawn), "withdrawn");
        assert_eq!(status(&conn, &b), "active");
    }

    #[test]
    fn guard_epoch_ahead_of_store_is_refused() {
        let _serial = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let authority = tempfile::tempdir().unwrap();
        let store = authority.path().join("store.db");
        let guard = authority.path().join("guard.db");
        let mut memory = Memory::open(&store).unwrap();
        let a = confirm(&mut memory, authority.path(), "a-origin", "Сначала строка «Итог».", "сводка A");
        withdraw(&mut memory, authority.path(), "w-origin", &a);
        drop(memory);
        let guard_db = Connection::open(&guard).unwrap();
        guard_db.execute("UPDATE meta SET value='999' WHERE key='epoch'", []).unwrap();
        drop(guard_db);
        let out = tempfile::tempdir().unwrap();
        let error = Memory::snapshot_authority_readonly(&store, &guard, &out.path().join("capture"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("mixed"), "{error}");
    }

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn source_changed_during_snapshot_is_refused() {
        let _serial = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let authority = tempfile::tempdir().unwrap();
        let store = authority.path().join("store.db");
        let guard = authority.path().join("guard.db");
        let mut memory = Memory::open(&store).unwrap();
        confirm(&mut memory, authority.path(), "a-origin", "Сначала строка «Итог».", "сводка A");
        drop(memory);

        let handshake = tempfile::tempdir().unwrap();
        let ready = handshake.path().join("ready");
        let go = handshake.path().join("go");
        // SAFETY: all authority tests are serialized by TEST_LOCK; no other
        // thread reads or writes the process environment during this test.
        unsafe {
            std::env::set_var("FRACTAL_MEM_AUTHORITY_FAILPOINT", "hold-after-copy");
            std::env::set_var("FRACTAL_MEM_AUTHORITY_FAILPOINT_READY", &ready);
            std::env::set_var("FRACTAL_MEM_AUTHORITY_FAILPOINT_GO", &go);
        }
        let out = tempfile::tempdir().unwrap();
        let out_dir = out.path().join("capture");
        let store_thread = store.clone();
        let guard_thread = guard.clone();
        let handle = std::thread::spawn(move || {
            Memory::snapshot_authority_readonly(&store_thread, &guard_thread, &out_dir)
        });
        let mut last = String::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !handle.is_finished() {
            assert!(std::time::Instant::now() < deadline, "failpoint handshake timed out");
            if let Ok(token) = std::fs::read_to_string(&ready) {
                let token = token.trim().to_string();
                if !token.is_empty() && token != last {
                    use std::io::Write;
                    let mut file = std::fs::OpenOptions::new().append(true).open(&guard).unwrap();
                    file.write_all(b"\0").unwrap();
                    std::fs::write(&go, token.as_bytes()).unwrap();
                    last = token;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let result = handle.join().unwrap();
        // SAFETY: see above; TEST_LOCK is still held until this test returns.
        unsafe {
            std::env::remove_var("FRACTAL_MEM_AUTHORITY_FAILPOINT");
            std::env::remove_var("FRACTAL_MEM_AUTHORITY_FAILPOINT_READY");
            std::env::remove_var("FRACTAL_MEM_AUTHORITY_FAILPOINT_GO");
        }
        let error = result.unwrap_err().to_string();
        assert!(error.contains("changed"), "{error}");
        assert!(!out.path().join("capture").join("store.db").exists(), "no partial target may be published");
    }

    #[test]
    fn output_inside_authority_and_missing_store_are_refused() {
        let _serial = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let authority = tempfile::tempdir().unwrap();
        let store = authority.path().join("store.db");
        let guard = authority.path().join("guard.db");
        let mut memory = Memory::open(&store).unwrap();
        confirm(&mut memory, authority.path(), "a-origin", "Сначала строка «Итог».", "сводка A");
        drop(memory);
        let error = Memory::snapshot_authority_readonly(&store, &guard, authority.path())
            .unwrap_err()
            .to_string();
        assert!(error.contains("outside the authority"), "{error}");
        let out = tempfile::tempdir().unwrap();
        let error = Memory::snapshot_authority_readonly(&authority.path().join("missing.db"), &guard, &out.path().join("capture"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("absent"), "{error}");
    }
}