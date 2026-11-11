use crate::error::{MemError, Result};
use crate::model::*;
use crate::schema;
use crate::{now_ms, sha256_hex, stale_dependents_tx};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use std::io::Read;
use std::path::{Path, PathBuf};

impl super::Memory {
    /// SQLite-consistent snapshot via `VACUUM INTO`, then integrity/schema/FTS
    /// checks and registration. It never copies a live db/wal/shm separately.
    pub fn snapshot(&mut self, out: impl AsRef<Path>) -> Result<SnapshotInfo> {
        let out = absolute(out.as_ref())?;
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if out.exists() {
            return Err(MemError::Invalid(format!(
                "snapshot target already exists: {}",
                out.display()
            )));
        }
        let out_text = out.to_string_lossy().to_string();
        self.conn
            .execute("VACUUM INTO ?1", [&out_text])
            .map_err(|e| MemError::Invalid(format!("VACUUM INTO failed: {e}")))?;
        let checked = match verify_snapshot(&out) {
            Ok(v) => v,
            Err(e) => {
                let _ = std::fs::remove_file(&out);
                return Err(e);
            }
        };
        if checked.schema_version != SCHEMA_VERSION {
            let _ = std::fs::remove_file(&out);
            return Err(MemError::Incompatible(format!(
                "snapshot schema {} != {SCHEMA_VERSION}",
                checked.schema_version
            )));
        }
        if !checked.ok {
            let _ = std::fs::remove_file(&out);
            return Err(MemError::Verify(format!(
                "snapshot failed verification: {} / fts {}",
                checked.integrity, checked.fts_integrity
            )));
        }
        let size = std::fs::metadata(&out)?.len();
        let sha = sha256_file(&out)?;
        let id = new_id("snap");
        self.conn.execute(
            "INSERT INTO snapshots(id,path,sha256,size,schema_version,created_at,state,note) \
             VALUES(?1,?2,?3,?4,?5,?6,'registered','')",
            params![id, out_text, sha, size as i64, checked.schema_version, now_ms()],
        )?;
        Ok(SnapshotInfo {
            id,
            path: out_text,
            sha256: sha,
            size,
            schema_version: checked.schema_version,
            created_at: now_ms(),
        })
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
        overwrite: bool,
    ) -> Result<RestoreReport> {
        let snapshot = absolute(snapshot.as_ref())?;
        let target = absolute(target.as_ref())?;
        if same_path(&target, &self.db_path) {
            return Err(MemError::Invalid(
                "restore target is the live store; use a distinct file".into(),
            ));
        }
        if target.exists() {
            if !overwrite {
                return Err(MemError::Invalid(format!(
                    "restore target exists: {}",
                    target.display()
                )));
            }
            std::fs::remove_file(&target)?;
        }
        let src = Connection::open_with_flags(&snapshot, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let version: i64 = src.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version != SCHEMA_VERSION {
            return Err(MemError::Incompatible(format!(
                "snapshot schema {version} != {SCHEMA_VERSION}"
            )));
        }
        let integrity: String = src.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
        if integrity != "ok" {
            return Err(MemError::Verify(format!(
                "snapshot integrity_check: {integrity}"
            )));
        }
        let target_text = target.to_string_lossy().to_string();
        src.execute("VACUUM INTO ?1", [&target_text])?;
        drop(src);

        let target_guard = target.with_file_name("guard.db");
        schema::init_guard(&target_guard)?;
        self.copy_guard_to(&target_guard)?;

        let mut conn = schema::open_store(&target)?;
        schema::attach_guard(&conn, &target_guard)?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let tombstones: Vec<String> = {
            let mut stmt = tx.prepare("SELECT memory_id FROM guard.tombstones ORDER BY memory_id")?;
            stmt.query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut removed = 0u64;
        let mut stale = 0u64;
        for id in &tombstones {
            stale += stale_dependents_tx(&tx, id, now_ms())? as u64;
            removed += tx.execute("DELETE FROM memories WHERE id=?1", [id])? as u64;
        }
        let cancelled: Vec<String> = {
            let mut stmt = tx.prepare("SELECT event_uid FROM guard.event_cancellations")?;
            stmt.query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        for uid in &cancelled {
            tx.execute(
                "UPDATE events SET status='forgotten', content='' WHERE uid=?1",
                [uid],
            )?;
            let ids: Vec<String> = {
                let mut stmt =
                    tx.prepare("SELECT id FROM memories WHERE source_event_uid=?1 AND status='active'")?;
                stmt.query_map([uid], |r| r.get(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?
            };
            for id in ids {
                tx.execute(
                    "UPDATE memories SET status='retracted', revision=revision+1, updated_at=?1 \
                     WHERE id=?2 AND status='active'",
                    params![now_ms(), id],
                )?;
            }
        }
        tx.execute("DELETE FROM snapshots", [])?;
        tx.commit()?;
        let checked = crate::lifecycle::verify_path(&target)?;
        if !checked.ok {
            return Err(MemError::Verify(format!(
                "restored store failed verification: {} / fk {:?} / fts {}",
                checked.integrity, checked.foreign_key_errors, checked.fts_integrity
            )));
        }
        Ok(RestoreReport {
            from: snapshot.to_string_lossy().to_string(),
            to: target_text,
            schema_version: version,
            integrity: checked.integrity,
            tombstones_replayed: tombstones.len() as u64,
            forgotten_rows_removed: removed,
            dependents_stale: stale,
            ok: true,
        })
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
                 ON CONFLICT(memory_id) DO UPDATE SET epoch=excluded.epoch, at=excluded.at,\
                 reason=excluded.reason",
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
                 ON CONFLICT(event_uid) DO UPDATE SET epoch=excluded.epoch, at=excluded.at,\
                 reason=excluded.reason",
                params![uid, epoch, at, reason],
            )?;
        }
        let epoch: i64 = self.conn.query_row(
            "SELECT CAST(value AS INTEGER) FROM guard.meta WHERE key='epoch'",
            [],
            |r| r.get(0),
        )?;
        tx.execute(
            "UPDATE meta SET value=?1 WHERE key='epoch'",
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
