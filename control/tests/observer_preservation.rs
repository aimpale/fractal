//! Composite negative fixtures: SQLite must never open a rejected source.
use fractal_control::{Owner, Store};
use fractal_control::model::{StartRequest, FilesystemRights, SCHEMA};
use std::collections::BTreeMap;
use std::path::Path;

fn inventory(home: &Path) -> BTreeMap<String, Vec<u8>> {
    std::fs::read_dir(home).unwrap().map(|entry| {
        let entry = entry.unwrap();
        (entry.file_name().to_string_lossy().into_owned(), std::fs::read(entry.path()).unwrap())
    }).collect()
}
fn copy_pair(source: &Path, destination: &Path) {
    std::fs::create_dir_all(destination).unwrap();
    for name in ["control.db", "control.db-wal"] {
        let path = source.join(name);
        if path.exists() { std::fs::write(destination.join(name), std::fs::read(path).unwrap()).unwrap(); }
    }
}

#[test]
fn current_marker_without_declared_schema_is_foreign_and_creates_no_writer_files() {
    let dir = tempfile::tempdir().unwrap();
    let conn = rusqlite::Connection::open(dir.path().join("control.db")).unwrap();
    conn.execute_batch(&format!("CREATE TABLE meta(key TEXT PRIMARY KEY,value TEXT); INSERT INTO meta VALUES('schema','{SCHEMA}');")).unwrap();
    drop(conn);
    let before = inventory(dir.path());
    assert!(Store::preflight(dir.path()).is_err());
    assert!(Store::open_observer(dir.path()).is_err());
    assert!(Owner::open(dir.path()).is_err());
    assert_eq!(inventory(dir.path()), before);
}

#[test]
fn wal_only_future_marker_and_existing_shm_bytes_are_preserved() {
    let root = tempfile::tempdir().unwrap();
    let seed = root.path().join("seed");
    let owner = Owner::open(&seed).unwrap();
    owner.store().raw_conn().execute_batch("PRAGMA wal_autocheckpoint=0; PRAGMA wal_checkpoint(TRUNCATE); UPDATE meta SET value='999' WHERE key='schema';").unwrap();
    let inspected = root.path().join("future");
    copy_pair(&seed, &inspected);
    std::fs::write(inspected.join("control.db-shm"), b"owned sentinel must not be opened or repaired").unwrap();
    let before = inventory(&inspected);
    assert!(Store::preflight(&inspected).is_err());
    assert!(Owner::open(&inspected).is_err());
    assert!(Store::open_observer(&inspected).is_err());
    assert_eq!(inventory(&inspected), before);
}

#[test]
fn observer_reads_committed_wal_on_private_copy_without_creating_source_shm() {
    let root = tempfile::tempdir().unwrap();
    let seed = root.path().join("seed");
    let mut owner = Owner::open(&seed).unwrap();
    let request = StartRequest { project:"owned fixture".into(), cwd:std::env::current_dir().unwrap(),
        scope:"fixture scope".into(), allowed_task:"observe committed work".into(), destination:"dsh".into(), primary:"codex".into(),
        max_assignments:1, continuation:true, authority:"fixture:user".into(), requested_model:None,
        requested_effort:None, worker_filesystem:FilesystemRights::WorkspaceWrite,
        logical_session_id:String::new(), native_thread_id:String::new(), producer:String::new(),
        zones:Vec::new(), session_trust:false, explicit_authorization:false };
    let work = owner.issue_work(&request).unwrap().work;
    let inspected = root.path().join("current");
    copy_pair(&seed, &inspected);
    assert!(!inspected.join("control.db-shm").exists());
    let before = inventory(&inspected);
    let observer = Store::open_observer(&inspected).unwrap();
    assert_eq!(observer.load_work(&work.id).unwrap().unwrap().id, work.id);
    drop(observer);
    assert_eq!(inventory(&inspected), before);
}
