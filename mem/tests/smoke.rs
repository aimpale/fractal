use fractal_mem::*;
use std::path::PathBuf;
use tempfile::TempDir;

fn memory(dir: &TempDir) -> Memory {
    Memory::open(dir.path().join("store.db")).expect("open")
}

fn project(dir: &TempDir) -> ProjectRef {
    ProjectRef::for_path(dir.path().join("project"))
}

#[test]
fn engine_and_fresh_store_are_real() {
    let dir = TempDir::new().unwrap();
    let mem = memory(&dir);
    let st = mem.status().unwrap();
    assert!(st.engine.sqlite_version_number >= 3_051_003, "{:?}", st.engine);
    assert!(st.engine.fts5);
    assert!(st.engine.json);
    assert!(st.engine.foreign_keys);
    assert_eq!(st.engine.journal_mode.to_lowercase(), "wal");
    assert_eq!(st.engine.synchronous, 2);
    assert_eq!(st.engine.secure_delete, 1);
    assert!(st.engine.fts_secure_delete);
    assert_eq!(st.schema_version, SCHEMA_VERSION);
    let v = mem.verify().unwrap();
    assert!(v.ok, "{v:?}");
}

#[test]
fn remember_then_recall_in_new_session_and_consumer() {
    let dir = TempDir::new().unwrap();
    let mut mem = memory(&dir);
    let p = project(&dir);
    let rec = mem
        .remember(&RememberRequest {
            project: p.clone(),
            text: "Проект использует SQLite 3.53.2 и FTS5.".into(),
            kind: "fact".into(),
            scope: "project".into(),
            global_allowed: false,
            ..Default::default()
        })
        .unwrap();
    assert!(rec.id.starts_with("m-"));
    let block = mem
        .recall(&RecallRequest {
            project: p.clone(),
            query: "какая база используется в проекте?".into(),
            ..Default::default()
        })
        .unwrap();
    assert!(block.text.contains("SQLite"), "{:?}", block);
    assert_eq!(block.memory_ids, vec![rec.id.clone()]);

    let begin = mem
        .begin_turn(&BeginTurn {
            project: p.clone(),
            session_key: "new-session".into(),
            consumer: "grok".into(),
            prompt: "Какая база используется в проекте?".into(),
            ..Default::default()
        })
        .unwrap();
    assert!(begin.block.is_some());
    assert_eq!(begin.revision, 1);
    let rev = mem.mark_delivered(&begin.turn_id, begin.revision).unwrap();
    assert_eq!(rev, 2);
    let done = mem
        .complete_turn(&TurnCompletion {
            turn_id: begin.turn_id.clone(),
            expected_revision: rev,
            outcome: Outcome::Success,
            user_message: Some("Спасибо, используем SQLite".into()),
            user_authority: true,
            assistant_text: "Да, проект использует SQLite 3.53.2.".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(done.state, "completed");
}

#[test]
fn empty_memory_does_not_force_a_block() {
    let dir = TempDir::new().unwrap();
    let mut mem = memory(&dir);
    let block = mem
        .recall(&RecallRequest {
            project: project(&dir),
            query: "anything at all".into(),
            ..Default::default()
        })
        .unwrap();
    assert!(block.text.is_empty());
    let begin = mem
        .begin_turn(&BeginTurn {
            project: project(&dir),
            prompt: "anything at all".into(),
            ..Default::default()
        })
        .unwrap();
    assert!(begin.block.is_none());
}

#[test]
fn unchanged_content_produces_a_stable_bundle_hash() {
    let dir = TempDir::new().unwrap();
    let mut m = memory(&dir);
    let p = project(&dir);
    m.remember(&RememberRequest {
        project: p.clone(),
        text: "Stable content: SQLite uses WAL.".into(),
        ..Default::default()
    })
    .unwrap();
    let q = RecallRequest {
        project: p,
        query: "SQLite WAL".into(),
        ..Default::default()
    };
    let a = m.recall(&q).unwrap();
    let b = m.recall(&q).unwrap();
    assert_eq!(a.text, b.text);
    assert_eq!(a.bundle_hash, b.bundle_hash);
    assert_eq!(a.memory_ids, b.memory_ids);
}

#[test]
fn partial_known_schema_is_refused_before_ddl() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("partial.db");
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "PRAGMA user_version=1; CREATE TABLE projects(id TEXT PRIMARY KEY);",
        )
        .unwrap();
    }
    let before = std::fs::read(&path).unwrap();
    let err = Memory::open(&path).unwrap_err();
    assert!(matches!(err, MemError::Incompatible(_)), "{err:?}");
    let after = std::fs::read(&path).unwrap();
    assert_eq!(before, after);
}

#[test]
fn future_schema_is_rejected_before_ddl() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("future.db");
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch("PRAGMA user_version=999; CREATE TABLE canary(x);")
            .unwrap();
    }
    let before = std::fs::metadata(&path).unwrap().len();
    let err = Memory::open(&path).unwrap_err();
    assert!(matches!(err, MemError::FutureSchema { .. }), "{err:?}");
    let after = std::fs::metadata(&path).unwrap().len();
    assert_eq!(before, after);
    let conn = rusqlite::Connection::open_with_flags(
        &path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type='table'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(tables, vec!["canary".to_string()]);
}

#[test]
fn unknown_legacy_schema_is_inspected_read_only_and_refused() {
    let dir = TempDir::new().unwrap();
    let path = PathBuf::from(dir.path()).join("legacy.db");
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "PRAGMA user_version=0; CREATE TABLE atoms(id TEXT, owner TEXT, trust INTEGER);\
             INSERT INTO atoms VALUES('a','old',9);",
        )
        .unwrap();
    }
    let before = std::fs::read(&path).unwrap();
    let i = inspect_legacy(&path).unwrap();
    assert!(i.readable);
    assert!(i.recognized);
    assert!(i.decision.starts_with("refuse"));
    assert!(i.note.contains("No rows were imported"));
    let after = std::fs::read(&path).unwrap();
    assert_eq!(before, after);
    assert!(Memory::open(&path).is_err());
}
