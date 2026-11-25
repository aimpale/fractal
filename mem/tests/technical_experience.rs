//! Registered command failure, cwd and cause, read before the next matching action.
//! Ordinary recall does not surface the hint. The event id is the tool event.

use fractal_mem::*;

const CAUSE: &str = "ModuleNotFoundError: No module named 'pytest'";
const OTHER_CAUSE: &str = "ModuleNotFoundError: No module named 'pytest_cov'";
const COMMAND: &str = "python -m pytest tests/test_app.py";
const REMEDY: &str = "py -3 -m pytest tests/test_app.py";
const CWD_A: &str = "C:\\work\\checkout-a";
const CWD_B: &str = "C:\\work\\checkout-b";
const EVENT: &str = "attempt-1/tool/call-1";

fn open() -> (tempfile::TempDir, HostSession, ProjectRef) {
    let dir = tempfile::tempdir().unwrap();
    let memory = Memory::open(dir.path().join("store.db")).unwrap();
    let project = ProjectRef::with_key("checkout", dir.path().join("project"), "checkout");
    let host = HostSession::new(memory, project.clone(), "session", "codex");
    (dir, host, project)
}

fn observation(event: &str, command: &str, success: bool, exit_code: Option<i32>, output: &str) -> ToolObservation {
    ToolObservation {
        id: event.into(),
        tool: "shell".into(),
        command: command.into(),
        success,
        exit_code,
        output: output.into(),
        source_event_id: event.into(),
        ..Default::default()
    }
}

fn turn(host: &mut HostSession, prompt: &str, cwd: &str, tools: Vec<ToolObservation>) {
    host.prepare(prompt).unwrap();
    host.started().unwrap();
    if !cwd.is_empty() {
        host.set_episode_cwd(cwd);
    }
    for tool in tools {
        host.tool(tool);
    }
    host.finish(Outcome::Success, "tool outcomes observed").unwrap();
}

fn action(cwd: &str, cause: &str) -> NextAction {
    NextAction {
        command: COMMAND.into(),
        cwd: cwd.into(),
        cause: cause.into(),
    }
}

fn hint(host: &HostSession, project: &ProjectRef, cwd: &str, cause: &str) -> Option<HotHint> {
    host.memory().hot_hint_before_action(project, &action(cwd, cause)).unwrap()
}

