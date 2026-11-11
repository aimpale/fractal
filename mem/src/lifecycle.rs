use crate::error::{MemError, Result};
use crate::model::*;
use crate::schema;
use crate::{
    clean_text, correct_tx, hash_event_uid, insert_memory_tx, load_memory_tx, memory_identity,
    now_ms, redact_secrets, stale_dependents_tx, NewMemory, TurnState,
};
use rusqlite::{params, Connection, OptionalExtension};
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;

impl super::Memory {
    // ------------------------------------------------------------------
    // Explicit user controls (additional entry points, not a required seed)
    // ------------------------------------------------------------------

    pub fn remember(&mut self, req: &RememberRequest) -> Result<MemoryRecord> {
        let scope = parse_scope(&req.scope);
        if scope == Scope::Global && !req.global_allowed {
            return Err(MemError::Invalid(
                "global memory requires trusted global_allowed=true".into(),
            ));
        }
        let project = self.resolve_project(&req.project)?;
        let kind = parse_kind(&req.kind);
        let evidence = parse_evidence(&req.evidence);
        let source_event_id = if req.source_event_id.trim().is_empty() {
            format!("manual-{}", new_id("event"))
        } else {
            clean_text(&req.source_event_id, 300)
        };
        let source_uid = hash_event_uid(&project.id, &source_event_id);
        let m = NewMemory {
            project_id: if scope == Scope::Global {
                None
            } else {
                Some(project.id.clone())
            },
            project_key: project.key.clone(),
            scope,
            kind,
            title: req.title.clone(),
            body: req.text.clone(),
            conditions: req.conditions.clone(),
            tags: req.tags.clone(),
            source_kind: if req.source_kind.trim().is_empty() {
                "user_cli".into()
            } else {
                clean_text(&req.source_kind, 80)
            },
            source_event_id,
            source_event_uid: source_uid.clone(),
            evidence,
            allow_revive: true,
            revive_salt: source_uid,
            ..Default::default()
        };
        let now = now_ms();
        let fail = self.failpoint.as_deref() == Some("after_memory_insert");
        let id = self.write_tx(move |tx| {
            let out = insert_memory_tx(tx, &m, now)?;
            if fail {
                return Err(MemError::Invalid("injected failure: after_memory_insert".into()));
            }
            out.id
                .ok_or_else(|| MemError::Skipped(out.skipped.unwrap_or_else(|| "not inserted".into())))
        })?;
        let rec = self
            .conn
            .query_row(
                "SELECT id,revision,status,scope,kind,evidence,title,body,conditions,tags,\
                 project_id,source_kind,source_event_id,supersedes_id,created_at,updated_at \
                 FROM memories WHERE id=?1",
                [&id],
                row_to_record,
            )
            .optional()?
            .ok_or_else(|| MemError::NotFound {
                entity: "memory",
                id: id.clone(),
            })?;
        Ok(rec)
    }

    /// Stable event identity for a project. Useful to a host that must cancel a
    /// source event later (late worker/unknown external outcome).
    pub fn event_uid_for(&self, project_key: &str, event_id: &str) -> Result<String> {
        let project = self.get_project_by_key(project_key)?;
        Ok(hash_event_uid(&project.id, event_id))
    }

