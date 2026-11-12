//! Prepared against 492fefdd; NOT RUN. All DB/WAL/SHM files belong to this test.
use fractal_mem::*;
use rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use tempfile::TempDir;

#[derive(Debug, PartialEq, Eq)]
struct FileState {
    bytes: Vec<u8>,
    sha256: String,
    size: u64,
    created: Option<SystemTime>,
    modified: Option<SystemTime>,
}

fn inventory(root: &Path) -> BTreeMap<PathBuf, FileState> {
    let mut result = BTreeMap::new();
    for entry in std::fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        let metadata = std::fs::symlink_metadata(&path).unwrap();
        assert!(metadata.is_file(), "unexpected staging/residue directory: {}", path.display());
        let bytes = std::fs::read(&path).unwrap();
        result.insert(path.file_name().unwrap().into(), FileState {
            sha256: format!("{:x}", Sha256::digest(&bytes)), bytes, size: metadata.len(),
            created: metadata.created().ok(), modified: metadata.modified().ok(),
        });
    }
    result
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    PathBuf::from(format!("{}{suffix}", path.display()))
}

fn rejected_db(path: &Path, version: i64) {
    let connection = Connection::open(path).unwrap();
    connection.execute_batch(
        "CREATE TABLE owned_foreign_payload(value TEXT);\
         INSERT INTO owned_foreign_payload VALUES('owned fixture only');"
    ).unwrap();
    connection.pragma_update(None, "user_version", version).unwrap();
    drop(connection);
}

#[test]
fn rejected_main_versions_and_partial_shape_leave_all_files_unchanged() {
    for version in [0_i64, 999, -1, SCHEMA_VERSION] {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("store.db");
        let guard = dir.path().join("explicit-guard.db");
        rejected_db(&path, version);
        let before = inventory(dir.path());
        let result = Memory::open_with_guard(&path, &guard);
        assert!(result.is_err(), "foreign/partial/unsupported main was admitted: {version}");
        drop(result);
        assert_eq!(inventory(dir.path()), before,
                   "rejected main changed bytes, identity metadata or sidecar inventory: {version}");
        assert!(!guard.exists(), "failed main preflight created a guard");
    }
}

#[test]
fn rejected_guard_versions_and_partial_shape_do_not_create_a_main_or_sidecars() {
    for version in [0_i64, 999, -1, SCHEMA_VERSION] {
        let dir = TempDir::new().unwrap();
        let main = dir.path().join("not-created-main.db");
        let guard = dir.path().join("guard.db");
        rejected_db(&guard, version);
        let before = inventory(dir.path());
        let result = Memory::open_with_guard(&main, &guard);
        assert!(result.is_err(), "foreign/partial/unsupported guard was admitted: {version}");
        drop(result);
        assert_eq!(inventory(dir.path()), before,
                   "rejected guard mutated its original or created a main: {version}");
        assert!(!main.exists());
    }
}

struct WalFixture {
    // Close the source writer before dropping its owning directory.
    _writer: Memory,
    input_dir: PathBuf,
    input: PathBuf,
    _dir: TempDir,
}

fn wal_fixture(version: i64, with_shm: bool) -> WalFixture {
    let dir = TempDir::new().unwrap();
    let source_dir = dir.path().join("owned-source");
    let input_dir = dir.path().join("owned-rejected-input");
    std::fs::create_dir_all(&source_dir).unwrap();
    std::fs::create_dir_all(&input_dir).unwrap();
    let source = source_dir.join("store.db");
    let writer = Memory::open(&source).unwrap();
    writer.checkpoint().unwrap();
    writer.connection().execute_batch("PRAGMA main.wal_autocheckpoint=0;").unwrap();
    writer.connection().pragma_update(None, "user_version", version).unwrap();
    writer.connection().execute_batch(
        "CREATE TABLE owned_wal_marker(value TEXT);\
         INSERT INTO owned_wal_marker VALUES('ONLYINOWNEDWALCANARY123456');"
    ).unwrap();
    let canary = b"ONLYINOWNEDWALCANARY123456";
    let main_bytes = std::fs::read(&source).unwrap();
    let wal_bytes = std::fs::read(sidecar(&source, "-wal")).unwrap();
    assert!(!main_bytes.windows(canary.len()).any(|part| part == canary));
    assert!(wal_bytes.windows(canary.len()).any(|part| part == canary));
    let input = input_dir.join("archive.db");
    std::fs::write(&input, &main_bytes).unwrap();
    std::fs::write(sidecar(&input, "-wal"), &wal_bytes).unwrap();
    if with_shm {
        std::fs::copy(sidecar(&source, "-shm"), sidecar(&input, "-shm")).unwrap();
    }
    // Only fixture construction copies a quiescent, test-owned pair. This is
    // not a claim that copying arbitrary live DB+WAL is a consistent snapshot.
    WalFixture { _writer: writer, input_dir, input, _dir: dir }
}