#[test]
fn hint_waits_for_the_next_matching_action_and_keeps_the_tool_event() {
    let (_dir, mut host, project) = open();
    turn(
        &mut host,
        "run the test",
        CWD_A,
        vec![
            observation(EVENT, COMMAND, false, Some(1), CAUSE),
            observation("attempt-1/tool/call-2", REMEDY, true, Some(0), ""),
        ],
    );

    let prepared = host
        .prepare(&format!("{COMMAND}\n{CAUSE}"))
        .unwrap()
        .unwrap_or_default();
    assert!(!prepared.contains("Only this command"), "{prepared}");
    assert!(!prepared.contains("[Fractal hot hint]"), "{prepared}");
    host.finish(Outcome::Cancelled, "barrier turn cancelled before a tool").unwrap();

    let matched = hint(&host, &project, CWD_A, CAUSE).expect("hint before the repeated command");
    assert_eq!(matched.schema, HOT_SCHEMA);
    assert_eq!(matched.event_id, EVENT);
    assert_eq!(matched.command, COMMAND);
    assert_eq!(matched.cwd, CWD_A);
    assert_eq!(matched.cause, CAUSE);
    assert_eq!(matched.outcome, "failure");
    assert!(matched.condition.contains("same cwd"), "{}", matched.condition);
    assert!(matched.exception.contains("another cwd"), "{}", matched.exception);
    assert!(matched.exception.contains("withdrawn"), "{}", matched.exception);
    assert!(matched.why_selected.contains(EVENT), "{}", matched.why_selected);
    assert!(matched.why_selected.contains(&matched.revision.to_string()));
    assert!(matched.text.contains(COMMAND));
    assert!(matched.text.contains(CWD_A));
    assert!(matched.text.contains(CAUSE));
    assert!(matched.text.contains(EVENT));
    assert!(matched.text.contains(REMEDY));
    assert!(hint(&host, &project, "c:/work/checkout-a", CAUSE).is_some());
    assert!(hint(&host, &project, CWD_B, CAUSE).is_none());
    assert!(hint(&host, &project, CWD_A, OTHER_CAUSE).is_none());

    let hot_rows: i64 = host
        .memory()
        .connection()
        .query_row(
            "SELECT COUNT(*) FROM memories WHERE conditions LIKE 'hot:v1|%' AND status='active'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(hot_rows, 1);
    let stored_event: String = host
        .memory()
        .connection()
        .query_row(
            "SELECT source_event_id FROM memories WHERE conditions LIKE 'hot:v1|%'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stored_event, EVENT);
    let assistant_hits: i64 = host
        .memory()
        .connection()
        .query_row(
            "SELECT COUNT(*) FROM events WHERE kind='assistant' AND content LIKE '%Only this command%'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(assistant_hits, 0);
    let tool_events: i64 = host
        .memory()
        .connection()
        .query_row("SELECT COUNT(*) FROM events WHERE id=?1", [EVENT], |row| row.get(0))
        .unwrap();
    assert_eq!(tool_events, 1);
}

#[test]
fn another_checkout_and_a_withdrawn_basis_are_not_active() {
    let (_dir, mut host, project) = open();
    turn(
        &mut host,
        "run the test",
        CWD_A,
        vec![observation(EVENT, COMMAND, false, Some(1), CAUSE)],
    );
    assert!(hint(&host, &project, CWD_A, CAUSE).is_some());
    let other = ProjectRef::with_key("other-checkout", project.path.join("other"), "other");
    assert!(hint(&host, &other, CWD_A, CAUSE).is_none());

    let uid: String = host
        .memory()
        .connection()
        .query_row("SELECT uid FROM events WHERE id=?1", [EVENT], |row| row.get(0))
        .unwrap();
    host.memory_mut().forget_event(&uid, "basis withdrawn").unwrap();
    assert!(hint(&host, &project, CWD_A, CAUSE).is_none());
}

#[test]
fn the_same_command_succeeding_retires_the_hint() {
    let (_dir, mut host, project) = open();
    turn(
        &mut host,
        "run the test",
        CWD_A,
        vec![observation(EVENT, COMMAND, false, Some(1), CAUSE)],
    );
    assert!(hint(&host, &project, CWD_A, CAUSE).is_some());
    turn(
        &mut host,
        "run the test again",
        CWD_A,
        vec![observation("attempt-2/tool/call-9", COMMAND, true, Some(0), "")],
    );
    assert!(hint(&host, &project, CWD_A, CAUSE).is_none());
    let stale: i64 = host
        .memory()
        .connection()
        .query_row(
            "SELECT COUNT(*) FROM memories WHERE conditions LIKE 'hot:v1|%' AND status='stale'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stale, 1);
}

#[test]
fn replaying_the_same_tool_event_keeps_one_hint_and_the_original_id() {
    let (_dir, mut host, project) = open();
    turn(
        &mut host,
        "run the test",
        CWD_A,
        vec![observation(EVENT, COMMAND, false, Some(1), CAUSE)],
    );
    turn(
        &mut host,
        "same delivery again",
        CWD_A,
        vec![observation(EVENT, COMMAND, false, Some(1), CAUSE)],
    );
    let rows: i64 = host
        .memory()
        .connection()
        .query_row(
            "SELECT COUNT(*) FROM memories WHERE conditions LIKE 'hot:v1|%'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(rows, 1);
    let matched = hint(&host, &project, CWD_A, CAUSE).unwrap();
    assert_eq!(matched.event_id, EVENT);
    let events: i64 = host
        .memory()
        .connection()
        .query_row("SELECT COUNT(*) FROM events WHERE id=?1", [EVENT], |row| row.get(0))
        .unwrap();
    assert_eq!(events, 1);
}

#[test]
fn ordinary_preference_recall_does_not_include_the_hot_hint() {
    let (_dir, mut host, project) = open();
    turn(&mut host, "мне нравится краткий вывод в начале отчёта", "", Vec::new());
    turn(
        &mut host,
        "run the test",
        CWD_A,
        vec![observation(EVENT, COMMAND, false, Some(1), CAUSE)],
    );
    let ordinary = host
        .memory()
        .recall(&RecallRequest {
            project: project.clone(),
            query: "мне нравится краткий вывод в начале отчёта".into(),
            ..Default::default()
        })
        .unwrap();
    assert!(ordinary.text.contains("краткий") || ordinary.text.contains("нравится"), "{}", ordinary.text);
    assert!(!ordinary.text.contains("Only this command"), "{}", ordinary.text);
    assert!(ordinary.memory_ids.iter().all(|id| {
        load_memory(host.memory().connection(), id)
            .map(|record| !record.conditions.starts_with("hot:v1|"))
            .unwrap_or(false)
    }));
    let by_command = host
        .memory()
        .recall(&RecallRequest {
            project: project.clone(),
            query: format!("{COMMAND} {CAUSE}"),
            ..Default::default()
        })
        .unwrap();
    assert!(!by_command.text.contains("Only this command"));
    assert!(hint(&host, &project, CWD_A, CAUSE).is_some());
}

#[test]
fn unknown_outcome_does_not_register_a_hint() {
    let (_dir, mut host, project) = open();
    turn(
        &mut host,
        "run the test",
        CWD_A,
        vec![observation("attempt-x/tool/call-x", COMMAND, false, None, CAUSE)],
    );
    assert!(hint(&host, &project, CWD_A, CAUSE).is_none());
}
