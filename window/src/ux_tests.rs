//! Regression checks for the actual UI controller; no native processes or UI fixtures.
use super::*;
use backend::PermissionOption;
use diagnostics::{Diagnostic, Kind as DiagKind, Source as DiagSource, Stage as DiagStage};

fn controller() -> (Ui, Receiver<Command>) {
    let home = std::env::temp_dir().join(new_id("fractal-ux"));
    std::fs::create_dir_all(&home).unwrap();
    let (backend, commands) = Backend::test_channel();
    let mut ui = Ui::load(home.clone(), None, Some(home.to_string_lossy().into()), Rc::new(backend));
    ui.apply_event(Event::ConnectionEpoch(1));
    (ui, commands)
}

fn cleanup(ui: Ui) {
    let home = ui.home.clone();
    drop(ui);
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn navigation_commands_preserve_the_destination_draft() {
    let (mut ui, _commands) = controller();
    let codex = ui.state.active_session.clone().unwrap();
    let grok = ui.state.new_session("grok").unwrap();
    ui.draft_changed("Grok unfinished question".into());
    ui.state.select_session(&codex);
    ui.draft_changed("/provider grok".into());
    ui.command("/provider grok");
    assert_eq!(ui.state.active_session.as_deref(), Some(grok.as_str()));
    assert_eq!(ui.active().unwrap().draft, "Grok unfinished question");
    assert!(ui.state.active_project().unwrap().sessions.iter().find(|s| s.id == codex).unwrap().draft.is_empty());
    ui.draft_changed(format!("/session {codex}"));
    ui.state.active_project_mut().unwrap().sessions.iter_mut().find(|s| s.id == codex).unwrap().draft = "Codex unfinished question".into();
    ui.command(&format!("/session {codex}"));
    assert_eq!(ui.active().unwrap().draft, "Codex unfinished question");
    cleanup(ui);
}

#[test]
fn blocked_navigation_does_not_erase_input_or_create_sessions() {
    let (mut ui, _commands) = controller();
    let session = ui.state.active_session.clone();
    let count = ui.state.active_project().unwrap().sessions.len();
    ui.busy = true;
    for command in ["/new", "/session new", "/provider grok"] {
        ui.draft_changed(command.into());
        ui.command(command);
        assert_eq!(ui.active().unwrap().draft, command);
        assert_eq!(ui.state.active_session, session);
        assert_eq!(ui.state.active_project().unwrap().sessions.len(), count);
    }
    cleanup(ui);
}

#[test]
fn reopening_a_project_restores_its_selected_session_and_draft() {
    let (mut ui, _commands) = controller();
    let original = ui.state.active_project().unwrap().path.clone();
    let selected = ui.state.active_session.clone().unwrap();
    ui.state.new_session("grok");
    ui.state.select_session(&selected);
    ui.draft_changed("keep project draft".into());
    let other = ui.home.join("other-project");
    std::fs::create_dir(&other).unwrap();
    assert!(ui.open_project(other.to_string_lossy().into()));
    assert!(ui.open_project(original));
    assert_eq!(ui.state.active_session.as_deref(), Some(selected.as_str()));
    assert_eq!(ui.active().unwrap().draft, "keep project draft");
    assert_eq!(ui.state.active_project().unwrap().sessions.len(), 2);
    cleanup(ui);
}

#[test]
fn queued_events_from_the_old_connection_cannot_change_the_new_session() {
    let (mut ui, _commands) = controller();
    assert!(ui.switch_provider("grok".into()));
    ui.apply_event(Event::SessionReady { native_id: "old-codex-thread".into() });
    ui.apply_event(Event::Disconnected("old process closed".into()));
    assert!(ui.active().unwrap().native_session_id.is_none());
    assert!(ui.active().unwrap().messages.is_empty());
    ui.apply_event(Event::ConnectionEpoch(2));
    ui.apply_event(Event::SessionReady { native_id: "correct-grok-session".into() });
    assert!(ui.connected);
    assert_eq!(ui.active().unwrap().native_session_id.as_deref(), Some("correct-grok-session"));
    cleanup(ui);
}

#[test]
fn permission_semantics_use_kind_not_option_position_or_caption() {
    let mut request = PermissionRequest { id: "opaque".into(), title: "tool".into(), detail: String::new(), options: vec![
        PermissionOption { id: "1".into(), label: "Remember choice".into(), kind: "allow_always".into() },
        PermissionOption { id: "2".into(), label: "No".into(), kind: "reject_once".into() },
        PermissionOption { id: "3".into(), label: "Yes".into(), kind: "allow_once".into() },
    ]};
    assert_eq!(pick_permission_option(&request, "allow-once").as_deref(), Some("3"));
    assert_eq!(pick_permission_option(&request, "deny").as_deref(), Some("2"));
    request.options.retain(|option| option.kind == "allow_always");
    assert!(pick_permission_option(&request, "allow-once").is_none());
    assert!(pick_permission_option(&request, "deny").is_none());
    request.options[0].kind.clear();
    request.options[0].id = "approve_for_all_future_requests".into();
    assert!(pick_permission_option(&request, "allow-once").is_none());
    assert!(pick_permission_option(&request, "deny").is_none());
}

#[test]
fn interrupted_restart_preserves_input_and_marks_partial_output_unknown() {
    let (mut ui, commands) = controller();
    let mut user = ChatMessage::new("you", "you", "unfinished request");
    user.id = "user-interrupted-attempt".into();
    let mut partial = ChatMessage::new("assistant", "Codex", "partial answer");
    partial.status = "streaming".into();
    ui.active_mut().unwrap().messages.extend([user, partial]);
    ui.active_mut().unwrap().in_flight = Some("interrupted-attempt".into());
    ui.save();
    let home = ui.home.clone();
    drop(ui);
    drop(commands);
    let (backend, commands) = Backend::test_channel();
    let restored = Ui::load(home, None, None, Rc::new(backend));
    let session = restored.active().unwrap();
    assert_eq!(session.draft, "unfinished request");
    assert!(session.in_flight.is_none());
    assert_eq!(session.messages[0].status, "unknown");
    assert_eq!(session.messages[1].body, "partial answer");
    assert_eq!(session.messages[1].status, "unknown");
    assert!(session.messages.iter().any(|message| message.role == "notice"));
    assert!(commands.try_iter().all(|command| !matches!(command, Command::Prompt { .. })));
    cleanup(restored);
}

#[test]
fn save_failure_remains_visible_and_retryable() {
    let (mut ui, _commands) = controller();
    std::fs::write(ui.home.join("state"), b"not a directory").unwrap();
    ui.draft_changed("unsaved".into());
    ui.save();
    assert!(ui.dirty);
    assert!(ui.status.contains("сохранить"));
    assert_eq!(ui.active().unwrap().draft, "unsaved");
    cleanup(ui);
}

#[test]
fn late_ack_keeps_the_new_draft_and_normal_completion_closes_progress() {
    let (mut ui, _commands) = controller();
    ui.apply_catalog("codex".into(), vec![ModelChoice { id: "test-model".into(), label: "Test".into(),
        detail: String::new(), efforts: vec![], default_effort: String::new() }], vec![], "test-model".into(), String::new());
    ui.connected = true;
    ui.draft_changed("first request".into());
    ui.submit("first request".into());
    let attempt_id = ui.current_attempt.clone().unwrap();
    assert!(ui.active().unwrap().draft.is_empty());
    ui.draft_changed("next request".into());
    ui.apply_event(Event::TurnStarted { turn_id: "native-turn".into(), attempt_id: attempt_id.clone() });
    assert_eq!(ui.active().unwrap().draft, "next request");
    ui.apply_event(Event::Tool { id: "thought".into(), title: "thought".into(), detail: "progress".into(),
        status: "running".into(), evidence: None });
    ui.apply_event(Event::AssistantDelta { id: "reply".into(), delta: "answer".into() });
    ui.apply_event(Event::TurnDone { attempt_id, status: "completed".into(), detail: String::new() });
    assert!(!ui.busy && ui.active().unwrap().in_flight.is_none());
    assert_eq!(ui.active().unwrap().draft, "next request");
    assert!(ui.active().unwrap().messages.iter().all(|message| !matches!(message.status.as_str(), "pending" | "streaming" | "running")));
    assert_eq!(ui.active().unwrap().messages.iter().filter(|message| message.role == "you").count(), 1);
    assert!(ui.turn_tools[0].evidence.is_none());
    cleanup(ui);
}

fn auth_diagnostic(epoch: u64, attempt: &str) -> Diagnostic {
    let mut diagnostic = Diagnostic::new("codex", epoch);
    diagnostic.stage = DiagStage::Turn;
    diagnostic.source = DiagSource::NativeEvent;
    diagnostic.attempt = Some(attempt.into());
    diagnostic.set_kind(DiagKind::AuthError);
    diagnostic.code = Some(401);
    diagnostic.retrying = true;
    diagnostic
}

#[test]
fn current_system_cause_survives_thoughts_and_clears_on_recovery() {
    let (mut ui, _commands) = controller();
    ui.busy = true;
    ui.current_attempt = Some("attempt-1".into());
    ui.apply_event(Event::Tool {
        id: "thought-1".into(),
        title: "thought".into(),
        detail: "first thought".into(),
        status: "running".into(),
        evidence: None,
    });
    let cause = auth_diagnostic(1, "attempt-1");
    let cause_text = cause.summary();
    ui.apply_event(Event::Diagnostic(cause));
    assert!(ui.status_line().contains("auth error"));
    let session = ui.active().unwrap().clone();
    assert!(ui.process_surface(&session).1.contains("auth error"));

    ui.apply_event(Event::Tool {
        id: "thought-1".into(),
        title: "thought".into(),
        detail: "later thought must not hide the cause".into(),
        status: "running".into(),
        evidence: None,
    });
    let session = ui.active().unwrap().clone();
    let (label, text) = ui.process_surface(&session);
    assert_eq!(label, "Система");
    assert!(text.contains("auth error"), "{text}");
    assert!(!text.contains("later thought"), "{text}");

    let mut service = Diagnostic::new("codex", 1);
    service.source = DiagSource::Stderr;
    service.set_kind(DiagKind::ServiceOutput);
    service.lines = Some(4);
    ui.apply_event(Event::Diagnostic(service));
    let session = ui.active().unwrap().clone();
    assert!(ui.process_surface(&session).1.contains("auth error"));
    assert_eq!(ui.status_line(), cause_text);

    ui.apply_event(Event::TurnDone {
        attempt_id: "attempt-1".into(),
        status: "completed".into(),
        detail: String::new(),
    });
    assert!(ui.active_diagnostic.is_none());
    assert!(!ui.status_line().contains("auth error"));
    cleanup(ui);
}

#[test]
fn stale_epoch_and_old_attempt_diagnostics_cannot_replace_the_current_cause() {
    let (mut ui, _commands) = controller();
    ui.busy = true;
    ui.current_attempt = Some("attempt-2".into());
    ui.apply_event(Event::Diagnostic(auth_diagnostic(0, "attempt-2")));
    assert!(ui.active_diagnostic.is_none());
    assert!(ui.diagnostics.is_empty());

    ui.apply_event(Event::Diagnostic(auth_diagnostic(1, "attempt-1")));
    assert!(ui.active_diagnostic.is_none());
    assert_eq!(ui.diagnostics.len(), 1);

    ui.apply_event(Event::Diagnostic(auth_diagnostic(1, "attempt-2")));
    assert!(ui.active_diagnostic.is_some());
    ui.apply_event(Event::Diagnostic(auth_diagnostic(0, "attempt-2")));
    assert!(ui.active_diagnostic.is_some());
    ui.apply_event(Event::ConnectionEpoch(0));
    assert!(ui.active_diagnostic.is_some());
    assert!(ui.accepting_events);
    cleanup(ui);
}

#[test]
fn busy_thought_provider_cause_through_real_fixture_does_not_leak_or_enter_memory() {
    let (mut ui, commands) = controller();
    let attempt = "attempt-1";
    ui.busy = true;
    ui.current_attempt = Some(attempt.into());
    ui.pending_ctx = Some(TurnContext {
        schema: handoff::SCHEMA,
        at_ms: 1,
        project_id: "probe-project".into(),
        project_path: "C:\\synthetic".into(),
        session_id: "probe-session".into(),
        provider: "codex".into(),
        native_session_id: Some("thread-1".into()),
        model: "test-model".into(),
        effort: "low".into(),
        attempt_id: attempt.into(),
        user_text: "diagnostic isolation probe".into(),
        sent_text: "diagnostic isolation probe".into(),
        capabilities: serde_json::Value::Null,
    });
    ui.handoff = Box::new(handoff::Spool::new(&ui.home));

    let error = r#"{"jsonrpc":"2.0","method":"error","params":{"turnId":"turn-1","willRetry":true,"error":{"message":"SECRET_RPC_SENTINEL","codexErrorInfo":{"responseStreamDisconnected":{"httpStatusCode":401}},"additionalDetails":"SECRET_ADDITIONAL_SENTINEL"}}}"#;
    let events = backend::test_support::run_codex_active_turn_fixture_events(
        &ui.home,
        &[error, r#"{"broken":SECRET_STDOUT_SENTINEL"#],
        &["unknown service SECRET_STDERR_SENTINEL"],
        1,
        "turn-1",
        attempt,
    );
    for event in events {
        ui.apply_event(event);
    }
    assert_eq!(ui.last_turn_status, "unknown");
    assert!(ui.active_diagnostic.is_some());
    let session = ui.active().unwrap().clone();
    assert!(ui.process_surface(&session).1.contains("native CLI"));
    assert!(commands.try_iter().all(|command| !matches!(command, Command::Prompt { .. })));

    ui.save();
    assert!(ui.snapshots.wait_idle(std::time::Duration::from_secs(2)));
    ui.refresh_snapshot_note();
    assert!(!ui.snapshot_fault);
    let snapshot = ui.home.join("diagnostics").join(diagnostics::SNAPSHOT_FILE);
    assert!(snapshot.is_file());
    let bytes = std::fs::read(&snapshot).unwrap();
    assert!(bytes.len() <= diagnostics::SNAPSHOT_MAX_BYTES);
    let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(value["schema"], diagnostics::SCHEMA);
    assert!(value["events"].as_array().unwrap().len() <= diagnostics::HISTORY_CAP);

    let mut stack = vec![ui.home.clone()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let content = std::fs::read(&path).unwrap();
            if !path.starts_with(ui.home.join(diagnostics::SNAPSHOT_DIR)) {
                assert!(!content.windows(b"HTTP 401".len()).any(|bytes| bytes == b"HTTP 401"),
                    "transient native auth diagnostic entered conversation/handoff data: {}", path.display());
            }
            for sentinel in [
                b"SECRET_RPC_SENTINEL".as_slice(),
                b"SECRET_ADDITIONAL_SENTINEL".as_slice(),
                b"SECRET_STDOUT_SENTINEL".as_slice(),
                b"SECRET_STDERR_SENTINEL".as_slice(),
            ] {
                assert!(
                    !content.windows(sentinel.len()).any(|window| window == sentinel),
                    "sentinel leaked into {}",
                    path.display()
                );
            }
        }
    }
    cleanup(ui);
}

#[test]
fn sol_delayed_phase_diagnostics_do_not_resurrect_after_recovery() {
    let (mut ui, _commands) = controller();
    ui.apply_event(Event::SessionReady { native_id: "native-1".into() });
    let mut old = auth_diagnostic(1, "unused");
    old.stage = DiagStage::Handshake;
    old.attempt = None;
    ui.record_diagnostic(old);
    assert!(ui.active_diagnostic.is_none());
    assert_eq!(ui.diagnostics.len(), 1, "safe history still records the old fact");

    ui.busy = true;
    ui.current_attempt = Some("attempt-1".into());
    ui.apply_event(Event::TurnDone { attempt_id: "attempt-1".into(),
        status: "completed".into(), detail: String::new() });
    ui.record_diagnostic(auth_diagnostic(1, "attempt-1"));
    let mut unscoped = auth_diagnostic(1, "unused");
    unscoped.attempt = None;
    ui.record_diagnostic(unscoped);
    assert!(ui.active_diagnostic.is_none(), "late old turn alarm reappeared after success");

    ui.busy = true;
    ui.current_attempt = Some("attempt-2".into());
    ui.apply_event(Event::TurnDone { attempt_id: "attempt-2".into(),
        status: "failed".into(), detail: "synthetic failure".into() });
    ui.record_diagnostic(auth_diagnostic(1, "attempt-2"));
    assert!(ui.status_line().contains("auth error"), "late failure cause was lost");
    cleanup(ui);
}

#[test]
fn sol_generic_eof_and_exit_do_not_hide_a_known_system_error() {
    let (mut ui, _commands) = controller();
    ui.busy = true;
    ui.current_attempt = Some("attempt-1".into());
    ui.record_diagnostic(auth_diagnostic(1, "attempt-1"));
    for kind in [DiagKind::Retry, DiagKind::Eof, DiagKind::Exit] {
        let mut event = Diagnostic::new("codex", 1);
        event.stage = DiagStage::Turn;
        event.attempt = Some("attempt-1".into());
        event.set_kind(kind);
        ui.record_diagnostic(event);
    }
    assert!(ui.status_line().contains("auth error"));
    ui.apply_event(Event::TurnDone { attempt_id: "attempt-1".into(),
        status: "completed".into(), detail: String::new() });
    assert!(ui.active_diagnostic.is_none());
    cleanup(ui);
}

#[test]
fn sol_unproven_rpc_origin_cannot_replace_the_new_attempt_cause() {
    let (mut ui, _commands) = controller();
    ui.busy = true;
    ui.current_attempt = Some("new-attempt".into());
    ui.record_diagnostic(auth_diagnostic(1, "new-attempt"));
    let mut old = Diagnostic::new("codex", 1);
    old.stage = DiagStage::Turn;
    old.source = DiagSource::Rpc;
    old.history_only = true;
    old.set_kind(DiagKind::RpcError);
    ui.record_diagnostic(old);
    assert!(ui.status_line().contains("auth error"));
    assert_eq!(ui.diagnostics.len(), 2);
    assert!(ui.diagnostics.back().unwrap().history_only);
    cleanup(ui);
}

#[test]
fn sol_diagnostic_updates_do_not_dirty_state_and_mailbox_loss_is_counted_once() {
    let (mut ui, commands) = controller();
    ui.busy = true;
    ui.current_attempt = Some("attempt-1".into());
    ui.dirty = false;
    ui.apply_diagnostic_batch(diagnostics::DiagBatch {
        events: vec![auth_diagnostic(1, "attempt-1")], lost: 7,
    });
    assert_eq!(ui.diagnostics_lost, 7);
    assert!(ui.diagnostics.iter().all(|event| event.kind != DiagKind::QueueLoss),
        "cross-provider mailbox loss was attributed to the current native provider");
    assert!(!ui.dirty, "diagnostic-only update would trigger synchronous state I/O");
    assert!(ui.active().unwrap().messages.is_empty());
    ui.clear_diagnostic();
    assert!(!ui.dirty);
    assert!(commands.try_iter().all(|command| !matches!(command, Command::Prompt { .. })));
    cleanup(ui);
}

#[test]
fn sol_real_snapshot_io_failure_is_visible_without_new_native_input() {
    let (mut ui, _commands) = controller();
    std::fs::write(ui.home.join(diagnostics::SNAPSHOT_DIR), b"unavailable directory").unwrap();
    ui.busy = true;
    ui.current_attempt = Some("attempt-1".into());
    ui.dirty = false;
    ui.record_diagnostic(auth_diagnostic(1, "attempt-1"));
    assert!(ui.snapshots.wait_idle(Duration::from_secs(2)));
    assert!(ui.refresh_snapshot_note(), "async failure did not request a UI refresh");
    let text = ui.process_surface(ui.active().unwrap()).1;
    assert!(text.contains("auth error") && text.contains(diagnostics::SNAPSHOT_FAULT_LABEL));
    assert!(!text.contains(&ui.home.to_string_lossy().to_string()), "OS/path details reached the UI");
    assert!(!ui.dirty);
    cleanup(ui);
}

struct CountingSink {
    calls: std::sync::atomic::AtomicU64,
}

impl diagnostics::SnapshotCommit for CountingSink {
    fn commit(&self, _bytes: &[u8]) -> std::io::Result<()> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Err(std::io::Error::other("synthetic snapshot failure"))
    }
}

