//! SQLite projection store.
//!
//! A snapshot is inserted only after scanning, parsing and a second byte check
//! complete. `build_gen` is allocated before reading, so a later-starting builder
//! wins even if it finishes later; an older builder cannot overwrite an accepted
//! newer snapshot. The query path opens the database read-only.

use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};

use crate::model::{
    now_ms, Envelope, SnapshotData, SnapshotManifest, SnapshotView, INDEX_SCHEMA,
};

pub const DB_FILE: &str = "index.db";

#[derive(Debug)]
pub enum StoreError {
    NoIndex(String),
    Corrupt(String),
    SchemaMismatch(String),
    Io(String),
    Sql(String),
}

impl StoreError {
    pub fn code(&self) -> &'static str {
        match self {
            StoreError::NoIndex(_) => "NO_INDEX",
            StoreError::Corrupt(_) => "INDEX_CORRUPT",
            StoreError::SchemaMismatch(_) => "SCHEMA_MISMATCH",
            StoreError::Io(_) => "IO_ERROR",
            StoreError::Sql(_) => "DB_ERROR",
        }
    }

    pub fn message(&self) -> &str {
        match self {
            StoreError::NoIndex(m)
            | StoreError::Corrupt(m)
            | StoreError::SchemaMismatch(m)
            | StoreError::Io(m)
            | StoreError::Sql(m) => m,
        }
    }
}

pub fn db_path(data_dir: &Path) -> PathBuf {
    data_dir.join(DB_FILE)
}

pub fn ensure_data_dir(data_dir: &Path) -> Result<(), StoreError> {
    fs::create_dir_all(data_dir)
        .map_err(|e| StoreError::Io(format!("cannot create data directory: {e}")))
}

fn configure(conn: &Connection) -> Result<(), StoreError> {
    conn.busy_timeout(std::time::Duration::from_millis(5_000))
        .map_err(|e| StoreError::Sql(e.to_string()))?;
    conn.pragma_update(None, "journal_mode", "WAL")
        .map_err(|e| StoreError::Sql(e.to_string()))?;
    conn.pragma_update(None, "synchronous", "FULL")
        .map_err(|e| StoreError::Sql(e.to_string()))?;
    conn.pragma_update(None, "foreign_keys", "ON")
        .map_err(|e| StoreError::Sql(e.to_string()))?;
    Ok(())
}

fn init_schema(conn: &Connection) -> Result<(), StoreError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS meta (
            key TEXT PRIMARY KEY NOT NULL,
            value TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS snapshots (
            gen INTEGER PRIMARY KEY NOT NULL,
            build_gen INTEGER NOT NULL UNIQUE,
            snapshot_key TEXT NOT NULL,
            root_key TEXT NOT NULL,
            created_at_ms INTEGER NOT NULL,
            manifest_json TEXT NOT NULL,
            data_json TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS snapshots_key ON snapshots(snapshot_key);",
    )
    .map_err(|e| StoreError::Sql(format!("cannot create schema: {e}")))?;
    let current: Option<String> = conn
        .query_row("SELECT value FROM meta WHERE key='schema'", [], |r| r.get(0))
        .optional()
        .map_err(|e| StoreError::Sql(e.to_string()))?;
    match current.as_deref() {
        None => {
            conn.execute(
                "INSERT INTO meta(key,value) VALUES('schema',?1)",
                params![INDEX_SCHEMA.to_string()],
            )
            .map_err(|e| StoreError::Sql(e.to_string()))?;
            conn.execute(
                "INSERT OR IGNORE INTO meta(key,value) VALUES('next_build_gen','1')",
                [],
            )
            .map_err(|e| StoreError::Sql(e.to_string()))?;
        }
        Some(v) if v.parse::<u32>().ok() == Some(INDEX_SCHEMA) => {}
        Some(v) => {
            return Err(StoreError::SchemaMismatch(format!(
                "index schema {v} is not {INDEX_SCHEMA}"
            )));
        }
    }
    Ok(())
}

pub fn open_rw(data_dir: &Path) -> Result<Connection, StoreError> {
    ensure_data_dir(data_dir)?;
    let path = db_path(data_dir);
    let conn = Connection::open(&path)
        .map_err(|e| StoreError::Io(format!("cannot open {}: {e}", path.display())))?;
    configure(&conn)?;
    init_schema(&conn)?;
    Ok(conn)
}