#[test]
fn future_or_foreign_state_visible_only_through_wal_is_rejected_without_original_open_effects() {
    for version in [0_i64, 999] {
        for with_shm in [false, true] {
            let fixture = wal_fixture(version, with_shm);
            let guard = fixture.input_dir.join("not-created-guard.db");
            let before = inventory(&fixture.input_dir);
            let result = Memory::open_with_guard(&fixture.input, &guard);
            assert!(result.is_err(), "WAL state was ignored: version={version}, shm={with_shm}");
            drop(result);
            assert_eq!(inventory(&fixture.input_dir), before,
                       "readonly preflight changed original DB/WAL/SHM or created a sidecar");
        }
    }
}

#[test]
fn incompatible_guard_wal_pair_does_not_create_a_main_or_change_original_sidecars() {
    for version in [0_i64, 999] {
        for with_shm in [false, true] {
            let fixture = wal_fixture(version, with_shm);
            let main = fixture.input_dir.join("not-created-main.db");
            let before = inventory(&fixture.input_dir);
            let result = Memory::open_with_guard(&main, &fixture.input);
            assert!(result.is_err(), "an incompatible guard was admitted");
            drop(result);
            assert_eq!(inventory(&fixture.input_dir), before,
                       "guard preflight changed original pair/SHM or created the main");
            assert!(!main.exists());
        }
    }
}

#[test]
fn legacy_inspection_preserves_owned_db_wal_shm_inventory() {
    for with_shm in [false, true] {
        let fixture = wal_fixture(0, with_shm);
        let before = inventory(&fixture.input_dir);
        let inspected = inspect_legacy(&fixture.input).unwrap();
        assert!(inspected.decision.starts_with("refuse"));
        assert_eq!(inventory(&fixture.input_dir), before,
                   "legacy inspection changed the foreign input/sidecars");
    }
}

#[test]
fn verifying_foreign_input_cannot_mutate_its_original_or_sidecars() {
    let fixture = wal_fixture(0, false);
    let before = inventory(&fixture.input_dir);
    let verified = lifecycle::verify_path(&fixture.input);
    assert!(!verified.map(|report| report.ok).unwrap_or(false));
    assert_eq!(inventory(&fixture.input_dir), before,
               "verify_path opened/wrote the original incompatible input");
}

#[test]
fn rejected_restore_archive_keeps_all_source_bytes_and_no_target() {
    let fixture = wal_fixture(999, false);
    let destination = TempDir::new().unwrap();
    let mut memory = Memory::open(destination.path().join("controller.db")).unwrap();
    let target = destination.path().join("not-published.db");
    let before = inventory(&fixture.input_dir);
    assert!(memory.restore(&fixture.input, &target, false).is_err());
    assert!(!target.exists());
    assert_eq!(inventory(&fixture.input_dir), before,
               "rejected external archive/source sidecars changed during restore");
}

#[test]
fn explicitly_new_empty_main_and_guard_still_support_normal_capture() {
    let dir = TempDir::new().unwrap();
    let main = dir.path().join("store.db");
    let guard = dir.path().join("guard.db");
    std::fs::write(&main, b"").unwrap();
    std::fs::write(&guard, b"").unwrap();
    let mut memory = Memory::open_with_guard(&main, &guard).unwrap();
    let record = memory.remember(&RememberRequest {
        project: ProjectRef::with_key("owned-new-store", dir.path().join("project"), "test"),
        text: "Owned fresh store supports ordinary local capture.".into(), ..Default::default()
    }).unwrap();
    assert_eq!(record.status, "active");
    assert!(memory.verify().unwrap().ok);
}

#[test]
fn compatible_store_reopen_keeps_uncheckpointed_owned_memory() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("store.db");
    let mut writer = Memory::open(&path).unwrap();
    writer.checkpoint().unwrap();
    writer.connection().execute_batch("PRAGMA main.wal_autocheckpoint=0;").unwrap();
    let project = ProjectRef::with_key("owned-compatible-wal", dir.path().join("project"), "test");
    let record = writer.remember(&RememberRequest {
        project: project.clone(), text: "COMPATIBLEWALMEMORYCANARY123456 observed in this owned fixture.".into(),
        ..Default::default()
    }).unwrap();
    let wal = std::fs::read(sidecar(&path, "-wal")).unwrap();
    assert!(!wal.is_empty());
    let reopened = Memory::open_with_guard(&path, writer.guard_path()).unwrap();
    let retained = load_memory(reopened.connection(), &record.id).unwrap();
    assert_eq!(retained.body, record.body);
    assert_eq!(retained.status, "active");
    assert!(reopened.eligible(&project.key, false).unwrap().iter().any(|row| row.id == record.id));
}