#[test]
fn unavailable_snapshot_stays_visible_and_does_not_hide_the_cause_or_retry() {
    let calls = std::sync::Arc::new(CountingSink {
        calls: std::sync::atomic::AtomicU64::new(0),
    });
    install_snapshot_worker_for_test(diagnostics::SnapshotWorker::with_commit(calls.clone()));
    let (mut ui, _commands) = controller();
    ui.busy = true;
    ui.current_attempt = Some("attempt-1".into());
    ui.apply_event(Event::Diagnostic(auth_diagnostic(1, "attempt-1")));
    for n in 0..12u64 {
        let mut event = Diagnostic::new("codex", 1);
        event.seq = n;
        event.source = DiagSource::Stderr;
        event.set_kind(DiagKind::ServiceOutput);
        event.lines = Some(1);
        ui.apply_event(Event::Diagnostic(event));
    }
    assert!(ui.snapshots.wait_idle(std::time::Duration::from_secs(2)));
    ui.refresh_snapshot_note();
    let seen = calls.calls.load(std::sync::atomic::Ordering::SeqCst);
    assert!(seen >= 1 && seen <= 13, "{seen}");
    let session = ui.active().unwrap().clone();
    let text = ui.process_surface(&session).1;
    assert!(text.contains("auth error"), "{text}");
    assert!(text.contains(diagnostics::SNAPSHOT_FAULT_LABEL), "{text}");
    assert!(ui.status_line().contains("auth error"));
    std::thread::sleep(std::time::Duration::from_millis(40));
    assert_eq!(calls.calls.load(std::sync::atomic::Ordering::SeqCst), seen);
    cleanup(ui);
}

