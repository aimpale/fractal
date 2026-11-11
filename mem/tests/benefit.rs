use fractal_mem::*;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

#[derive(Debug)]
struct Run {
    success: bool,
    exit: Option<i32>,
    output: String,
}

fn run(cwd: &Path, command: &str) -> Run {
    #[cfg(windows)]
    let out = Command::new("cmd.exe")
        .args(["/C", command])
        .current_dir(cwd)
        .output()
        .unwrap();
    #[cfg(not(windows))]
    let out = Command::new("sh")
        .args(["-c", command])
        .current_dir(cwd)
        .output()
        .unwrap();
    Run {
        success: out.status.success(),
        exit: out.status.code(),
        output: String::from_utf8_lossy(&out.stdout).to_string()
            + &String::from_utf8_lossy(&out.stderr),
    }
}

fn mem(dir: &TempDir) -> Memory {
    Memory::open(dir.path().join("store.db")).unwrap()
}

fn begin(m: &mut Memory, project: &ProjectRef, prompt: &str, consumer: &str, session: &str) -> PreparedTurn {
    let b = m
        .begin_turn(&BeginTurn {
            project: project.clone(),
            prompt: prompt.into(),
            consumer: consumer.into(),
            session_key: session.into(),
            ..Default::default()
        })
        .unwrap();
    m.mark_delivered(&b.turn_id, b.revision).unwrap();
    b
}

#[test]
fn a_real_observed_recovery_is_recalled_and_applied_to_a_related_case() {
    let root = TempDir::new().unwrap();
    let case1 = root.path().join("case1");
    let case2 = root.path().join("case2");
    let case3 = root.path().join("case3");
    std::fs::create_dir_all(&case1).unwrap();
    std::fs::create_dir_all(&case2).unwrap();
    std::fs::create_dir_all(&case3).unwrap();

    // Real observations: a missing file fails, then the concrete remediation
    // command succeeds in the same project.
    let failed = run(&case1, "type marker.txt");
    assert!(!failed.success, "{failed:?}");
    assert!(!case1.join("marker.txt").exists());
    let recovered = run(&case1, "echo ok>marker.txt");
    assert!(recovered.success, "{recovered:?}");
    assert!(case1.join("marker.txt").exists());

    let mut m = mem(&root);
    let p = ProjectRef::for_path(&case1);
    let b = begin(&mut m, &p, "Разбери ошибку type marker.txt", "codex", "s1");
    let completion = m
        .complete_turn(&TurnCompletion {
            turn_id: b.turn_id.clone(),
            expected_revision: b.revision + 1,
            outcome: Outcome::Success,
            user_message: Some("Проверь ошибку type marker.txt".into()),
            user_authority: false,
            assistant_text: "The command failed, then the file was created.".into(),
            tool_results: vec![
                ToolObservation {
                    id: "real-fail".into(),
                    tool: "shell".into(),
                    command: "type marker.txt".into(),
                    success: false,
                    exit_code: failed.exit,
                    output: failed.output.chars().take(400).collect(),
                    error_signature: "missing-file:marker.txt".into(),
                    source_event_id: "real-fail".into(),
                },
                ToolObservation {
                    id: "real-fix".into(),
                    tool: "shell".into(),
                    command: "echo ok>marker.txt".into(),
                    success: true,
                    exit_code: recovered.exit,
                    output: recovered.output.chars().take(400).collect(),
                    error_signature: String::new(),
                    source_event_id: "real-fix".into(),
                },
            ],
            ..Default::default()
        })
        .unwrap();
    let lesson_id = completion
        .created_ids
        .iter()
        .find(|id| {
            load_memory(m.connection(), id)
                .map(|r| r.kind == "lesson")
                .unwrap_or(false)
        })
        .cloned()
        .expect("automatic lesson from real tool observations");

    // New related case, new session and a different CLI. No manual seed.
    let p2 = ProjectRef::with_key(p.key.clone(), &case2, "case2");
    let b2 = begin(&mut m, &p2, "type marker.txt missing again", "grok", "s2");
    let block = b2.block.as_ref().expect("recall block");
    assert!(block.text.contains("Recovery observed"), "{block:?}");
    assert!(block.text.contains("echo ok>marker.txt"), "{block:?}");
    assert!(block.memory_ids.contains(&lesson_id));

    // Deterministic consumer: use the observed successful command from memory.
    let marker = "later command `";
    let start = block.text.find(marker).expect("remedy command") + marker.len();
    let end = block.text[start..].find('`').expect("closing tick") + start;
    let remedy = &block.text[start..end];
    let applied = run(&case2, remedy);
    assert!(applied.success, "remedy failed: {applied:?}");
    let verified = run(&case2, "type marker.txt");
    assert!(verified.success, "{verified:?}");
    m.mark_applied(&b2.turn_id, &lesson_id, "observed tool result", Some(true))
        .unwrap();
    let _ = m.complete_turn(&TurnCompletion {
        turn_id: b2.turn_id.clone(),
        expected_revision: b2.revision + 1,
        outcome: Outcome::Success,
        user_message: Some("type marker.txt missing again".into()),
        user_authority: false,
        assistant_text: "used remembered recovery".into(),
        tool_results: vec![ToolObservation {
            id: "real-fix-2".into(),
            tool: "shell".into(),
            command: "echo ok>marker.txt".into(),
            success: true,
            exit_code: Some(0),
            output: String::new(),
            error_signature: String::new(),
            source_event_id: "real-fix-2".into(),
        }],
        ..Default::default()
    })
    .unwrap();

    // Comparable control with no memory: the same starting command still fails.
    let control_dir = TempDir::new().unwrap();
    let mut control = mem(&control_dir);
    let cp = ProjectRef::for_path(&case3);
    let cb = begin(&mut control, &cp, "type marker.txt missing again", "dsh", "s3");
    assert!(cb.block.is_none(), "control must not receive memory");
    let control_run = run(&case3, "type marker.txt");
    assert!(!control_run.success, "control unexpectedly succeeded");

    // A superficially similar but inapplicable case does not receive this lesson.
    let unrelated = m
        .begin_turn(&BeginTurn {
            project: p2,
            prompt: "network socket timeout in the proxy".into(),
            consumer: "dsh".into(),
            session_key: "s4".into(),
            ..Default::default()
        })
        .unwrap();
    let unrelated_text = unrelated.block.map(|b| b.text).unwrap_or_default();
    assert!(!unrelated_text.contains("marker.txt"), "{unrelated_text}");
}
