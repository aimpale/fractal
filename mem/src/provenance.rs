//! A basis is a conjunction; recorded bases are alternatives. All inherited
//! roots/revisions are flattened at creation, so readers need no graph traversal.
//! Only an explicit trusted observation/derivation can add an alternative basis.
use crate::{MemError, Result, now_ms, sha256_hex};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

pub(crate) const BASIS_VALID: &str = r#"
 NOT EXISTS (SELECT 1 FROM basis_events be JOIN guard.event_cancellations c
   ON c.event_uid=be.event_uid WHERE be.memory_id=b.memory_id AND be.basis_id=b.basis_id)
 AND NOT EXISTS (SELECT 1 FROM basis_memories bm LEFT JOIN memories s ON s.id=bm.source_id
   WHERE bm.memory_id=b.memory_id AND bm.basis_id=b.basis_id
     AND (s.id IS NULL OR s.status!='active' OR s.revision!=bm.source_revision
       OR EXISTS (SELECT 1 FROM guard.tombstones t WHERE t.memory_id=bm.source_id)))
"#;

pub(crate) fn valid_memory(alias: &str) -> String {
    format!("NOT EXISTS (SELECT 1 FROM guard.tombstones t WHERE t.memory_id={alias}.id) \
        AND EXISTS (SELECT 1 FROM memory_bases b WHERE b.memory_id={alias}.id AND {BASIS_VALID})")
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Basis {
    pub events: Vec<String>,
    pub memories: Vec<(String, i64)>,
}

impl Basis {
    pub fn event(uid: &str) -> Self {
        Self { events: vec![uid.to_string()], memories: Vec::new() }
    }

    fn canonicalize(&mut self) {
        self.events.sort();
        self.events.dedup();
        self.memories.sort();
        self.memories.dedup();
    }

    pub fn valid(&self, conn: &Connection) -> Result<bool> {
        if self.events.is_empty() || self.events.iter().any(|e| e.is_empty()) {
            return Ok(false);
        }
        for uid in &self.events {
            if conn.query_row("SELECT 1 FROM guard.event_cancellations WHERE event_uid=?1", [uid], |r| r.get::<_, i64>(0)).optional()?.is_some() {
                return Ok(false);
            }
        }
        for (id, revision) in &self.memories {
            let ok: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM memories m WHERE id=?1 AND revision=?2 AND status='active' \
                 AND NOT EXISTS(SELECT 1 FROM guard.tombstones t WHERE t.memory_id=m.id))",
                params![id, revision], |r| r.get(0))?;
            if !ok { return Ok(false); }
        }
        Ok(true)
    }
}

pub(crate) fn register(tx: &Transaction<'_>, id: &str, bases: &[Basis]) -> Result<()> {
    for basis in bases {
        let mut basis = basis.clone();
        basis.canonicalize();
        if basis.memories.iter().any(|(source,_)| source == id) {
            return Err(MemError::Invalid("a derivation cannot support itself".into()));
        }
        if !basis.valid(tx)? {
            return Err(MemError::Skipped("basis contains a revoked or unavailable root".into()));
        }
        let key = sha256_hex(serde_json::to_string(&(&basis.events, &basis.memories))?.as_bytes());
        tx.execute("INSERT OR IGNORE INTO memory_bases(memory_id,basis_id,created_at) VALUES(?1,?2,?3)", params![id,key,now_ms()])?;
        for uid in &basis.events {
            tx.execute("INSERT OR IGNORE INTO basis_events(memory_id,basis_id,event_uid) VALUES(?1,?2,?3)", params![id,key,uid])?;
        }
        for (source, rev) in &basis.memories {
            tx.execute("INSERT OR IGNORE INTO basis_memories(memory_id,basis_id,source_id,source_revision) VALUES(?1,?2,?3,?4)", params![id,key,source,rev])?;
        }
    }
    Ok(())
}