    /// Create a memory whose evidential support is another memory. It becomes
    /// ineligible if the support is retracted/revisioned; an independent active
    /// memory remains eligible.
    pub fn remember_derived(
        &mut self,
        source_id: &str,
        req: &RememberRequest,
    ) -> Result<MemoryRecord> {
        let source = self.load_record(source_id)?;
        if source.status != "active" {
            return Err(MemError::Invalid(format!(
                "source memory is {}",
                source.status
            )));
        }
        let project = self.resolve_project(&req.project)?;
        if source.project_id.as_deref() != Some(project.id.as_str()) {
            return Err(MemError::Invalid(
                "source memory belongs to a different project".into(),
            ));
        }
        let scope = parse_scope(&req.scope);
        let kind = parse_kind(&req.kind);
        let source_event_id = if req.source_event_id.trim().is_empty() {
            format!("derived-{}", new_id("event"))
        } else {
            clean_text(&req.source_event_id, 300)
        };
        let source_uid = hash_event_uid(&project.id, &source_event_id);
        let m = NewMemory {
            project_id: if scope == Scope::Global {
                None
            } else {
                Some(project.id.clone())
            },
            project_key: project.key.clone(),
            scope,
            kind,
            title: req.title.clone(),
            body: req.text.clone(),
            conditions: req.conditions.clone(),
            tags: req.tags.clone(),
            source_kind: "derived".into(),
            source_event_id,
            source_event_uid: source_uid.clone(),
            evidence: parse_evidence(&req.evidence),
            allow_revive: true,
            revive_salt: source_uid,
            ..Default::default()
        };
        let src_rev = source.revision;
        let source_id = source.id.clone();
        let now = now_ms();
        let new_id = self.write_tx(move |tx| {
            let out = insert_memory_tx(tx, &m, now)?;
            let id = out
                .id
                .ok_or_else(|| MemError::Skipped(out.skipped.unwrap_or_else(|| "not inserted".into())))?;
            tx.execute(
                "INSERT OR REPLACE INTO memory_edges(from_id,to_id,relation,source_revision,created_at) \
                 VALUES(?1,?2,'derived_from',?3,?4)",
                params![id, source_id, src_rev, now],
            )?;
            Ok(id)
        })?;
        self.load_record(&new_id)
    }

    pub fn correct(
        &mut self,
        id: &str,
        expected_revision: i64,
        text: &str,
        source_event_id: &str,
    ) -> Result<String> {        let old = self.load_record(id)?;
        let source = if source_event_id.trim().is_empty() {
            format!("correction-{}", new_id("event"))
        } else {
            clean_text(source_event_id, 300)
        };
        let uid = hash_event_uid(
            &old.project_id.clone().unwrap_or_else(|| "global".into()),
            &source,
        );
        let now = now_ms();
        let id_owned = id.to_string();
        let text = text.to_string();
        self.write_tx(move |tx| {
            let old = load_memory_tx(tx, &id_owned)?;
            let new_id = correct_tx(tx, &old, &text, &uid, Some(expected_revision), now)?;
            Ok(new_id)
        })
    }

    pub fn retract(&mut self, id: &str, expected_revision: i64, reason: &str) -> Result<i64> {
        let id = id.to_string();
        let reason = clean_text(reason, 600);
        let now = now_ms();
        self.write_tx(move |tx| {
            let old = load_memory_tx(tx, &id)?;
            crate::retract_tx(tx, &old.id, Some(expected_revision), &reason, now)
        })
    }