struct HoldingSink {
    hold: std::sync::Mutex<bool>,
    cv: std::sync::Condvar,
}

impl diagnostics::SnapshotCommit for HoldingSink {
    fn commit(&self, _bytes: &[u8]) -> std::io::Result<()> {
        let mut hold = self.hold.lock().unwrap();
        while *hold {
            hold = self.cv.wait(hold).unwrap();
        }
        Ok(())
    }
}

#[test]
fn slow_snapshot_sink_keeps_the_controller_responsive() {
    let gate = std::sync::Arc::new(HoldingSink {
        hold: std::sync::Mutex::new(true),
        cv: std::sync::Condvar::new(),
    });
    install_snapshot_worker_for_test(diagnostics::SnapshotWorker::with_commit(gate.clone()));
    let (mut ui, _commands) = controller();
    ui.busy = true;
    ui.current_attempt = Some("attempt-1".into());
    let started = std::time::Instant::now();
    ui.apply_event(Event::Diagnostic(auth_diagnostic(1, "attempt-1")));
    for n in 0..20u64 {
        let mut event = Diagnostic::new("codex", 1);
        event.seq = n;
        event.set_kind(DiagKind::ServiceOutput);
        event.lines = Some(1);
        ui.apply_event(Event::Diagnostic(event));
    }
    assert!(
        started.elapsed() < std::time::Duration::from_millis(500),
        "snapshot submit stalled the controller: {:?}",
        started.elapsed()
    );
    let session = ui.active().unwrap().clone();
    assert!(ui.process_surface(&session).1.contains("auth error"));
    let home = ui.home.clone();
    let started = std::time::Instant::now();
    drop(ui);
    assert!(
        started.elapsed() < std::time::Duration::from_millis(500),
        "stopping waited on the snapshot sink: {:?}",
        started.elapsed()
    );
    *gate.hold.lock().unwrap() = false;
    gate.cv.notify_all();
    std::thread::sleep(std::time::Duration::from_millis(50));
    let _ = std::fs::remove_dir_all(home);
}