pub(crate) fn from_memory(conn: &Connection, id: &str) -> Result<Vec<Basis>> {
    let revision: i64 = conn.query_row(&format!("SELECT revision FROM memories m WHERE m.id=?1 AND m.status='active' AND {}", valid_memory("m")), [id], |r| r.get(0)).optional()?
        .ok_or_else(|| MemError::Skipped("source memory has no valid basis".into()))?;
    let keys: Vec<String> = conn.prepare(&format!("SELECT basis_id FROM memory_bases b WHERE memory_id=?1 AND {BASIS_VALID}"))?
        .query_map([id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    let mut bases = Vec::new();
    for key in keys {
        let events = conn.prepare("SELECT event_uid FROM basis_events WHERE memory_id=?1 AND basis_id=?2 ORDER BY event_uid")?
            .query_map(params![id,key], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        let mut memories: Vec<(String,i64)> = conn.prepare("SELECT source_id,source_revision FROM basis_memories WHERE memory_id=?1 AND basis_id=?2 ORDER BY source_id")?
            .query_map(params![id,key], |r| Ok((r.get(0)?,r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        memories.push((id.to_string(),revision));
        bases.push(Basis {events,memories});
    }
    Ok(bases)
}

pub(crate) fn roots(conn: &Connection, id: &str) -> Result<Vec<String>> {
    Ok(conn.prepare("SELECT event_uid FROM memory_occurrences WHERE memory_id=?1 \
        UNION SELECT source_event_uid FROM memories WHERE id=?1 AND source_event_uid!=''")?
        .query_map([id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn record_occurrences(tx: &Transaction<'_>, id: &str, bases: &[Basis], source_uid: &str, include_basis: bool) -> Result<()> {
    // Supporting evidence is not itself a copy of a later derived assertion.
    // Forgetting that assertion must not revoke its independent ancestors.
    for uid in bases.iter().filter(|_| include_basis).flat_map(|b| b.events.iter()).map(String::as_str).chain(std::iter::once(source_uid)).filter(|s| !s.is_empty()) {
        tx.execute("INSERT OR IGNORE INTO memory_occurrences(memory_id,event_uid) VALUES(?1,?2)", params![id,uid])?;
    }
    Ok(())
}

pub(crate) fn guard_lost_condition() -> String {
    format!("\
        EXISTS(SELECT 1 FROM guard.tombstones t WHERE t.memory_id=m.id) \
        OR (NOT ({}) AND (\
          EXISTS(SELECT 1 FROM basis_events be JOIN guard.event_cancellations c ON c.event_uid=be.event_uid WHERE be.memory_id=m.id) \
          OR EXISTS(SELECT 1 FROM basis_memories bm JOIN guard.tombstones t ON t.memory_id=bm.source_id WHERE bm.memory_id=m.id)))", valid_memory("m"))
}

pub(crate) fn lost_to_guard(conn: &Connection) -> Result<Vec<String>> {
    let sql = format!("SELECT m.id FROM memories m WHERE {}",guard_lost_condition());
    Ok(conn.prepare(&sql)?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn unsealed_roots(conn: &Connection) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for id in lost_to_guard(conn)? {
        for uid in roots(conn, &id)? {
            let revoked: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM guard.event_cancellations WHERE event_uid=?1)", [&uid], |r| r.get(0))?;
            if !revoked { out.push(uid); }
        }
    }
    out.sort(); out.dedup();
    Ok(out)
}

/// Physical sanitization uses recorded dependencies, never text similarity.
/// Keep empty stale metadata for diagnostics; remove the forgotten row itself.
pub(crate) fn sanitize(tx: &Transaction<'_>) -> Result<Vec<String>> {
    let cancelled: Vec<String> = tx.prepare("SELECT event_uid FROM guard.event_cancellations")?
        .query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    for uid in cancelled { crate::lifecycle::scrub_source_text_tx(tx, &uid)?; }
    // Flattened source revisions make even deep dependents invalid immediately.
    let ids = lost_to_guard(tx)?;
    for id in &ids {
        for uid in roots(tx, id)? { crate::lifecycle::scrub_source_text_tx(tx, &uid)?; }
        // A delivered context can have an assistant echo in another turn.
        tx.execute("UPDATE events SET content='',status='forgotten' WHERE turn_id IN \
            (SELECT turn_id FROM delivery_items WHERE memory_id=?1)", [id])?;
        tx.execute("UPDATE turns SET prompt='',outcome_evidence='',context_hash=NULL,capture_suppressed=1 WHERE id IN \
            (SELECT turn_id FROM delivery_items WHERE memory_id=?1)", [id])?;
        tx.execute("UPDATE memories SET title='',body='',conditions='',tags='',search_text='',dedup_text='',retracted_reason=NULL,\
            status=CASE WHEN status='active' THEN 'stale' ELSE status END, \
            revision=revision+CASE WHEN status='active' THEN 1 ELSE 0 END,updated_at=?2 WHERE id=?1", params![id,now_ms()])?;
        tx.execute("UPDATE delivery_items SET application_evidence='', applied=0, useful=NULL WHERE memory_id=?1", [id])?;
    }
    tx.execute("DELETE FROM memories WHERE id IN (SELECT memory_id FROM guard.tombstones)", [])?;
    Ok(ids)
}