    pub fn forget(&mut self, id: &str, reason: &str) -> Result<ForgetReport> {
        let record = self.load_record(id).optional_missing()?;
        let tombstoned = self.tombstone(id)?;
        if record.is_none() {
            if let Some(epoch) = tombstoned {
                return Ok(ForgetReport {
                    id: id.to_string(),
                    tombstone_epoch: epoch,
                    db_deleted: false,
                    engine_physical_commit: false,
                    note: "already forgotten; tombstone retained".into(),
                    ..Default::default()
                });
            }
            return Err(MemError::NotFound {
                entity: "memory",
                id: id.to_string(),
            });
        }
        let reason = clean_text(reason, 600);
        let epoch = self.guard_tombstone(id, &reason)?;
        if let Err(e) = self.failpoint("forget_after_guard") {
            return Err(MemError::Invalid(format!(
                "forget guard committed (epoch {epoch}) but row deletion was not attempted: {e}"
            )));
        }
        let source_uid = self
            .load_record(id)
            .map(|r| {
                // The public record does not expose the uid; read it directly.
                self.conn
                    .query_row(
                        "SELECT source_event_uid FROM memories WHERE id=?1",
                        [&r.id],
                        |row| row.get::<_, String>(0),
                    )
                    .unwrap_or_default()
            })
            .unwrap_or_default();

        let dependents: Vec<String> = {
            let mut stmt = self.conn.prepare(
                "SELECT from_id FROM memory_edges WHERE to_id=?1 AND relation='derived_from'",
            )?;
            stmt.query_map([id], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let id_owned = id.to_string();
        let now = now_ms();
        let fail_after_delete = self.failpoint.as_deref() == Some("forget_after_delete");
        let deleted = self.write_tx(move |tx| {
            // Raw turn/event text is part of the controlled store. If it is the
            // source of the forgotten memory, scrub it in the same transaction so
            // a canary cannot survive in events or turns.prompt.
            if !source_uid.is_empty() {
                scrub_source_text_tx(tx, &source_uid)?;
            }
            // A dependent that loses its only recorded support must not become
            // eligible merely because the edge is removed by cascade.
            stale_dependents_tx(tx, &id_owned, now)?;
            let changed = tx.execute(
                "DELETE FROM memories WHERE id=?1",
                [&id_owned],
            )?;
            if fail_after_delete {
                return Err(MemError::Invalid("injected failure: forget_after_delete".into()));
            }
            if changed != 1 {
                return Err(MemError::Conflict {
                    entity: "memory",
                    id: id_owned.clone(),
                    expected: 1,
                    found: None,
                });
            }
            Ok(())
        });
        if let Err(e) = deleted {
            // The guard entry is already committed. A failed physical delete leaves
            // an over-retentive row that every reader excludes.
            return Err(MemError::Invalid(format!(
                "forget guard committed (epoch {epoch}) but row deletion failed: {e}"
            )));
        }
        let _ = now;

        // Checkpoint after the SQL transaction. Busy is reported, not called
        // physical completion.
        let (busy, log_frames, _ckpt) = checkpoint_truncate(&self.conn)?;
        let wal_bytes_after = file_len(&self.db_path.with_extension("db-wal"));
        let snapshots = self.delete_registered_snapshots(id)?;

        Ok(ForgetReport {
            id: id.to_string(),
            tombstone_epoch: epoch,
            db_deleted: true,
            dependents_stale: dependents,
            snapshots_deleted: snapshots.0,
            snapshots_missing: snapshots.1,
            checkpoint_busy: busy != 0,
            checkpoint_remaining_frames: log_frames,
            wal_bytes_after,
            engine_physical_commit: busy == 0 && wal_bytes_after == 0,
            note: "Commit, checkpoint, snapshots and FTS secure-delete are distinct facts. \
                   Context already handed to an external CLI cannot be recalled by this store."
                .into(),
        })
    }

    pub fn forget_event(&mut self, event_uid: &str, reason: &str) -> Result<()> {
        if event_uid.trim().is_empty() {
            return Err(MemError::Invalid("event uid is empty".into()));
        }
        self.guard_event(event_uid, reason)?;
        let uid = event_uid.to_string();
        let reason = clean_text(reason, 600);
        let now = now_ms();
        self.write_tx(move |tx| {
            tx.execute(
                "UPDATE events SET status='forgotten', content='' WHERE uid=?1",
                [&uid],
            )?;
            let ids: Vec<String> = {
                let mut stmt =
                    tx.prepare("SELECT id FROM memories WHERE source_event_uid=?1 AND status='active'")?;
                stmt.query_map([&uid], |r| r.get(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?
            };
            for id in ids {
                crate::retract_tx(tx, &id, None, &reason, now)?;
            }
            Ok(())
        })
    }

    pub fn restore_stale(&mut self, id: &str) -> Result<()> {
        let id = id.to_string();
        let now = now_ms();
        self.write_tx(move |tx| {
            let changed = tx.execute(
                "UPDATE memories SET status='active', revision=revision+1, updated_at=?1 \
                 WHERE id=?2 AND status='stale'",
                params![now, id],
            )?;
            if changed != 1 {
                return Err(MemError::Conflict {
                    entity: "memory",
                    id: id.clone(),
                    expected: 1,
                    found: None,
                });
            }
            Ok(())
        })
    }

    // ------------------------------------------------------------------
    // Status / verification / housekeeping
    // ------------------------------------------------------------------

    pub fn status(&self) -> Result<StatusReport> {
        let engine = schema::engine_info(&self.conn)?;
        let one = |sql: &str| -> Result<i64> {
            Ok(self.conn.query_row(sql, [], |r| r.get(0))?)
        };
        let guard_epoch: i64 = self.conn.query_row(
            "SELECT CAST(value AS INTEGER) FROM guard.meta WHERE key='epoch'",
            [],
            |r| r.get(0),
        )?;
        let tombstones: i64 = self
            .conn
            .query_row("SELECT count(*) FROM guard.tombstones", [], |r| r.get(0))?;
        let last: Option<String> = self
            .conn
            .query_row("SELECT value FROM meta WHERE key='last_housekeeping'", [], |r| r.get(0))
            .optional()?;
        Ok(StatusReport {
            schema_version: schema::schema_version(&self.conn)?,
            engine,
            projects: one("SELECT count(*) FROM projects")?,
            memories_active: one("SELECT count(*) FROM memories WHERE status='active'")?,
            memories_total: one("SELECT count(*) FROM memories")?,
            events: one("SELECT count(*) FROM events")?,
            turns: one("SELECT count(*) FROM turns")?,
            snapshots_registered: one("SELECT count(*) FROM snapshots WHERE state='registered'")?,
            guard_epoch,
            tombstones,
            db_bytes: file_len(&self.db_path),
            wal_bytes: file_len(&self.db_path.with_extension("db-wal")),
            shm_bytes: file_len(&self.db_path.with_extension("db-shm")),
            last_housekeeping: last.and_then(|s| s.parse().ok()),
        })
    }

    pub fn verify(&self) -> Result<VerifyReport> {
        verify_conn(&self.conn)
    }

    /// Checkpoint the WAL after the caller's transaction. Returns (busy, frames,
    /// checkpointed). Busy is a real remaining condition, not a physical deletion.
    pub fn checkpoint(&self) -> Result<(i64, i64, i64)> {
        checkpoint_truncate(&self.conn)
    }

    pub fn repair_fts(&self) -> Result<()> {
        self.conn
            .execute("INSERT INTO memory_fts(memory_fts) VALUES('rebuild')", [])?;
        let v = verify_conn(&self.conn)?;
        if !v.ok {
            return Err(MemError::Verify(format!(
                "FTS rebuild did not verify: {} / {}",
                v.integrity, v.fts_integrity
            )));
        }
        Ok(())
    }

    /// Bounded automatic housekeeping, at most once per six hours. Called on
    /// normal open; an error is diagnostic and must not stop ordinary work.
    pub fn run_housekeeping_if_due(&mut self) -> Result<bool> {
        let last: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM meta WHERE key='last_housekeeping'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        let now = now_ms();
        if let Some(v) = last.and_then(|s| s.parse::<i64>().ok()) {
            if now.saturating_sub(v) < 6 * 60 * 60 * 1000 {
                return Ok(false);
            }
        }
        self.housekeeping()?;
        Ok(true)
    }

    pub fn housekeeping(&mut self) -> Result<HousekeepingReport> {        let now = now_ms();
        let mut report = HousekeepingReport {
            ran_at: now,
            ..Default::default()
        };
        let events = self.conn.execute(
            "UPDATE events SET content='', status='forgotten' \
             WHERE rowid IN (SELECT rowid FROM events WHERE status='active' \
               AND expires_at IS NOT NULL AND expires_at < ?1 LIMIT 500)",
            [now],
        )? as u64;
        report.events_pruned = events;
        let turns = self.conn.execute(
            "UPDATE turns SET state='unknown', outcome='unknown', revision=revision+1 \
             WHERE rowid IN (SELECT rowid FROM turns WHERE state IN ('prepared','delivered') \
               AND created_at < ?1 LIMIT 100)",
            [now - crate::TURN_ABANDON_MS],
        )? as u64;
        report.turns_abandoned = turns;
        let wal = file_len(&self.db_path.with_extension("db-wal"));
        let (busy, frames, _) = if wal > 8 * 1024 * 1024 {
            checkpoint_truncate(&self.conn)?
        } else {
            self.conn
                .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?))
                })?
        };
        report.wal_busy = busy != 0;
        report.wal_frames = frames;
        let v = verify_conn(&self.conn)?;
        if !v.ok {
            self.conn
                .execute("INSERT INTO memory_fts(memory_fts) VALUES('rebuild')", [])?;
            report.fts_rebuilt = true;
        }
        self.conn.execute(
            "INSERT INTO meta(key,value) VALUES('last_housekeeping',?1) \
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [now],
        )?;
        Ok(report)
    }

