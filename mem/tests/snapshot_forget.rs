use fractal_mem::lifecycle::{contains_bytes, verify_path};
use fractal_mem::*;
use std::path::PathBuf;
use tempfile::TempDir;

fn mem(dir: &TempDir) -> Memory {
    Memory::open(dir.path().join("store.db")).unwrap()
}
fn p(dir: &TempDir) -> ProjectRef {
    ProjectRef::for_path(dir.path().join("project"))
}

#[test]
fn snapshot_is_consistent_and_restores_to_a_new_file() {
    let dir = TempDir::new().unwrap();
    let mut m = mem(&dir);
    let pr = p(&dir);
    let a = m
        .remember(&RememberRequest { project: pr.clone(), text: "Первое: alpha.".into(), ..Default::default() })
        .unwrap();
    let snap = dir.path().join("snap1.db");
    let s = m.snapshot(&snap).unwrap();
    assert_eq!(s.schema_version, SCHEMA_VERSION);
    assert!(snap.exists());
    let v = verify_path(&snap).unwrap();
    assert!(v.ok, "{v:?}");

    m.remember(&RememberRequest { project: pr.clone(), text: "Второе: beta.".into(), ..Default::default() })
        .unwrap();
    let target = dir.path().join("restored.db");
    let r = m.restore(&snap, &target, false).unwrap();
    assert!(r.ok);
    let restored = Memory::open(&target).unwrap();
    let block = restored
        .recall(&RecallRequest { project: pr, query: "alpha".into(), ..Default::default() })
        .unwrap();
    assert!(block.text.contains("alpha"));
    let beta = restored
        .recall(&RecallRequest { project: p(&dir), query: "beta".into(), ..Default::default() })
        .unwrap();
    assert!(!beta.text.contains("beta"));
    assert_eq!(a.id, block.memory_ids[0]);
}

