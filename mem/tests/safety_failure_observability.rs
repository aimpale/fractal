use fractal_mem::*;
use tempfile::TempDir;

fn seed(memory: &mut Memory, project: &ProjectRef, body: &str) -> MemoryRecord {
    memory.remember(&RememberRequest { project: project.clone(), text: body.into(), ..Default::default() }).unwrap()
}

#[test]
fn automatic_housekeeping_failure_emits_a_bounded_notice_and_keeps_ordinary_capture() {
    let dir = TempDir::new().unwrap();
    let db = dir.path().join("store.db");
    let mut memory = Memory::open(&db).unwrap();
    let project = ProjectRef::with_key("owned-notice-project", dir.path().join("project"), "test");
    let prepared = memory.begin_turn(&BeginTurn {
        project: project.clone(), prompt: "ordinary owned input".into(), ..Default::default()
    }).unwrap();
    let revision = memory.mark_delivered(&prepared.turn_id, prepared.revision).unwrap();
    memory.complete_turn(&TurnCompletion {
        turn_id: prepared.turn_id, expected_revision: revision, outcome: Outcome::Success,
        assistant_text: "owned result".into(), ..Default::default()
    }).unwrap();
    memory.connection().execute_batch(
        "UPDATE events SET expires_at=0; UPDATE meta SET value='0' WHERE key='last_housekeeping';\
         CREATE TRIGGER owned_open_hk_failure BEFORE UPDATE ON events \
           BEGIN SELECT RAISE(ABORT,'token=OWNED_ERROR_CANARY_DO_NOT_FORWARD'); END;"
    ).unwrap();
    memory.checkpoint().unwrap();
    drop(memory);
    let mut reopened = Memory::open(&db).unwrap();
    let notices = reopened.take_maintenance_notices();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].phase, MaintenancePhase::Housekeeping);
    assert_eq!(notices[0].cause, MaintenanceCause::Sqlite);
    let serialized = serde_json::to_string(&notices).unwrap();
    assert!(!serialized.contains("OWNED_ERROR_CANARY") && !serialized.contains("UPDATE events"));
    assert!(reopened.take_maintenance_notices().is_empty());
    let due: String = reopened.connection().query_row(
        "SELECT value FROM meta WHERE key='last_housekeeping'", [], |row| row.get(0)).unwrap();
    assert_eq!(due, "0");
    assert_eq!(seed(&mut reopened, &project, "Ordinary capture remains available after maintenance failure.").status, "active");
}

#[test]
fn failed_post_rebuild_verification_is_not_a_successful_maintenance_run() {
    let dir = TempDir::new().unwrap();
    let mut memory = Memory::open(dir.path().join("store.db")).unwrap();
    memory.connection().execute_batch(
        "PRAGMA foreign_keys=OFF;\
         INSERT INTO memory_edges(from_id,to_id,relation,source_revision,created_at)\
           VALUES('owned-missing-a','owned-missing-b','derived_from',1,0);\
         PRAGMA foreign_keys=ON; UPDATE meta SET value='0' WHERE key='last_housekeeping';"
    ).unwrap();
    assert!(!memory.verify().unwrap().ok);
    let error = memory.run_housekeeping_if_due().unwrap_err();
    assert!(matches!(error, MemError::Verify(_)), "{error}");
    let due: String = memory.connection().query_row(
        "SELECT value FROM meta WHERE key='last_housekeeping'", [], |row| row.get(0)).unwrap();
    assert_eq!(due, "0");
}

#[test]
fn every_post_copy_failure_removes_or_accounts_for_its_payload() {
    for point in ["snapshot_after_copy", "snapshot_verify", "snapshot_hash", "snapshot_register"] {
        let dir = TempDir::new().unwrap();
        let mut memory = Memory::open(dir.path().join("store.db")).unwrap();
        let project = ProjectRef::with_key("owned-copy-failure", dir.path().join("project"), "test");
        seed(&mut memory, &project, "OWNEDPOSTCOPYCANARY payload.");
        let out = dir.path().join("failed.db");
        memory.set_test_failpoint(Some(point));
        assert!(memory.snapshot(&out).is_err(), "missing hook {point}");
        assert!(!out.exists(), "normal owned cleanup did not remove the failed copy: {point}");
        let rows: i64 = memory.connection().query_row(
            "SELECT count(*) FROM snapshots WHERE path=?1 AND state IN ('missing','deleted')",
            [out.to_string_lossy().to_string()], |row| row.get(0)).unwrap();
        assert_eq!(rows, 1, "failed copy has no durable lifecycle row: {point}");
    }
}

#[test]
fn denied_snapshot_cleanup_remains_pending_across_reopen_until_confirmed() {
    let dir = TempDir::new().unwrap();
    let db = dir.path().join("store.db");
    let mut memory = Memory::open(&db).unwrap();
    let project = ProjectRef::with_key("owned-pending-copy", dir.path().join("project"), "test");
    let record = seed(&mut memory, &project, "OWNEDRETAINEDSNAPSHOTCANARY1234 payload.");
    let out = dir.path().join("pending.db");
    memory.set_test_failpoint(Some("snapshot_cleanup_denied"));
    assert!(memory.snapshot(&out).unwrap_err().to_string().contains("cleanup pending"));
    assert!(out.exists());
    let report = memory.forget(&record.id, "owned removal with denied cleanup").unwrap();
    assert!(!report.engine_physical_commit);
    assert!(report.snapshots_pending.contains(&out.to_string_lossy().to_string()));
    drop(memory);
    let mut reopened = Memory::open(&db).unwrap();
    let final_report = reopened.forget(&record.id, "owned cleanup retry after reopen").unwrap();
    assert!(final_report.engine_physical_commit, "{final_report:?}");
    assert!(final_report.snapshots_pending.is_empty());
    assert!(!out.exists());
}

#[test]
fn preexisting_snapshot_target_and_sidecars_are_never_removed_on_error() {
    let dir = TempDir::new().unwrap();
    let mut memory = Memory::open(dir.path().join("store.db")).unwrap();
    let out = dir.path().join("not-owned.db");
    std::fs::write(&out, b"owned stand-in for somebody else's file").unwrap();
    assert!(memory.snapshot(&out).is_err());
    assert_eq!(std::fs::read(&out).unwrap(), b"owned stand-in for somebody else's file");
    let other = dir.path().join("not-created.db");
    let wal = dir.path().join("not-created.db-wal");
    std::fs::write(&wal, b"owned stand-in for a foreign sidecar").unwrap();
    assert!(memory.snapshot(&other).is_err());
    assert!(!other.exists());
    assert_eq!(std::fs::read(&wal).unwrap(), b"owned stand-in for a foreign sidecar");
}