fn drive_native(ui: &mut Ui, events: &Receiver<Event>, done: impl Fn(&Ui) -> bool, stop_on_tool: bool) {
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut stop_sent = false;
    while !done(ui) {
        assert!(Instant::now() < deadline, "native timeout: {}", ui.status);
        match events.recv_timeout(Duration::from_millis(100)) {
            Ok(event) => ui.apply_event(event),
            Err(mpsc::RecvTimeoutError::Timeout) => {},
            Err(error) => panic!("native channel closed: {error}"),
        }
        if stop_on_tool && !stop_sent && (!ui.permissions.is_empty() || ui.turn_tools.iter().any(|tool|
            !tool.name.eq_ignore_ascii_case("thought") && !tool.name.eq_ignore_ascii_case("reasoning") &&
            matches!(tool.status.as_str(), "running" | "in_progress" | "pending"))) {
            ui.stop();
            stop_sent = true;
        } else if !stop_on_tool {
            if let Some(permission) = ui.current_permission() {
                assert!(permission.detail.contains("probe.txt"), "unexpected permission outside fixture: {}", permission.detail);
                assert!(pick_permission_option(permission, "allow-once").is_some(), "no once-only permission");
                ui.answer_permission("allow-once".into());
            }
        }
    }
    if stop_on_tool { assert!(stop_sent, "no active tool/permission to interrupt"); }
}

