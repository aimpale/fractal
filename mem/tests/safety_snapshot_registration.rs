//! Prepared against 492fefdd; NOT RUN. Failure is injected through an owned SQL trigger.
use fractal_mem::*;
use std::path::Path;
use tempfile::TempDir;

#[test]
fn registration_failure_leaves_no_untracked_snapshot_or_false_physical_completion() {
    let dir = TempDir::new().unwrap();
    let mut memory = Memory::open(dir.path().join("store.db")).unwrap();
    let project = ProjectRef::with_key("owned-snapshot-project", dir.path().join("project"), "test");
    memory.remember(&RememberRequest {
        project: project.clone(), text: "Independent snapshot fixture observation.".into(),
        ..Default::default()
    }).unwrap();
    let independent_copy = dir.path().join("independent-before-canary.db");
    memory.snapshot(&independent_copy).unwrap();
    let independent_bytes = std::fs::read(&independent_copy).unwrap();
    let canary = "OWNEDSNAPSHOTREGISTRATIONCANARY1234";
    let record = memory.remember(&RememberRequest {
        project, text: format!("Observed owned snapshot payload {canary}"), ..Default::default()
    }).unwrap();
    memory.connection().execute_batch(
        "CREATE TEMP TRIGGER owned_snapshot_registration_failure BEFORE INSERT ON main.snapshots \
         BEGIN SELECT RAISE(ABORT,'owned snapshot registration failure'); END;"
    ).unwrap();
    let out = dir.path().join("failed-registration.db");
    let error = memory.snapshot(&out).unwrap_err();
    assert!(!error.to_string().is_empty());
    let path = out.to_string_lossy().to_string();
    let tracked: i64 = memory.connection().query_row(
        "SELECT count(*) FROM snapshots WHERE path=?1 AND state IN ('registered','tainted')",
        [&path], |row| row.get(0)
    ).unwrap();
    assert!(!out.exists() || tracked > 0,
            "snapshot error left an unregistered full payload outside the forget inventory");
    memory.connection().execute_batch("DROP TRIGGER owned_snapshot_registration_failure").unwrap();
    let report = memory.forget(&record.id, "owned source withdrawn").unwrap();
    let retained_payload = out.exists() && lifecycle::contains_bytes(Path::new(&path), canary.as_bytes()).unwrap();
    assert!(!report.engine_physical_commit || !retained_payload,
            "forget reported physical completion while its failed snapshot retained the payload");
    if retained_payload {
        assert!(report.snapshots_pending.iter().any(|pending| pending == &path));
    }
    assert_eq!(std::fs::read(&independent_copy).unwrap(), independent_bytes,
               "unrelated registered snapshot was destroyed while handling the failure");
    // Post-copy verify/hash/cleanup failure stages require new agreed hooks: REPAIR-MAP.md.
}
