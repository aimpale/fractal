use fractal_mem::*;
use tempfile::TempDir;

#[test]
fn host_session_separates_prepare_start_capture_and_finish() {
    let dir = TempDir::new().unwrap();
    let mem = Memory::open(dir.path().join("store.db")).unwrap();
    let project = ProjectRef::for_path(dir.path().join("p"));
    let mut host = HostSession::new(mem, project.clone(), "s1", "codex");
    let first = host
        .prepare("Запомни: предпочитаю короткие отчёты.")
        .unwrap();
    assert!(first.is_none());
    // Prepared, not delivered: effects are unconfirmed, with no captured claims.
    let unconfirmed = host.finish(Outcome::Success, "test").unwrap().unwrap();
    assert_eq!(unconfirmed.state,"unknown");
    assert_eq!(unconfirmed.delivery_state,"unconfirmed");
    assert!(unconfirmed.created_ids.is_empty());
    host.prepare("Запомни: предпочитаю короткие отчёты.").unwrap();
    host.started().unwrap();
    host.assistant("ok");
    let done = host.finish(Outcome::Success, "observed").unwrap().unwrap();
    assert!(!done.created_ids.is_empty());

    let block = host
        .memory_mut()
        .recall(&RecallRequest {
            project: project.clone(),
            query: "какие отчёты".into(),
            ..Default::default()
        })
        .unwrap();
    assert!(block.text.contains("короткие отчёты"), "{block:?}");

    // Unknown external result is recorded without capturing a new success.
    host.prepare("Запомни: uncertain outcome").unwrap();
    host.started().unwrap();
    let unknown = host.finish(Outcome::Unknown, "no final event").unwrap().unwrap();
    assert!(unknown.created_ids.is_empty());
    assert_eq!(unknown.state, "unknown");
}