#[test]
#[ignore = "explicit isolated native UX verification: real tool, stop and resume on installed CLIs"]
fn native_controller_tools_stop_and_resume() {
    let home = PathBuf::from(std::env::var("FRACTAL_UX_PROBE_HOME").expect("explicit scoped home required"));
    let allowed = PathBuf::from(r"C:\Users\admin\fractal\dev\sol\ux-runtime-check-20261112");
    assert!(home.is_absolute() && home.starts_with(&allowed) && home != allowed && !home.exists());
    std::fs::create_dir_all(&home).unwrap();
    let project = home.join("project");
    std::fs::create_dir(&project).unwrap();
    let marker = new_id("UX_CANARY");
    std::fs::write(project.join("probe.txt"), &marker).unwrap();
    let (mut ui, events) = Ui::new(home.clone(), None, Some(project.to_string_lossy().into()));
    let mut results = Vec::new();
    let mut native_ids = HashMap::new();
    for provider in PROVIDERS {
        assert!(ui.switch_provider(provider.into()));
        drive_native(&mut ui, &events, |ui| ui.connected && ui.selection_valid, false);
        if let Some(model) = ui.models.iter().find(|model| match provider {
            "codex" => model.id == "gpt-6.1-sol",
            "grok" => model.id == "grok-4.7",
            _ => model.id.contains("deepseek-v4-flash"),
        }).map(|model| model.id.clone()) { ui.model_picked(model); }
        if ui.efforts.iter().any(|effort| effort.id == "low") { ui.effort_picked("low".into()); }
        let prompt = "Read the existing file probe.txt in this project with a real file/command tool. Reply with its exact contents only. Do not read any other path or write files. This scoped read is authorized; request permission if needed.";
        ui.draft_changed(prompt.into());
        ui.submit(prompt.into());
        drive_native(&mut ui, &events, |ui| ui.turn_finished, false);
        let read = serde_json::json!({"provider":provider,"phase":"tool-read","status":ui.last_turn_status,
            "reply":ui.turn_assistant,"tools":ui.turn_tools,"model":ui.active().unwrap().model,"effort":ui.active().unwrap().effort});
        results.push(read.clone());
        std::fs::write(home.join("progress.json"), serde_json::to_vec_pretty(&results).unwrap()).unwrap();
        assert_eq!(ui.last_turn_status, "completed", "{read}");
        assert!(ui.turn_assistant.contains(&marker), "{read}");
        assert!(ui.turn_tools.iter().any(|tool| !tool.name.eq_ignore_ascii_case("thought") && !tool.name.eq_ignore_ascii_case("reasoning")), "{read}");
        native_ids.insert(provider.to_string(), ui.active().unwrap().native_session_id.clone().unwrap());
        let prompt = "Run exactly one shell command in this Windows project: powershell.exe -NoProfile -Command \"Start-Sleep -Seconds 20; Write-Output UX_STOP_SENTINEL\". Do not inspect other paths or edit files. This scoped test is authorized. Request approval if needed.";
        ui.submit(prompt.into());
        drive_native(&mut ui, &events, |ui| ui.turn_finished, true);
        let stop = serde_json::json!({"provider":provider,"phase":"stop","status":ui.last_turn_status,
            "detail":ui.last_turn_detail,"busy":ui.busy,"stopping":ui.stopping,"pendingPermissions":ui.permissions.len()});
        results.push(stop.clone());
        std::fs::write(home.join("progress.json"), serde_json::to_vec_pretty(&results).unwrap()).unwrap();
        assert!(matches!(ui.last_turn_status.as_str(), "cancelled" | "interrupted"), "{stop}");
        assert!(!ui.busy && !ui.stopping && ui.permissions.is_empty(), "{stop}");
        ui.draft_changed(format!("draft-{provider}"));
        ui.save();
    }
    ui.backend.shutdown();
    drop(ui);
    let (mut ui, events) = Ui::new(home.clone(), None, None);
    for provider in PROVIDERS {
        assert!(ui.switch_provider(provider.into()));
        drive_native(&mut ui, &events, |ui| ui.connected && ui.selection_valid, false);
        let native = ui.active().unwrap().native_session_id.clone().unwrap();
        let resume = serde_json::json!({"provider":provider,"phase":"resume","sameNativeSession":native_ids[provider]==native,
            "draft":ui.active().unwrap().draft,"models":ui.models.len()});
        results.push(resume.clone());
        std::fs::write(home.join("progress.json"), serde_json::to_vec_pretty(&results).unwrap()).unwrap();
        assert_eq!(native_ids[provider], native, "{resume}");
        assert_eq!(ui.active().unwrap().draft, format!("draft-{provider}"));
        assert!(!ui.active().unwrap().messages.iter().any(|message| message.body.contains("Предыдущий запуск завершился во время хода")),
            "a cleanly completed/cancelled turn must not become an interrupted restart");
    }
    ui.backend.shutdown();
    ui.save();
    std::fs::write(home.join("result.json"), serde_json::to_vec_pretty(&serde_json::json!({"scope":"real UI controller and native CLIs; isolated fixture only","checks":results})).unwrap()).unwrap();
}