pub fn open_ro(data_dir: &Path) -> Result<Connection, StoreError> {
    let path = db_path(data_dir);
    if !path.exists() {
        return Err(StoreError::NoIndex(format!(
            "no index at {}",
            path.display()
        )));
    }
    let conn = Connection::open_with_flags(
        &path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| StoreError::Io(format!("cannot open index read-only: {e}")))?;
    conn.busy_timeout(std::time::Duration::from_millis(5_000))
        .map_err(|e| StoreError::Sql(e.to_string()))?;
    conn.execute_batch("PRAGMA query_only=ON;")
        .map_err(|e| StoreError::Sql(e.to_string()))?;
    let schema: Option<String> = conn
        .query_row("SELECT value FROM meta WHERE key='schema'", [], |r| r.get(0))
        .optional()
        .map_err(|e| StoreError::Corrupt(format!("index metadata is unreadable: {e}")))?;
    match schema.as_deref() {
        Some(v) if v.parse::<u32>().ok() == Some(INDEX_SCHEMA) => {}
        Some(v) => {
            return Err(StoreError::SchemaMismatch(format!(
                "index schema {v} is not {INDEX_SCHEMA}"
            )));
        }
        None => {
            return Err(StoreError::Corrupt(
                "index has no schema marker".to_string(),
            ));
        }
    }
    Ok(conn)
}

/// Allocate a monotonic scan generation before reading. This is the fence that
/// rejects a late writer whose scan started before the accepted one.
pub fn allocate_build_gen(data_dir: &Path) -> Result<u64, StoreError> {
    let mut conn = open_rw(data_dir)?;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| StoreError::Sql(e.to_string()))?;
    let current: String = tx
        .query_row("SELECT value FROM meta WHERE key='next_build_gen'", [], |r| {
            r.get(0)
        })
        .map_err(|e| StoreError::Sql(e.to_string()))?;
    let snapshot_gen = current.parse::<u64>().unwrap_or(1);
    let next = snapshot_gen.saturating_add(1);
    tx.execute(
        "INSERT INTO meta(key,value) VALUES('next_build_gen',?1) \
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![next.to_string()],
    )
    .map_err(|e| StoreError::Sql(e.to_string()))?;
    tx.commit().map_err(|e| StoreError::Sql(e.to_string()))?;
    Ok(snapshot_gen)
}

#[derive(Clone, Debug)]
pub struct PublishOutcome {
    pub accepted: bool,
    pub superseded: bool,
    pub generation: u64,
    pub current_build_gen: u64,
    pub same_content: bool,
}

pub fn publish(
    data_dir: &Path,
    build_gen: u64,
    data: &SnapshotData,
) -> Result<PublishOutcome, StoreError> {
    let mut conn = open_rw(data_dir)?;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| StoreError::Sql(e.to_string()))?;
    let current: Option<(i64, i64, String)> = tx
        .query_row(
            "SELECT gen, build_gen, snapshot_key FROM snapshots ORDER BY gen DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(|e| StoreError::Sql(e.to_string()))?;
    let (cur_gen, cur_build, cur_key) = current.unwrap_or((0, 0, String::new()));
    if cur_gen > 0 && cur_key == data.manifest.scope_digest {
        tx.commit().map_err(|e| StoreError::Sql(e.to_string()))?;
        return Ok(PublishOutcome {
            accepted: true,
            superseded: false,
            generation: cur_gen as u64,
            current_build_gen: cur_build as u64,
            same_content: true,
        });
    }
    if build_gen <= cur_build as u64 {
        tx.rollback().ok();
        return Ok(PublishOutcome {
            accepted: false,
            superseded: true,
            generation: cur_gen as u64,
            current_build_gen: cur_build as u64,
            same_content: false,
        });
    }
    let snapshot_gen = cur_gen + 1;
    let manifest_json = serde_json::to_string(&data.manifest)
        .map_err(|e| StoreError::Sql(format!("manifest serialization failed: {e}")))?;
    let data_json = serde_json::to_string(data)
        .map_err(|e| StoreError::Sql(format!("snapshot serialization failed: {e}")))?;
    tx.execute(
        "INSERT INTO snapshots(gen,build_gen,snapshot_key,root_key,created_at_ms,manifest_json,data_json) \
         VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![
            snapshot_gen,
            build_gen as i64,
            data.manifest.scope_digest,
            data.manifest.root,
            data.manifest.created_at_ms as i64,
            manifest_json,
            data_json
        ],
    )
    .map_err(|e| StoreError::Sql(format!("cannot insert snapshot: {e}")))?;
    // Keep only the accepted generation; the projection is disposable and
    // contains no source text. Query freshness never needs an older snapshot.
    tx.execute(
        "DELETE FROM snapshots WHERE gen < ?1",
        params![snapshot_gen],
    )
    .map_err(|e| StoreError::Sql(e.to_string()))?;
    tx.execute(
        "INSERT INTO meta(key,value) VALUES('next_build_gen',?1) \
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![(build_gen.saturating_add(1)).to_string()],
    )
    .map_err(|e| StoreError::Sql(e.to_string()))?;
    tx.commit().map_err(|e| StoreError::Sql(e.to_string()))?;
    // The projection is disposable; reclaim pages left by old generations.
    // Failure here does not invalidate the just-committed accepted snapshot.
    let _ = conn.execute_batch("VACUUM;");
    Ok(PublishOutcome {
        accepted: true,
        superseded: false,
        generation: snapshot_gen as u64,
        current_build_gen: build_gen,
        same_content: false,
    })
}