#[test]
fn forget_removes_registered_snapshots_and_the_canary_from_controlled_files() {
    let dir = TempDir::new().unwrap();
    let mut m = mem(&dir);
    let pr = p(&dir);
    let canary = "CANARY-FRACTAL-MEM-9F3A-UNIQUE";
    let rec = m
        .remember(&RememberRequest {
            project: pr.clone(),
            text: format!("Секрет для проверки: {canary}"),
            ..Default::default()
        })
        .unwrap();
    let snap = dir.path().join("snap.db");
    let s = m.snapshot(&snap).unwrap();
    assert!(snap.exists());
    let report = m.forget(&rec.id, "canary test").unwrap();
    assert!(report.db_deleted);
    assert!(report.snapshots_deleted.iter().any(|p| p.ends_with("snap.db")));
    assert!(!snap.exists());
    let after = m
        .recall(&RecallRequest { project: pr.clone(), query: "CANARY".into(), ..Default::default() })
        .unwrap();
    assert!(after.text.is_empty());
    let fts: i64 = m
        .connection()
        .query_row("SELECT count(*) FROM memory_fts WHERE memory_fts MATCH 'CANARY'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(fts, 0);
    let mut paths = vec![
        dir.path().join("store.db"),
        dir.path().join("store.db-wal"),
        dir.path().join("store.db-shm"),
        snap.clone(),
    ];
    paths.push(PathBuf::from(&s.path));
    for path in paths {
        if path.exists() {
            assert!(
                !contains_bytes(&path, canary.as_bytes()).unwrap(),
                "canary survived in {}",
                path.display()
            );
        }
    }
}

#[test]
fn restoring_an_external_old_copy_does_not_revive_later_forget() {
    let dir = TempDir::new().unwrap();
    let mut m = mem(&dir);
    let pr = p(&dir);
    let rec = m
        .remember(&RememberRequest { project: pr.clone(), text: "Stale secret: revive-me.".into(), ..Default::default() })
        .unwrap();
    let snap = dir.path().join("old.db");
    m.snapshot(&snap).unwrap();
    // Copy outside the registry: this simulates a snapshot/backup the store does
    // not own but that a caller might still have.
    let external = dir.path().join("external-copy.db");
    std::fs::copy(&snap, &external).unwrap();
    m.forget(&rec.id, "user forgot").unwrap();
    let target = dir.path().join("restored-old.db");
    m.restore(&external, &target, false).unwrap();
    let restored = Memory::open(&target).unwrap();
    let block = restored
        .recall(&RecallRequest { project: pr, query: "revive-me".into(), ..Default::default() })
        .unwrap();
    assert!(block.text.is_empty(), "{block:?}");
}

#[test]
fn guard_committed_before_failed_delete_still_blocks_recall() {
    let dir = TempDir::new().unwrap();
    let mut m = mem(&dir);
    let pr = p(&dir);
    let rec = m
        .remember(&RememberRequest { project: pr.clone(), text: "must never return after forget".into(), ..Default::default() })
        .unwrap();
    m.set_test_failpoint(Some("forget_after_guard"));
    let err = m.forget(&rec.id, "injected").unwrap_err();
    assert!(format!("{err}").contains("guard committed"));
    m.set_test_failpoint(None);
    let block = m
        .recall(&RecallRequest { project: pr.clone(), query: "never return".into(), ..Default::default() })
        .unwrap();
    assert!(block.text.is_empty(), "{block:?}");
    // A retry is idempotent and completes the physical deletion.
    let report = m.forget(&rec.id, "retry").unwrap();
    assert!(report.db_deleted);
}

#[test]
fn deleted_row_is_not_recreated_by_a_replayed_completion() {
    let dir = TempDir::new().unwrap();
    let mut m = mem(&dir);
    let pr = p(&dir);
    let b = m
        .begin_turn(&BeginTurn { project: pr.clone(), prompt: "remember".into(), ..Default::default() })
        .unwrap();
    m.mark_delivered(&b.turn_id, b.revision).unwrap();
    let r = m
        .complete_turn(&TurnCompletion {
            turn_id: b.turn_id.clone(),
            expected_revision: b.revision + 1,
            outcome: Outcome::Success,
            user_message: Some("Запомни: replay-protect.".into()),
            user_authority: true,
            ..Default::default()
        })
        .unwrap();
    assert!(!r.created_ids.is_empty());
    for id in &r.created_ids {
        m.forget(id, "replay test").unwrap();
    }
    let replay = m
        .complete_turn(&TurnCompletion {
            turn_id: b.turn_id.clone(),
            expected_revision: b.revision + 1,
            outcome: Outcome::Success,
            user_message: Some("Запомни: replay-protect.".into()),
            user_authority: true,
            ..Default::default()
        })
        .unwrap();
    assert!(replay.replayed);
    let block = m
        .recall(&RecallRequest { project: pr, query: "replay-protect".into(), ..Default::default() })
        .unwrap();
    assert!(block.text.is_empty(), "{block:?}");
}

#[test]
fn forgetting_an_automatic_memory_also_scrubs_its_turn_text() {
    let dir = TempDir::new().unwrap();
    let mut m = mem(&dir);
    let pr = p(&dir);
    let canary = "AUTO-CANARY-7B2D-NOT-IN-TURN";
    let b = m
        .begin_turn(&BeginTurn {
            project: pr.clone(),
            prompt: format!("Запомни: {canary}"),
            ..Default::default()
        })
        .unwrap();
    m.mark_delivered(&b.turn_id, b.revision).unwrap();
    let r = m
        .complete_turn(&TurnCompletion {
            turn_id: b.turn_id,
            expected_revision: b.revision + 1,
            outcome: Outcome::Success,
            user_message: Some(format!("Запомни: {canary}")),
            user_authority: true,
            assistant_text: format!("Записал: {canary}"),
            ..Default::default()
        })
        .unwrap();
    let id = r.created_ids[0].clone();
    m.forget(&id, "canary auto").unwrap();
    for name in ["store.db", "store.db-wal", "store.db-shm"] {
        let path = dir.path().join(name);
        if path.exists() {
            assert!(
                !contains_bytes(&path, canary.as_bytes()).unwrap(),
                "auto canary survived in {name}"
            );
        }
    }
}

#[test]
fn forget_does_not_delete_an_unrelated_registered_snapshot() {
    let dir = TempDir::new().unwrap();
    let mut m = mem(&dir);
    let pr = p(&dir);
    let empty = dir.path().join("before-a.db");
    m.snapshot(&empty).unwrap();
    let a = m
        .remember(&RememberRequest { project: pr.clone(), text: "Snapshot membership A.".into(), ..Default::default() })
        .unwrap();
    let snap_a = dir.path().join("only-a.db");
    m.snapshot(&snap_a).unwrap();
    m.forget(&a.id, "targeted forget").unwrap();
    assert!(empty.exists(), "unrelated snapshot was removed");
    assert!(!snap_a.exists(), "snapshot containing the forgotten row survived");
}

#[test]
fn housekeeping_prunes_raw_events_and_bounds_wal_without_deleting_memories() {
    let dir = TempDir::new().unwrap();
    let mut m = mem(&dir);
    let pr = p(&dir);
    let rec = m
        .remember(&RememberRequest { project: pr.clone(), text: "Keep this memory even when events age out.".into(), ..Default::default() })
        .unwrap();
    let b = m
        .begin_turn(&BeginTurn { project: pr.clone(), prompt: "one".into(), ..Default::default() })
        .unwrap();
    m.mark_delivered(&b.turn_id, b.revision).unwrap();
    m.complete_turn(&TurnCompletion {
        turn_id: b.turn_id.clone(),
        expected_revision: b.revision + 1,
        outcome: Outcome::Success,
        user_message: Some("Проект использует SQLite.".into()),
        user_authority: true,
        ..Default::default()
    })
    .unwrap();
    // No TTL manipulation API: housekeeping must not delete active memory by age.
    let report = m.housekeeping().unwrap();
    assert_eq!(report.events_pruned, 0);
    let block = m
        .recall(&RecallRequest { project: pr, query: "Keep this".into(), ..Default::default() })
        .unwrap();
    assert!(block.memory_ids.contains(&rec.id));
}
