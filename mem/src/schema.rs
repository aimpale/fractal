use crate::error::{MemError, Result};
use crate::model::{ENGINE_MIN_VERSION_NUMBER, EngineInfo, SCHEMA_VERSION, GUARD_SCHEMA_VERSION};
use rusqlite::{Connection, OptionalExtension};
use crate::source_copy::SourcePair;
use std::path::Path;
use std::time::Instant;

const CORE_TABLES: &[&str] = &[
    "meta",
    "projects",
    "project_paths",
    "memories",
    "memory_edges",
    "events",
    "turns",
    "delivery_items",
    "snapshots",
    "memory_fts",
];

pub const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS projects (
    id TEXT PRIMARY KEY,
    project_key TEXT NOT NULL UNIQUE,
    display_name TEXT NOT NULL,
    root_path TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS project_paths (
    path_key TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    path TEXT NOT NULL,
    seen_at INTEGER NOT NULL,
    FOREIGN KEY(project_id) REFERENCES projects(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS memories (
    rowid INTEGER PRIMARY KEY,
    id TEXT NOT NULL UNIQUE,
    project_id TEXT,
    scope TEXT NOT NULL CHECK(scope IN ('project','global')),
    kind TEXT NOT NULL CHECK(kind IN ('fact','preference','lesson','hypothesis','decision')),
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    conditions TEXT NOT NULL DEFAULT '',
    tags TEXT NOT NULL DEFAULT '',
    source_kind TEXT NOT NULL,
    source_event_id TEXT NOT NULL,
    source_event_uid TEXT NOT NULL DEFAULT '',
    evidence TEXT NOT NULL CHECK(evidence IN ('verified_tool','user_asserted','model_asserted','inferred')),
    status TEXT NOT NULL CHECK(status IN ('active','superseded','retracted','stale')),
    revision INTEGER NOT NULL DEFAULT 1,
    supersedes_id TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    last_seen_at INTEGER NOT NULL,
    valid_until INTEGER,
    retracted_reason TEXT,
    search_text TEXT NOT NULL,
    dedup_text TEXT NOT NULL DEFAULT '',
    CHECK((scope = 'global' AND project_id IS NULL) OR (scope = 'project' AND project_id IS NOT NULL))
);

CREATE INDEX IF NOT EXISTS idx_memories_scope_project
    ON memories(scope, project_id, status, revision);
CREATE INDEX IF NOT EXISTS idx_memories_source
    ON memories(source_event_uid);
CREATE INDEX IF NOT EXISTS idx_memories_dedup
    ON memories(scope,project_id,kind,dedup_text,status);

CREATE TABLE IF NOT EXISTS memory_edges (
    from_id TEXT NOT NULL,
    to_id TEXT NOT NULL,
    relation TEXT NOT NULL CHECK(relation IN ('derived_from','supports','mention')),
    source_revision INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY(from_id, to_id, relation),
    FOREIGN KEY(from_id) REFERENCES memories(id) ON DELETE CASCADE,
    FOREIGN KEY(to_id) REFERENCES memories(id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_memory_edges_to ON memory_edges(to_id);

CREATE TABLE IF NOT EXISTS events (
    project_id TEXT NOT NULL,
    id TEXT NOT NULL,
    uid TEXT NOT NULL UNIQUE,
    turn_id TEXT,
    kind TEXT NOT NULL CHECK(kind IN ('user','assistant','tool','system')),
    actor TEXT NOT NULL,
    source TEXT NOT NULL,
    content TEXT NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1,
    status TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('active','forgotten')),
    created_at INTEGER NOT NULL,
    expires_at INTEGER,
    PRIMARY KEY(project_id, id),
    FOREIGN KEY(project_id) REFERENCES projects(id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_events_expires ON events(expires_at) WHERE status='active';

CREATE TABLE IF NOT EXISTS turns (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    session_key TEXT NOT NULL,
    consumer TEXT NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('prepared','delivered','completed','cancelled','unknown')),
    revision INTEGER NOT NULL,
    prompt TEXT NOT NULL,
    user_event_uid TEXT NOT NULL DEFAULT '',
    user_authority INTEGER NOT NULL DEFAULT 0,
    global_allowed INTEGER NOT NULL DEFAULT 0,
    capture_suppressed INTEGER NOT NULL DEFAULT 0,
    control_json TEXT,
    context_hash TEXT,
    created_at INTEGER NOT NULL,
    delivered_at INTEGER,
    completed_at INTEGER,
    outcome TEXT,
    outcome_evidence TEXT,
    result_json TEXT,
    FOREIGN KEY(project_id) REFERENCES projects(id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_turns_state ON turns(state, created_at);

CREATE TABLE IF NOT EXISTS delivery_items (
    turn_id TEXT NOT NULL,
    memory_id TEXT NOT NULL,
    revision_at_delivery INTEGER NOT NULL,
    scope TEXT NOT NULL,
    rank INTEGER NOT NULL,
    delivered INTEGER NOT NULL DEFAULT 0,
    applied INTEGER NOT NULL DEFAULT 0,
    applied_at INTEGER,
    application_evidence TEXT,
    useful INTEGER,
    PRIMARY KEY(turn_id, memory_id),
    FOREIGN KEY(turn_id) REFERENCES turns(id) ON DELETE CASCADE,
    FOREIGN KEY(memory_id) REFERENCES memories(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS snapshots (
    id TEXT PRIMARY KEY,
    path TEXT NOT NULL UNIQUE,
    sha256 TEXT NOT NULL,
    size INTEGER NOT NULL,
    schema_version INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('registered','deleted','missing','tainted')),
    note TEXT NOT NULL DEFAULT ''
);

CREATE VIRTUAL TABLE IF NOT EXISTS memory_fts USING fts5(
    title,
    body,
    tags,
    search_text,
    content='memories',
    content_rowid='rowid',
    tokenize='unicode61 remove_diacritics 2'
);

CREATE TRIGGER IF NOT EXISTS memories_ai AFTER INSERT ON memories BEGIN
    INSERT INTO memory_fts(rowid, title, body, tags, search_text)
    VALUES (new.rowid, new.title, new.body, new.tags, new.search_text);
END;

CREATE TRIGGER IF NOT EXISTS memories_ad AFTER DELETE ON memories BEGIN
    INSERT INTO memory_fts(memory_fts, rowid, title, body, tags, search_text)
    VALUES('delete', old.rowid, old.title, old.body, old.tags, old.search_text);
END;

CREATE TRIGGER IF NOT EXISTS memories_au AFTER UPDATE ON memories BEGIN
    INSERT INTO memory_fts(memory_fts, rowid, title, body, tags, search_text)
    VALUES('delete', old.rowid, old.title, old.body, old.tags, old.search_text);
    INSERT INTO memory_fts(rowid, title, body, tags, search_text)
    VALUES (new.rowid, new.title, new.body, new.tags, new.search_text);
END;
"#;

pub const PROVENANCE_SQL: &str = r#"
CREATE TABLE memory_bases (
    memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE,
    basis_id TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY(memory_id,basis_id)
);
CREATE TABLE basis_events (
    memory_id TEXT NOT NULL,
    basis_id TEXT NOT NULL,
    event_uid TEXT NOT NULL,
    PRIMARY KEY(memory_id,basis_id,event_uid),
    FOREIGN KEY(memory_id,basis_id) REFERENCES memory_bases(memory_id,basis_id) ON DELETE CASCADE
);
CREATE INDEX idx_basis_events_uid ON basis_events(event_uid);
CREATE TABLE basis_memories (
    memory_id TEXT NOT NULL,
    basis_id TEXT NOT NULL,
    source_id TEXT NOT NULL,
    source_revision INTEGER NOT NULL,
    PRIMARY KEY(memory_id,basis_id,source_id),
    FOREIGN KEY(memory_id,basis_id) REFERENCES memory_bases(memory_id,basis_id) ON DELETE CASCADE
);
CREATE INDEX idx_basis_memories_source ON basis_memories(source_id);
CREATE TABLE memory_occurrences (
    memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE,
    event_uid TEXT NOT NULL,
    PRIMARY KEY(memory_id,event_uid)
);
"#;

pub const GUARD_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS tombstones (
    memory_id TEXT PRIMARY KEY,
    epoch INTEGER NOT NULL,
    at INTEGER NOT NULL,
    reason TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS event_cancellations (
    event_uid TEXT PRIMARY KEY,
    epoch INTEGER NOT NULL,
    at INTEGER NOT NULL,
    reason TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
INSERT OR IGNORE INTO meta(key, value) VALUES('epoch', '0');
"#;

/// E1 rule ledger. Additive on schema v4: `memories.scope` cannot store
/// `NoProject` without rebuilding that CHECK, and these rows must not enter
/// project/global FTS recall. Existing v4 readers ignore unknown tables.
pub const E1_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS e1_authority (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    withdrawals_known INTEGER NOT NULL,
    withdrawal_epoch INTEGER NOT NULL,
    reason TEXT NOT NULL
);
INSERT OR IGNORE INTO e1_authority(id, withdrawals_known, withdrawal_epoch, reason)
    VALUES (1, 1, 0, '');

CREATE TABLE IF NOT EXISTS e1_sources (
    source_id TEXT PRIMARY KEY,
    owner_id TEXT NOT NULL,
    origin_id TEXT NOT NULL,
    event_id TEXT NOT NULL,
    cwd TEXT NOT NULL,
    user_text TEXT NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS e1_rule_revisions (
    memory_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    owner_id TEXT NOT NULL,
    visibility TEXT NOT NULL,
    project_id TEXT,
    status TEXT NOT NULL,
    instruction TEXT NOT NULL,
    condition TEXT NOT NULL,
    exceptions_json TEXT NOT NULL,
    source_id TEXT NOT NULL,
    origin_id TEXT NOT NULL,
    event_id TEXT NOT NULL,
    previous_revision INTEGER,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (memory_id, revision),
    CHECK (visibility IN ('noproject', 'project')),
    CHECK (status IN ('active', 'superseded', 'withdrawn')),
    CHECK ((visibility = 'noproject' AND project_id IS NULL) OR (visibility = 'project' AND project_id IS NOT NULL))
);
CREATE INDEX IF NOT EXISTS idx_e1_rules_owner
    ON e1_rule_revisions(owner_id, visibility, status);

CREATE TABLE IF NOT EXISTS e1_bases (
    memory_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    basis_id TEXT NOT NULL,
    event_uid TEXT NOT NULL,
    label TEXT NOT NULL,
    PRIMARY KEY (memory_id, revision, basis_id)
);

CREATE TABLE IF NOT EXISTS e1_receipts (
    event_id TEXT PRIMARY KEY,
    payload_sha256 TEXT NOT NULL,
    memory_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    source_id TEXT NOT NULL,
    status TEXT NOT NULL,
    previous_memory_id TEXT,
    previous_revision INTEGER,
    previous_source_id TEXT,
    owner_id TEXT NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS e1_outbox (
    event_id TEXT PRIMARY KEY,
    memory_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    kind TEXT NOT NULL,
    payload_sha256 TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    ack_state TEXT NOT NULL,
    acked_at INTEGER,
    ack_ground TEXT NOT NULL DEFAULT ''
);

CREATE TABLE IF NOT EXISTS e1_fences (
    owner_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    owner_epoch INTEGER NOT NULL,
    client_generation INTEGER NOT NULL,
    context_generation INTEGER NOT NULL,
    PRIMARY KEY (owner_id, session_id)
);

CREATE TABLE IF NOT EXISTS e1_delivery_admits (
    attempt_id TEXT PRIMARY KEY,
    packet_id TEXT NOT NULL,
    payload_sha256 TEXT NOT NULL,
    owner_id TEXT NOT NULL,
    owner_epoch INTEGER NOT NULL,
    client_generation INTEGER NOT NULL,
    context_generation INTEGER NOT NULL,
    thread_id TEXT NOT NULL,
    connection_id TEXT NOT NULL DEFAULT '',
    revisions_json TEXT NOT NULL,
    packet_text TEXT NOT NULL DEFAULT '',
    ground TEXT NOT NULL DEFAULT 'local-admit-before-native-write',
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS e1_native_deliveries (
    attempt_id TEXT PRIMARY KEY,
    owner_id TEXT NOT NULL,
    visibility TEXT NOT NULL,
    project_id TEXT,
    session_id TEXT NOT NULL,
    thread_id TEXT NOT NULL,
    turn_id TEXT NOT NULL,
    connection_id TEXT NOT NULL,
    revisions_json TEXT NOT NULL,
    packet_id TEXT NOT NULL,
    ground TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    CHECK (ground = 'native-accepted')
);
CREATE INDEX IF NOT EXISTS idx_e1_native_deliveries_recipient
    ON e1_native_deliveries(owner_id, visibility, session_id, thread_id);

CREATE TABLE IF NOT EXISTS e1_mark_deliveries (
    event_id TEXT NOT NULL,
    owner_id TEXT NOT NULL,
    visibility TEXT NOT NULL,
    project_id TEXT,
    session_id TEXT NOT NULL,
    thread_id TEXT NOT NULL,
    context_generation INTEGER NOT NULL,
    attempt_id TEXT NOT NULL,
    turn_id TEXT NOT NULL,
    retired_json TEXT NOT NULL,
    withdrawn_json TEXT NOT NULL,
    condition TEXT NOT NULL,
    text TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (event_id, owner_id, session_id, thread_id, context_generation)
);
"#;

pub(crate) fn ensure_e1(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction()?;
    tx.execute_batch(E1_SQL)?;
    add_column(&tx, "e1_outbox", "ack_ground", "TEXT NOT NULL DEFAULT ''")?;
    add_column(&tx, "e1_delivery_admits", "connection_id", "TEXT NOT NULL DEFAULT ''")?;
    add_column(&tx, "e1_delivery_admits", "packet_text", "TEXT NOT NULL DEFAULT ''")?;
    add_column(
        &tx,
        "e1_delivery_admits",
        "ground",
        "TEXT NOT NULL DEFAULT 'local-admit-before-native-write'",
    )?;
    widen_mark_recipient(&tx)?;
    preserve_mark_stage_receipts(&tx)?;
    tx.commit()?;
    Ok(())
}

/// Older stores keyed a withdrawal mark only by `event_id`, so a second
/// native thread could not confirm the same receipt. Rows are copied forward.
fn widen_mark_recipient(tx: &rusqlite::Transaction<'_>) -> Result<()> {
    let pk_count: i64 = tx.query_row(
        "SELECT count(*) FROM pragma_table_info('e1_mark_deliveries') WHERE pk>0",
        [],
        |row| row.get(0),
    )?;
    let has_generation: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('e1_mark_deliveries') WHERE name='context_generation')",
        [],
        |row| row.get(0),
    )?;
    if pk_count > 1 && has_generation {
        return Ok(());
    }
    tx.execute_batch(
        "CREATE TABLE e1_mark_deliveries_next (
            event_id TEXT NOT NULL,
            owner_id TEXT NOT NULL,
            visibility TEXT NOT NULL,
            project_id TEXT,
            session_id TEXT NOT NULL,
            thread_id TEXT NOT NULL,
            context_generation INTEGER NOT NULL,
            attempt_id TEXT NOT NULL,
            turn_id TEXT NOT NULL,
            retired_json TEXT NOT NULL,
            withdrawn_json TEXT NOT NULL,
            condition TEXT NOT NULL,
            text TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            PRIMARY KEY (event_id, owner_id, session_id, thread_id, context_generation)
        );",
    )?;
    if has_generation {
        tx.execute_batch(
            "INSERT INTO e1_mark_deliveries_next(event_id, owner_id, visibility, project_id, session_id, thread_id, \
             context_generation, attempt_id, turn_id, retired_json, withdrawn_json, condition, text, created_at) \
             SELECT event_id, owner_id, visibility, project_id, session_id, thread_id, context_generation, \
             attempt_id, turn_id, retired_json, withdrawn_json, condition, text, created_at FROM e1_mark_deliveries;",
        )?;
    } else {
        tx.execute_batch(
            "INSERT INTO e1_mark_deliveries_next(event_id, owner_id, visibility, project_id, session_id, thread_id, \
             context_generation, attempt_id, turn_id, retired_json, withdrawn_json, condition, text, created_at) \
             SELECT event_id, owner_id, visibility, project_id, session_id, thread_id, 0, \
             attempt_id, turn_id, retired_json, withdrawn_json, condition, text, created_at FROM e1_mark_deliveries;",
        )?;
    }
    tx.execute_batch(
        "DROP TABLE e1_mark_deliveries; \
         ALTER TABLE e1_mark_deliveries_next RENAME TO e1_mark_deliveries;",
    )?;
    Ok(())
}

/// Older stage ids are `{event}/mark/{digest}`. Append generation 0 so the
/// receipt stays addressable and does not collide with a later generation.
fn preserve_mark_stage_receipts(tx: &rusqlite::Transaction<'_>) -> Result<()> {
    let mut stmt = tx.prepare("SELECT event_id FROM e1_outbox WHERE kind='mark'")?;
    let ids = stmt
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    for id in ids {
        let Some(next) = legacy_mark_stage_id(&id) else {
            continue;
        };
        let taken: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM e1_outbox WHERE event_id=?1)",
            [&next],
            |row| row.get(0),
        )?;
        if taken {
            continue;
        }
        tx.execute(
            "UPDATE e1_outbox SET event_id=?1 WHERE event_id=?2 AND kind='mark'",
            rusqlite::params![next, id],
        )?;
    }
    Ok(())
}

fn legacy_mark_stage_id(event_id: &str) -> Option<String> {
    let marker = "/mark/";
    let index = event_id.rfind(marker)?;
    let rest = &event_id[index + marker.len()..];
    if rest.len() == 64 && rest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Some(format!("{event_id}/0"))
    } else {
        None
    }
}

fn add_column(tx: &rusqlite::Transaction<'_>, table: &str, column: &str, decl: &str) -> Result<()> {
    let found: bool = tx.query_row(
        &format!("SELECT EXISTS(SELECT 1 FROM pragma_table_info('{table}') WHERE name=?1)"),
        [column],
        |row| row.get(0),
    )?;
    if !found {
        tx.execute(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl}"), [])?;
    }
    Ok(())
}

pub fn preflight(path: &std::path::Path) -> Result<()> {
    let mut source = checked_main(path, Instant::now())?;
    source.verify()
}

fn checked_main(path: &Path, started: Instant) -> Result<SourcePair> {
    let mut source = SourcePair::open(path, started)?;
    if !source.empty() { source.inspect(false, |conn, _| validate_main(conn))?; }
    Ok(source)
}

pub(crate) fn validate_main(conn: &Connection) -> Result<()> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version > SCHEMA_VERSION {
        return Err(MemError::FutureSchema {
            found: version,
            supported: SCHEMA_VERSION,
        });
    }
    if !matches!(version, 0 | 1 | 2 | 3 | 4) {
        return Err(MemError::Incompatible("unsupported negative memory schema version".into()));
    }
    let tables: Vec<String> = {
        let mut stmt = conn.prepare(
            "SELECT name FROM sqlite_master WHERE type IN ('table','view') \
             AND name NOT LIKE 'sqlite_%' AND name NOT LIKE 'memory_fts_%' ORDER BY name",
        )?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    if version == 0 && !tables.is_empty() {
        return Err(MemError::Incompatible("unrecognized schema at user_version 0".into()));
    }
    if (1..=SCHEMA_VERSION).contains(&version) {
        for required in CORE_TABLES {
            if !tables.iter().any(|t| t == required) {
                return Err(MemError::Incompatible(format!(
                    "schema {version} is missing required table {required}"
                )));
            }
        }
        // Presence alone is not compatibility; the canonical stores are created by
        // this crate. A later change must bump SCHEMA_VERSION and add a migration.
        let has_project_key: bool = conn
            .query_row(
                "SELECT count(*) FROM pragma_table_info('projects') WHERE name='project_key'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .unwrap_or(0)
            > 0;
        if !has_project_key {
            return Err(MemError::Incompatible(
                "projects table has no stable project_key column".into(),
            ));
        }
        if version < 3 && !legacy_is_empty(&conn)? {
            return Err(MemError::Incompatible(format!("populated schema v{version} has legacy provenance/content-derived identifiers; explicit re-ingestion is required, no automatic migration was attempted")));
        }
        if version >= 2 {
            for name in ["memory_bases", "basis_events", "basis_memories", "memory_occurrences"] {
                if !tables.iter().any(|t| t == name) {
                    return Err(MemError::Incompatible(format!("schema {version} is missing required table {name}")));
                }
            }
            for name in ["user_event_uid", "user_authority", "global_allowed", "capture_suppressed", "control_json"] {
                let found: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('turns') WHERE name=?1)", [name], |r| r.get(0))?;
                if !found { return Err(MemError::Incompatible(format!("turns has no {name} column"))); }
            }
        }
        if version >= 3 {
            let found: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('memories') WHERE name='dedup_text')", [], |r| r.get(0))?;
            if !found { return Err(MemError::Incompatible("memories has no erasable dedup_text column".into())); }
        }
        validate_columns(conn, false, version)?;
    }
    Ok(())
}

fn validate_columns(conn: &Connection, guard: bool, version: i64) -> Result<()> {
    let expected = Connection::open_in_memory()?;
    expected.execute_batch(if guard { GUARD_SQL } else { SCHEMA_SQL })?;
    if !guard { expected.execute_batch(PROVENANCE_SQL)?; }
    let tables: Vec<String> = if guard {
        vec!["meta".into(), "tombstones".into(), "event_cancellations".into()]
    } else {
        CORE_TABLES.iter().map(|table| (*table).to_string())
            .chain((version >= 2).then_some(["memory_bases", "basis_events", "basis_memories", "memory_occurrences"])
                .into_iter().flatten().map(str::to_string)).collect()
    };
    for table in tables {
        let kind: Option<String> = conn.query_row(
            "SELECT type FROM sqlite_schema WHERE name=?1", [&table], |row| row.get(0)).optional()?;
        if kind.as_deref() != Some("table") {
            return Err(MemError::Incompatible(format!("required {table} is not a table")));
        }
        let columns = |connection: &Connection| -> rusqlite::Result<Vec<(String, String, i64, i64)>> {
            let mut statement = connection.prepare(&format!("PRAGMA table_info({table})"))?;
            let mut columns = statement.query_map([], |row| Ok((row.get(1)?,
                row.get::<_, String>(2)?.to_ascii_uppercase(), row.get(3)?, row.get(5)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            columns.sort();
            Ok(columns)
        };
        let actual = columns(conn)?;
        let mut wanted = columns(&expected)?;
        if !guard && version < 3 { wanted.retain(|column| table != "memories" || column.0 != "dedup_text"); }
        if !guard && version == 1 {
            wanted.retain(|column| table != "turns" || !["user_event_uid", "user_authority", "global_allowed", "capture_suppressed", "control_json"].contains(&column.0.as_str()));
        }
        if actual != wanted { return Err(MemError::Incompatible(format!("incompatible {table} column shape"))); }
    }
    if !guard {
        let fts: String = conn.query_row("SELECT sql FROM sqlite_schema WHERE name='memory_fts'", [], |row| row.get(0))?;
        let compact: String = fts.to_ascii_lowercase().replace('"', "'").chars().filter(|ch| !ch.is_whitespace()).collect();
        if !compact.contains("usingfts5(") || !compact.contains("content='memories'") {
            return Err(MemError::Incompatible("memory_fts is not the supported external-content index".into()));
        }
    }
    Ok(())
}

pub(crate) struct Admission { main: SourcePair, guard: SourcePair }
impl Admission {
    pub(crate) fn verify(&mut self) -> Result<()> { self.main.verify()?; self.guard.verify() }
}

pub(crate) fn preflight_sources(main: &Path, guard: &Path) -> Result<Admission> {
    let started = Instant::now();
    let mut main = SourcePair::open(main, started)?;
    let mut guard = SourcePair::open(guard, started)?;
    if main.bytes().saturating_add(guard.bytes()) > 256 * 1024 * 1024 {
        return Err(MemError::Incompatible("combined main/guard preflight exceeds 256 MiB".into()));
    }
    if !main.empty() { main.inspect(false, |conn, _| validate_main(conn))?; }
    if !guard.empty() { guard.inspect(false, |conn, _| validate_guard(conn))?; }
    let mut admission = Admission { main, guard };
    admission.verify()?;
    Ok(admission)
}

pub fn open_store(path: &std::path::Path) -> Result<Connection> {
    let mut source = checked_main(path, Instant::now())?;
    source.verify()?;
    open_store_validated(path)
}

pub(crate) fn open_store_validated(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut conn = Connection::open(path)?;
    validate_main(&conn)?;
    conn.busy_timeout(std::time::Duration::from_millis(5000))?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;\
         PRAGMA synchronous=FULL;\
         PRAGMA foreign_keys=ON;\
         PRAGMA secure_delete=1;\
         PRAGMA wal_autocheckpoint=1000;\
         PRAGMA temp_store=MEMORY;",
    )?;
    migrate(&mut conn)?;
    ensure_e1(&mut conn)?;
    // FTS5 secure-delete is a persistent configuration command, not a CREATE
    // option. Set it on every open; it is idempotent and stored in the FTS config.
    conn.execute(
        "INSERT INTO memory_fts(memory_fts, rank) VALUES('secure-delete', 1)",
        [],
    )?;
    Ok(conn)
}

pub fn migrate(conn: &mut Connection) -> Result<()> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version > SCHEMA_VERSION {
        return Err(MemError::FutureSchema {
            found: version,
            supported: SCHEMA_VERSION,
        });
    }
    if version == SCHEMA_VERSION {
        return Ok(());
    }
    if !matches!(version, 0 | 1 | 2 | 3) {
        return Err(MemError::Incompatible(format!(
            "unsupported schema version {version}"
        )));
    }
    if version > 0 && version < 3 && !legacy_is_empty(conn)? {
        return Err(MemError::Incompatible(format!("populated v{version} provenance/content-derived identifiers cannot be rewritten; no DDL attempted")));
    }
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let result = (|| -> Result<()> {
        if version > 0 && version < 3 && !legacy_is_empty(&tx)? {
            return Err(MemError::Incompatible("legacy store became populated before migration; no DDL attempted".into()));
        }
        if version == 3 {
            // Known v3 already has the exact same physical layout and opaque
            // IDs/bases. This atomic version change makes older readers refuse
            // procedure data before writes; no populated data is re-ingested.
        } else if version == 0 {
            tx.execute_batch(SCHEMA_SQL)?;
        } else if version == 1 {
            tx.execute_batch("ALTER TABLE turns ADD COLUMN user_event_uid TEXT NOT NULL DEFAULT '';\
                ALTER TABLE turns ADD COLUMN user_authority INTEGER NOT NULL DEFAULT 0;\
                ALTER TABLE turns ADD COLUMN global_allowed INTEGER NOT NULL DEFAULT 0;\
                ALTER TABLE turns ADD COLUMN capture_suppressed INTEGER NOT NULL DEFAULT 0;\
                ALTER TABLE turns ADD COLUMN control_json TEXT;")?;
        }
        if version != 2 && version != 3 { tx.execute_batch(PROVENANCE_SQL)?; }
        if version > 0 && version < 3 {
            tx.execute_batch("ALTER TABLE memories ADD COLUMN dedup_text TEXT NOT NULL DEFAULT '';\
                CREATE INDEX idx_memories_dedup ON memories(scope,project_id,kind,dedup_text,status);")?;
        }
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        tx.execute(
            "INSERT OR IGNORE INTO meta(key,value) VALUES('instance_id', ?1),\
             ('created_at', ?2)",
            rusqlite::params![
                crate::model::new_id("instance"),
                crate::model::now_ms()
            ],
        )?;
        Ok(())
    })();
    match result {
        Ok(()) => {
            tx.commit()?;
            Ok(())
        }
        Err(e) => Err(e),
    }
}

fn legacy_is_empty(conn: &Connection) -> Result<bool> {
    Ok(conn.query_row("SELECT NOT(EXISTS(SELECT 1 FROM memories) OR EXISTS(SELECT 1 FROM events) \
        OR EXISTS(SELECT 1 FROM turns) OR EXISTS(SELECT 1 FROM snapshots) OR EXISTS(SELECT 1 FROM memory_edges) \
        OR EXISTS(SELECT 1 FROM delivery_items))", [], |r| r.get(0))?)
}

pub fn preflight_guard(path: &std::path::Path) -> Result<()> {
    let mut source = checked_guard(path, Instant::now())?;
    source.verify()
}

fn checked_guard(path: &Path, started: Instant) -> Result<SourcePair> {
    let mut source = SourcePair::open(path, started)?;
    if !source.empty() { source.inspect(false, |conn, _| validate_guard(conn))?; }
    Ok(source)
}

fn validate_guard(conn: &Connection) -> Result<()> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version > GUARD_SCHEMA_VERSION {
        return Err(MemError::FutureSchema {found:version,supported:GUARD_SCHEMA_VERSION});
    }
    if version != 0 && version != GUARD_SCHEMA_VERSION {
        return Err(MemError::Incompatible(format!("legacy guard schema {version} requires an explicitly new guard")));
    }
    let tables: Vec<String> = conn.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name")?
        .query_map([],|r|r.get(0))?.collect::<rusqlite::Result<_>>()?;
    if tables.is_empty() && version == 0 { return Ok(()); }
    if tables != ["event_cancellations", "meta", "tombstones"] {
        return Err(MemError::Incompatible("unrecognized legacy guard; no DDL attempted".into()));
    }
    validate_columns(conn, true, version)?;
    if version == GUARD_SCHEMA_VERSION {
        let epoch: Option<String> = conn.query_row("SELECT value FROM meta WHERE key='epoch'", [], |row| row.get(0)).optional()?;
        if epoch.and_then(|value| value.parse::<i64>().ok()).is_none_or(|value| value < 0) {
            return Err(MemError::Incompatible("guard has no valid epoch".into()));
        }
        return Ok(());
    }
    let empty: bool = conn.query_row("SELECT NOT(EXISTS(SELECT 1 FROM tombstones) OR EXISTS(SELECT 1 FROM event_cancellations) \
        OR EXISTS(SELECT 1 FROM meta WHERE key!='epoch' OR CAST(value AS INTEGER)!=0))",[],|r|r.get(0))?;
    if !empty {
        return Err(MemError::Incompatible("populated unversioned guard may retain content-derived IDs; no automatic rewrite or DDL attempted".into()));
    }
    Ok(())
}

pub fn init_guard(path: &std::path::Path) -> Result<()> {
    let mut source = checked_guard(path, Instant::now())?;
    source.verify()?;
    init_guard_validated(path)
}

pub(crate) fn init_guard_validated(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut conn = Connection::open(path)?;
    conn.busy_timeout(std::time::Duration::from_millis(5000))?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;\
         PRAGMA synchronous=FULL;\
         PRAGMA secure_delete=1;",
    )?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    // Recheck under the writer lock: a legacy writer must not slip a digest ID
    // between the read-only preflight and the versioned guard initialization.
    validate_guard(&tx)?;
    tx.execute_batch(GUARD_SQL)?;
    tx.pragma_update(None,"user_version",GUARD_SCHEMA_VERSION)?;
    tx.commit()?;
    Ok(())
}

pub fn attach_guard(conn: &Connection, guard_path: &std::path::Path) -> Result<()> {
    let text = guard_path.to_string_lossy().to_string();
    conn.execute("ATTACH DATABASE ?1 AS guard", [text])?;
    Ok(())
}

pub fn engine_info(conn: &Connection) -> Result<EngineInfo> {
    let (version, source): (String, String) = conn.query_row(
        "SELECT sqlite_version(), sqlite_source_id()",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let number = parse_version_number(&version).ok_or_else(|| {
        MemError::Engine(format!("cannot parse SQLite version string {version:?}"))
    })?;
    let fts5: i64 = conn.query_row("SELECT sqlite_compileoption_used('ENABLE_FTS5')", [], |r| {
        r.get(0)
    })?;
    let json_ok: i64 = conn.query_row("SELECT json_valid('{\"ok\":true}')", [], |r| r.get(0))?;
    let fk: i64 = conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0))?;
    let journal: String = conn.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
    let sync: i64 = conn.query_row("PRAGMA synchronous", [], |r| r.get(0))?;
    let secure: i64 = conn.query_row("PRAGMA secure_delete", [], |r| r.get(0))?;
    let fts_secure = conn
        .query_row(
            "SELECT v FROM memory_fts_config WHERE k='secure-delete'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
        .map(|v| v == 1)
        .unwrap_or(false);
    Ok(EngineInfo {
        sqlite_version: version,
        sqlite_version_number: number,
        source_id: source,
        fts5: fts5 != 0,
        json: json_ok != 0,
        foreign_keys: fk != 0,
        journal_mode: journal,
        synchronous: sync,
        secure_delete: secure,
        fts_secure_delete: fts_secure,
    })
}

pub fn check_engine(conn: &Connection) -> Result<EngineInfo> {
    let info = engine_info(conn)?;
    if info.sqlite_version_number < ENGINE_MIN_VERSION_NUMBER {
        return Err(MemError::Engine(format!(
            "SQLite {} is older than the required patched engine 3.51.3 ({})",
            info.sqlite_version, ENGINE_MIN_VERSION_NUMBER
        )));
    }
    if !info.fts5 {
        return Err(MemError::Engine("FTS5 is not compiled in".into()));
    }
    if !info.json {
        return Err(MemError::Engine("JSON1 is not available".into()));
    }
    if !info.foreign_keys {
        return Err(MemError::Engine(
            "foreign_keys is OFF on this connection".into(),
        ));
    }
    if info.journal_mode.to_lowercase() != "wal" {
        return Err(MemError::Engine(format!(
            "journal_mode is {} not wal",
            info.journal_mode
        )));
    }
    if info.synchronous != 2 {
        return Err(MemError::Engine(format!(
            "synchronous is {} not FULL(2)",
            info.synchronous
        )));
    }
    if info.secure_delete == 0 {
        return Err(MemError::Engine("secure_delete is OFF".into()));
    }
    if !info.fts_secure_delete {
        return Err(MemError::Engine(
            "FTS5 secure-delete is not enabled".into(),
        ));
    }
    Ok(info)
}

pub fn schema_version(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("PRAGMA user_version", [], |r| r.get(0))?)
}

fn parse_version_number(text: &str) -> Option<i64> {
    let mut parts = text.split('.');
    let major: i64 = parts.next()?.parse().ok()?;
    let minor: i64 = parts.next()?.parse().ok()?;
    let patch: i64 = parts.next()?.parse().ok()?;
    Some(major * 1_000_000 + minor * 1_000 + patch)
}