#[derive(Clone, Debug)]
pub struct Latest {
    pub generation: u64,
    pub build_generation: u64,
    pub manifest: SnapshotManifest,
    pub data: SnapshotData,
    pub db_bytes: u64,
}

pub fn open_latest(data_dir: &Path) -> Result<Latest, StoreError> {
    let conn = open_ro(data_dir)?;
    let row: Option<(i64, i64, String)> = conn
        .query_row(
            "SELECT gen, build_gen, data_json FROM snapshots ORDER BY gen DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(|e| StoreError::Corrupt(format!("cannot query index: {e}")))?;
    let Some((snapshot_gen, build_gen, json)) = row else {
        return Err(StoreError::NoIndex("index has no published snapshot".to_string()));
    };
    let data: SnapshotData = serde_json::from_str(&json)
        .map_err(|e| StoreError::Corrupt(format!("snapshot JSON is damaged: {e}")))?;
    let db_bytes = fs::metadata(db_path(data_dir)).map(|m| m.len()).unwrap_or(0);
    Ok(Latest {
        generation: snapshot_gen as u64,
        build_generation: build_gen as u64,
        manifest: data.manifest.clone(),
        data,
        db_bytes,
    })
}

pub fn snapshot_view(
    latest: &Latest,
    status: &str,
    changed: crate::scan::ChangeSet,
    stale_reasons: Vec<String>,
    declared_scope: &str,
) -> SnapshotView {
    SnapshotView {
        schema: crate::model::SNAPSHOT_SCHEMA.to_string(),
        status: status.to_string(),
        generation: latest.generation,
        build_generation: latest.build_generation,
        root: latest.manifest.root.clone(),
        project_id: latest.manifest.project_id.clone(),
        policy_hash: latest.manifest.policy_hash.clone(),
        extractor: latest.manifest.extractor.clone(),
        index_schema: latest.manifest.index_schema,
        scope_digest: latest.manifest.scope_digest.clone(),
        files: latest.manifest.files.len(),
        created_at_ms: latest.manifest.created_at_ms,
        index_db_bytes: latest.db_bytes,
        changed_paths: changed.paths(),
        changed: crate::model::ChangedPaths {
            added: changed.added,
            removed: changed.removed,
            modified: changed.modified,
        },
        stale_reasons,
        declared_scope: declared_scope.to_string(),
    }
}

/// Attach an index failure to an envelope without losing the versioned shape.
pub fn envelope_store_error(env: &mut Envelope, err: &StoreError) {
    env.status = match err {
        StoreError::NoIndex(_) => "no_index",
        StoreError::SchemaMismatch(_) => "no_index",
        StoreError::Corrupt(_) => "partial",
        StoreError::Io(_) | StoreError::Sql(_) => "error",
    }
    .to_string();
    env.ok = matches!(
        err,
        StoreError::NoIndex(_) | StoreError::SchemaMismatch(_) | StoreError::Corrupt(_)
    );
    env.error = Some(crate::model::ErrorView {
        code: err.code().to_string(),
        message: err.message().to_string(),
        retryable: matches!(err, StoreError::Corrupt(_) | StoreError::Io(_)),
    });
}

pub fn now() -> u64 {
    now_ms()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Coverage, SnapshotManifest};

    fn sample(key: &str) -> SnapshotData {
        SnapshotData {
            manifest: SnapshotManifest {
                schema: "fgraph.snapshot.v1".into(),
                root: "c:/p".into(),
                project_id: "p".into(),
                policy_hash: "h".into(),
                extractor: "e".into(),
                index_schema: INDEX_SCHEMA,
                scope_digest: key.into(),
                created_at_ms: 1,
                ..Default::default()
            },
            coverage: Coverage::default(),
            ..Default::default()
        }
    }

    #[test]
    fn late_builder_is_superseded_and_accepted_snapshot_survives() {
        let dir = tempfile::tempdir().unwrap();
        let a = allocate_build_gen(dir.path()).unwrap();
        let b = allocate_build_gen(dir.path()).unwrap();
        let pb = publish(dir.path(), b, &sample("new")).unwrap();
        assert!(pb.accepted);
        let pa = publish(dir.path(), a, &sample("old")).unwrap();
        assert!(!pa.accepted && pa.superseded);
        let latest = open_latest(dir.path()).unwrap();
        assert_eq!(latest.manifest.scope_digest, "new");
    }

    #[test]
    fn identical_snapshot_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let a = allocate_build_gen(dir.path()).unwrap();
        assert!(publish(dir.path(), a, &sample("same")).unwrap().accepted);
        let b = allocate_build_gen(dir.path()).unwrap();
        let out = publish(dir.path(), b, &sample("same")).unwrap();
        assert!(out.accepted && out.same_content);
        assert_eq!(open_latest(dir.path()).unwrap().generation, 1);
    }

    #[test]
    fn missing_index_is_explicit() {
        let dir = tempfile::tempdir().unwrap();
        match open_latest(dir.path()) {
            Err(StoreError::NoIndex(_)) => {}
            other => panic!("expected NO_INDEX, got {other:?}"),
        }
    }
}