    /// Same eligibility rules as recall, for readers/exports. Deliberately no FTS
    /// rank here: authority/scope/status are checked before any ranking.
    pub fn eligible(&self, project_key: &str, global_allowed: bool) -> Result<Vec<MemoryRecord>> {
        let project = self.get_project_by_key(project_key)?;
        let mut stmt = self.conn.prepare(
            "SELECT m.id,m.revision,m.status,m.scope,m.kind,m.evidence,m.title,m.body,\
             m.conditions,m.tags,m.project_id,m.source_kind,m.source_event_id,m.supersedes_id,\
             m.created_at,m.updated_at FROM memories m \
             WHERE m.status='active' \
               AND (m.valid_until IS NULL OR m.valid_until > ?1) \
               AND ((m.scope='global' AND ?2=1) OR (m.scope='project' AND m.project_id=?3)) \
               AND NOT EXISTS (SELECT 1 FROM guard.tombstones t WHERE t.memory_id=m.id) \
               AND NOT EXISTS (SELECT 1 FROM memory_edges e JOIN memories s ON s.id=e.to_id \
                    WHERE e.from_id=m.id AND e.relation='derived_from' \
                      AND (s.status!='active' OR s.revision!=e.source_revision)) \
             ORDER BY m.id",
        )?;
        let rows = stmt.query_map(
            params![now_ms(), if global_allowed { 1i64 } else { 0i64 }, project.id],
            row_to_record,
        )?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    // ------------------------------------------------------------------
    // Guard and snapshots
    // ------------------------------------------------------------------

    fn tombstone(&self, id: &str) -> Result<Option<i64>> {
        Ok(self
            .conn
            .query_row(
                "SELECT epoch FROM guard.tombstones WHERE memory_id=?1",
                [id],
                |r| r.get(0),
            )
            .optional()?)
    }

    fn guard_tombstone(&self, id: &str, reason: &str) -> Result<i64> {
        let mut conn = open_guard(&self.guard_path)?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let current: i64 = tx.query_row(
            "SELECT CAST(value AS INTEGER) FROM meta WHERE key='epoch'",
            [],
            |r| r.get(0),
        )?;
        let epoch = current + 1;
        tx.execute("UPDATE meta SET value=?1 WHERE key='epoch'", [epoch])?;
        tx.execute(
            "INSERT INTO tombstones(memory_id,epoch,at,reason) VALUES(?1,?2,?3,?4) \
             ON CONFLICT(memory_id) DO UPDATE SET epoch=excluded.epoch, at=excluded.at,\
             reason=excluded.reason",
            params![id, epoch, now_ms(), reason],
        )?;
        tx.commit()?;
        Ok(epoch)
    }

    fn guard_event(&self, uid: &str, reason: &str) -> Result<i64> {
        let mut conn = open_guard(&self.guard_path)?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let current: i64 = tx.query_row(
            "SELECT CAST(value AS INTEGER) FROM meta WHERE key='epoch'",
            [],
            |r| r.get(0),
        )?;
        let epoch = current + 1;
        tx.execute("UPDATE meta SET value=?1 WHERE key='epoch'", [epoch])?;
        tx.execute(
            "INSERT INTO event_cancellations(event_uid,epoch,at,reason) VALUES(?1,?2,?3,?4) \
             ON CONFLICT(event_uid) DO UPDATE SET epoch=excluded.epoch, at=excluded.at,\
             reason=excluded.reason",
            params![uid, epoch, now_ms(), clean_text(reason, 600)],
        )?;
        tx.commit()?;
        Ok(epoch)
    }

    fn delete_registered_snapshots(
        &mut self,
        memory_id: &str,
    ) -> Result<(Vec<String>, Vec<String>)> {
        let mut stmt = self.conn.prepare(
            "SELECT id, path FROM snapshots WHERE state='registered' ORDER BY path",
        )?;
        let rows: Vec<(String, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        let mut deleted = Vec::new();
        let mut missing = Vec::new();
        for (sid, path) in rows {
            let p = Path::new(&path);
            if !p.exists() {
                missing.push(path.clone());
                self.conn.execute(
                    "UPDATE snapshots SET state='missing' WHERE id=?1",
                    [&sid],
                )?;
                continue;
            }
            // Localize the effect: only a registered snapshot that actually
            // contains this memory row is a dependent copy. An unrelated snapshot
            // is preserved. If the copy cannot be inspected, it is marked tainted
            // and is not used for restore claims.
            let contains = match Connection::open_with_flags(
                p,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            ) {
                Ok(c) => match c
                    .query_row("SELECT 1 FROM memories WHERE id=?1", [memory_id], |r| {
                        r.get::<_, i64>(0)
                    })
                    .optional()
                {
                    Ok(v) => v.is_some(),
                    Err(e) => {
                        self.conn.execute(
                            "UPDATE snapshots SET state='tainted', note=?1 WHERE id=?2",
                            params![format!("inspect failed: {e}"), sid],
                        )?;
                        continue;
                    }
                },
                Err(e) => {
                    self.conn.execute(
                        "UPDATE snapshots SET state='tainted', note=?1 WHERE id=?2",
                        params![format!("open failed: {e}"), sid],
                    )?;
                    continue;
                }
            };
            if !contains {
                continue;
            }
            match secure_delete_file(p) {
                Ok(()) => {
                    deleted.push(path.clone());
                    self.conn.execute(
                        "UPDATE snapshots SET state='deleted' WHERE id=?1",
                        [&sid],
                    )?;
                }
                Err(e) => {
                    // Do not pretend the copy is gone. It is excluded from restore.
                    self.conn.execute(
                        "UPDATE snapshots SET state='tainted', note=?1 WHERE id=?2",
                        params![format!("delete failed: {e}"), sid],
                    )?;
                }
            }
        }
        Ok((deleted, missing))
    }

    fn load_record(&self, id: &str) -> Result<MemoryRecord> {
        self.conn
            .query_row(
                "SELECT id,revision,status,scope,kind,evidence,title,body,conditions,tags,\
                 project_id,source_kind,source_event_id,supersedes_id,created_at,updated_at \
                 FROM memories WHERE id=?1",
                [id],
                row_to_record,
            )
            .optional()?
            .ok_or_else(|| MemError::NotFound {
                entity: "memory",
                id: id.to_string(),
            })
    }
}

fn row_to_record(r: &rusqlite::Row<'_>) -> rusqlite::Result<MemoryRecord> {
    Ok(MemoryRecord {
        id: r.get(0)?,
        revision: r.get(1)?,
        status: r.get(2)?,
        scope: r.get(3)?,
        kind: r.get(4)?,
        evidence: r.get(5)?,
        title: r.get(6)?,
        body: r.get(7)?,
        conditions: r.get(8)?,
        tags: r.get(9)?,
        project_id: r.get(10)?,
        source_kind: r.get(11)?,
        source_event_id: r.get(12)?,
        supersedes_id: r.get(13)?,
        created_at: r.get(14)?,
        updated_at: r.get(15)?,
    })
}

trait OptionalMissing<T> {
    fn optional_missing(self) -> Result<Option<T>>;
}
impl<T> OptionalMissing<T> for Result<T> {
    fn optional_missing(self) -> Result<Option<T>> {
        match self {
            Ok(v) => Ok(Some(v)),
            Err(MemError::NotFound { .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

fn scrub_source_text_tx(tx: &rusqlite::Transaction<'_>, source_uid: &str) -> Result<()> {
    let turn_id: Option<String> = tx
        .query_row(
            "SELECT turn_id FROM events WHERE uid=?1",
            [source_uid],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    if let Some(turn_id) = turn_id {
        tx.execute(
            "UPDATE events SET content='', status='forgotten' WHERE turn_id=?1",
            [&turn_id],
        )?;
        tx.execute("UPDATE turns SET prompt='' WHERE id=?1", [&turn_id])?;
    }
    tx.execute(
        "UPDATE events SET content='', status='forgotten' WHERE uid=?1",
        [source_uid],
    )?;
    Ok(())
}

fn open_guard(path: &Path) -> Result<Connection> {    schema::init_guard(path)?;
    let conn = Connection::open(path)?;
    conn.busy_timeout(std::time::Duration::from_millis(5000))?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA secure_delete=1;",
    )?;
    Ok(conn)
}

fn checkpoint_truncate(conn: &Connection) -> Result<(i64, i64, i64)> {
    let mut stmt = conn.prepare("PRAGMA wal_checkpoint(TRUNCATE)")?;
    let row = stmt.query_row([], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?))
    })?;
    Ok(row)
}

fn file_len(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

pub fn secure_delete_file(path: &Path) -> Result<()> {
    let mut f = std::fs::OpenOptions::new().write(true).open(path)?;
    let len = f.metadata()?.len();
    let mut left = len;
    let zeros = [0u8; 64 * 1024];
    f.seek(SeekFrom::Start(0))?;
    while left > 0 {
        let n = left.min(zeros.len() as u64) as usize;
        f.write_all(&zeros[..n])?;
        left -= n as u64;
    }
    f.flush()?;
    f.sync_all()?;
    drop(f);
    std::fs::remove_file(path)?;
    Ok(())
}

fn verify_conn(conn: &Connection) -> Result<VerifyReport> {
    let integrity: String = conn.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
    let mut fk = Vec::new();
    {
        let mut stmt = conn.prepare("PRAGMA foreign_key_check")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let table: String = row.get(0)?;
            let rowid: i64 = row.get(1)?;
            let parent: String = row.get(2)?;
            let fkid: i64 = row.get(3)?;
            fk.push(format!("{table}#{rowid} -> {parent} (fk {fkid})"));
        }
    }
    let fts = match conn.execute(
        "INSERT INTO memory_fts(memory_fts, rank) VALUES('integrity-check', 1)",
        [],
    ) {
        Ok(_) => "ok".to_string(),
        Err(e) => format!("error: {e}"),
    };
    let version = schema::schema_version(conn)?;
    Ok(VerifyReport {
        ok: integrity == "ok" && fk.is_empty() && fts == "ok",
        integrity,
        foreign_key_errors: fk,
        fts_integrity: fts,
        schema_version: version,
        checked_at: now_ms(),
    })
}

pub fn verify_path(path: &Path) -> Result<VerifyReport> {
    let conn = Connection::open(path)?;
    conn.busy_timeout(std::time::Duration::from_millis(5000))?;
    verify_conn(&conn)
}

/// Diagnostic helper for the NTFS canary: returns whether a byte marker is still
/// present in a controlled file. It does not prove deletion by itself.
pub fn contains_bytes(path: &Path, needle: &[u8]) -> Result<bool> {
    if !path.exists() {
        return Ok(false);
    }
    let bytes = std::fs::read(path)?;
    Ok(bytes.windows(needle.len()).any(|w| w == needle))
}

/// Remove one controlled file that is not part of the memory store (e.g. an
/// explicitly named temporary). Never scans directories.
pub fn remove_controlled_file(path: &Path) -> Result<()> {
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

// Keep these names used by the library; they are part of the provenance helpers.
#[allow(dead_code)]
fn _unused(_: &TurnState, _: &str, _: &str) {
    let _ = memory_identity;
    let _ = redact_secrets;
    let _ = stale_dependents_tx;
}
