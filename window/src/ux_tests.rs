//! Renderer/projection regressions that do not start native processes.
//!
//! Pre-r4 screenshot geometry is preserved byte-for-byte at
//! C:/Users/admin/Desktop/не удалять/Fractal-история/ui-tests-r4-20261118/
//! ux_tests.ce514a9.original.rs (SHA256 in ARCHIVE-MAP.json). The delivered
//! r4 AppWindow uses Shell/ChatState instead of the old workbench geometry API.

use super::*;
mod provider_switch;
mod release_diagnostics;

#[test]
fn optional_memory_error_keeps_completed_status_but_explicit_read_reports_error() {
    Headless::install();
    let mut fixture = ViewerFixture::new();
    let session = fixture.ui.active_id().unwrap();
    fixture.ui.status = "Готово".into();
    fixture.ui.last_rule.insert(session.clone(), fractal_execution::handoff::E1Revision {
        source_id: "source".into(), memory_id: "rule".into(), revision: 1,
    });

    fn reject_memory(fixture: &mut ViewerFixture) -> String {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            assert!(Instant::now() < deadline, "memory request did not reach actual fixture peer");
            let Ok(event) = fixture.server.incoming.recv_timeout(Duration::from_millis(20)) else { continue; };
            let fractal_execution::ipc::ServerIncoming::Command { command, reply, .. } = event else { continue; };
            let memory = command.op == OP_MEMORY_STATE;
            let receipt = if memory {
                fractal_execution::CommandReceipt::rejected(&command.request_id, &command.op, 2,
                    "memory_unavailable", "memory store is not ready")
            } else {
                fractal_execution::CommandReceipt::accepted(&command.request_id, &command.op, 2, "fixture read")
            };
            let snapshot = (command.op == "snapshot").then(|| fixture.ui.snapshot.clone());
            reply.send(fractal_execution::protocol::WireReply {
                protocol: PROTOCOL, kind: "reply".into(), receipt, snapshot_seq: 2, snapshot,
            }).unwrap();
            if memory { return command.request_id; }
        }
    }

    fixture.ui.refresh_optional_memory_state(&session);
    let optional = reject_memory(&mut fixture);
    let deadline = Instant::now() + Duration::from_secs(3);
    while fixture.ui.optional_memory_requests.contains(&optional) {
        fixture.ui.poll_host();
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(fixture.ui.status, "Готово", "auxiliary failure cannot claim the sent task was withheld");
    assert!(!fixture.ui.last_rule.contains_key(&session), "an unavailable refresh must invalidate a stale correction address");

    fixture.ui.memory_view();
    let explicit = reject_memory(&mut fixture);
    let deadline = Instant::now() + Duration::from_secs(3);
    while fixture.ui.pending.contains_key(&explicit) {
        fixture.ui.poll_host();
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(fixture.ui.status.contains("memory_unavailable"), "explicit user read keeps its real error");
    assert!(!fixture.ui.status.contains("ввод сохранён"));
}
use std::cell::RefCell;
use std::rc::Rc;

#[test]
fn fresh_home_requests_one_clean_no_project_conversation() {
    let fresh = AppState::fresh();
    let payload = clean_tab_payload(&fresh).expect("fresh home opens one tab");
    assert_eq!(payload["provider"], "codex");
    assert!(payload["project_id"].is_null(), "launch tab has no project");

    let mut project = AppState::fresh();
    project.ensure_project(std::path::Path::new("C:\\synthetic-project"));
    assert!(clean_tab_payload(&project).is_none(), "explicit project launch keeps its existing flow");

    let mut existing = AppState::fresh();
    existing.new_unbound_session("codex");
    assert!(clean_tab_payload(&existing).is_none(), "existing history keeps its own selection");
}

#[test]
fn model_activation_filters_the_public_catalog_without_losing_its_rows() {
    let models = vec![
        ModelChoice { id:"public-a".into(), label:"A".into(), detail:String::new(), efforts:vec![], default_effort:String::new() },
        ModelChoice { id:"public-b".into(), label:"B".into(), detail:String::new(), efforts:vec![], default_effort:String::new() },
    ];
    assert_eq!(enabled_models(&models, None).len(), 2, "initial activation covers available public models");
    let disabled = HashSet::from(["public-b".to_string()]);
    let active = enabled_models(&models, Some(&disabled));
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].id, "public-a");
    let settings = model_setting_rows(&models, Some(&disabled));
    assert_eq!(settings.len(), 2, "the settings catalogue retains the disabled public row");
    assert!(settings.iter().any(|row| row.id == "public-b" && row.title.contains("выключена")));
    assert!(settings.iter().any(|row| row.id == "public-a" && row.title.contains("включена")));
}

#[test]
fn multiple_memory_rules_never_silently_use_the_first_revision() {
    let rule = |id: &str, revision: i64| fractal_execution::handoff::E1Revision {
        source_id:"source".into(), memory_id:id.into(), revision,
    };
    assert!(single_rule_revision(&[]).is_none());
    let one = [rule("one", 1)];
    assert_eq!(single_rule_revision(&one).unwrap().memory_id, "one");
    let several = [rule("one", 1), rule("two", 1)];
    assert!(single_rule_revision(&several).is_none(), "a correction target is never guessed from revisions[0]");
}

#[test]
fn gui_return_identity_rejects_wrong_session_terminal_or_epoch() {
    let pending = TerminalReturn {
        session_id: "A".into(), step: TerminalStep::Confirm, request_id: "confirm".into(),
        host_epoch: 1, terminal_id: "T-A".into(),
        binding: TerminalBinding { endpoint: "endpoint-B".into(), thread_id: "thread-B".into() },
        contract: TerminalContract::default(), open_failure: None,
    };
    let mut view = inspect_value("A", None);
    view["terminal"] = serde_json::json!({
        "cwd":"C:\\synthetic","available":true,"history":true,"reason":"",
        "managed_terminal_id":"T-A","hosted_alive":false,"renderer_available":false,
        "background":false,"endpoint":"endpoint-B","thread_id":"thread-B","lease":"gui"
    });
    let session_view = serde_json::from_value::<fractal_execution::presentation::SessionView>(view).unwrap();
    let hosted = HostedView::from_value(&serde_json::json!({
        "terminal":{"managed_terminal_id":"T-A","hosted_alive":false}
    }));
    assert!(gui_return_identity_matches("A", &pending, &session_view, &hosted, 1));
    assert!(!gui_return_identity_matches("B", &pending, &session_view, &hosted, 1));
    assert!(!gui_return_identity_matches("A", &pending, &session_view, &hosted, 2));
    let mut wrong_terminal = hosted.clone(); wrong_terminal.terminal_id = "T-B".into();
    assert!(!gui_return_identity_matches("A", &pending, &session_view, &wrong_terminal, 1));
}

#[test]
#[ignore = "owned IPC listener is denied under worker sandbox; Root normal build runs this synthetic return sequence"]
fn rejected_handback_stops_auto_retry_and_explicit_return_reconciles_once() {
    Headless::install();
    let mut fixture = ViewerFixture::new();
    let binding_a = TerminalBinding { endpoint: "endpoint-A".into(), thread_id: "thread-A".into() };
    let binding_b = TerminalBinding { endpoint: "endpoint-B".into(), thread_id: "thread-B".into() };
    fixture.ui.state.active_session = Some("A".into());
    let live_tui_contract = TerminalContract {
        input_generation: Some(1), peer_generation: Some(2), connection_seq: Some(1),
        lease_token: Some("term-token".into()), peer_connected: Some(true), detached: false,
    };
    fixture.ui.set_terminal_for_test(RemoteTerminal {
        session_id: "A".into(), terminal_id: "T-A".into(), renderer_token: "token-A".into(),
        binding: binding_a.clone(), host_epoch: 1, contract: live_tui_contract.clone(),
        snapshot: terminal::RemoteSnapshot {
            terminal_id: "T-A".into(), text: String::new(), cursor_visible: false,
            finished: true, pid: None, revision: 1, ..Default::default()
        },
        background: false,
    });
    fixture.ui.terminal_open = true;
    fixture.ui.terminal_session = "A".into();
    fixture.ui.terminal_endpoint = binding_a.endpoint.clone();
    fixture.ui.terminal_thread = binding_a.thread_id.clone();
    fixture.ui.terminal_host_epoch = 1;
    fixture.ui.pending_terminal_return = Some(TerminalReturn {
        session_id: "A".into(), step: TerminalStep::Close, request_id: "close-1".into(),
        host_epoch: 1, terminal_id: "T-A".into(), binding: binding_a,
        contract: live_tui_contract, open_failure: None,
    });
    let recorder = fixture.record_commands();
    let commands = fixture.commands.clone();
    let base = commands.lock().unwrap().len();
    let close_cmd = CommandEnvelope {
        protocol: PROTOCOL, kind: "command".into(), request_id: "close-1".into(),
        op: OP_TERMINAL_CLOSE.into(), target: serde_json::json!({"session_id":"A"}),
        payload: serde_json::json!({}), expected_seq: None, expected_epoch: Some(1),
    };
    let close_reply = desk::HostReply {
        request_id: "close-1".into(), op: OP_TERMINAL_CLOSE.into(), outcome: "accepted".into(),
        code: "ok".into(), message: String::new(),
        result: serde_json::json!({"terminal_id":"T-A","thread_id":"thread-B","endpoint":"endpoint-B","input_generation":3}),
    };
    fixture.ui.on_terminal_close_reply(&close_cmd, &close_reply);
    wait_for_command_count(&commands, base + 1);
    assert_eq!(fixture.ui.terminal().unwrap().binding, binding_b, "canonical close thread/endpoint must replace local A");
    let lease_req = fixture.ui.pending_terminal_return.as_ref().unwrap().request_id.clone();
    let lease_reject = desk::HostReply {
        request_id: lease_req.clone(), op: OP_TERMINAL_LEASE.into(), outcome: "rejected".into(),
        code: "stale_revision".into(), message: "endpoint changed".into(), result: serde_json::json!({}),
    };
    let lease_cmd = CommandEnvelope {
        protocol: PROTOCOL, kind: "command".into(), request_id: lease_req,
        op: OP_TERMINAL_LEASE.into(), target: serde_json::json!({"session_id":"A"}),
        payload: serde_json::json!({}), expected_seq: None, expected_epoch: Some(1),
    };
    fixture.ui.on_terminal_lease(&lease_cmd, &lease_reject);
    let failure = fixture.ui.terminal_return_failure.as_ref().expect("failed lease latches exact B");
    assert_eq!(failure.binding, binding_b);
    assert!(fixture.ui.terminal_open);
    let after_reject = base + 1;
    wait_for_command_count(&commands, after_reject);

    for revision in 2..102u64 {
        let request_id = format!("finished-{revision}");
        fixture.ui.terminal_snapshot_request = Some(request_id.clone());
        let command = CommandEnvelope {
            protocol: PROTOCOL, kind: "command".into(), request_id: request_id.clone(),
            op: OP_TERMINAL_SNAPSHOT.into(), target: serde_json::json!({"session_id":"A"}),
            payload: serde_json::json!({"terminal_id":"T-A"}), expected_seq: None, expected_epoch: Some(1),
        };
        let reply = desk::HostReply {
            request_id, op: OP_TERMINAL_SNAPSHOT.into(), outcome: "accepted".into(),
            code: "ok".into(), message: String::new(),
            result: serde_json::json!({
                "terminal_id":"T-A","text":"","cursor_visible":false,"finished":true,
                "pid":null,"revision":revision
            }),
        };
        fixture.ui.on_terminal_snapshot_reply(&command, &reply);
    }
    std::thread::sleep(Duration::from_millis(40));
    assert_eq!(commands.lock().unwrap().len(), after_reject, "finished snapshots must not send close/lease");
    assert!(fixture.ui.terminal_open, "composer remains blocked after rejected handback");
    assert!(fixture.ui.terminal().is_some());

    fixture.ui.terminal_close();
    assert!(fixture.ui.pending_terminal_retry.is_some(), "explicit Return starts one read-only reconcile");
    wait_for_command_count(&commands, after_reject + 1);
    let retry_req = fixture.ui.pending_terminal_retry.as_ref().unwrap().request_id.clone();
    fixture.ui.terminal_close();
    std::thread::sleep(Duration::from_millis(40));
    assert_eq!(commands.lock().unwrap().len(), after_reject + 1, "second click during reconcile adds no request");

    let mut retry_view = inspect_value("A", None);
    retry_view["terminal"] = serde_json::json!({
        "cwd":"C:\\synthetic","available":true,"history":true,"reason":"",
        "managed_terminal_id":"T-A","hosted_alive":false,"renderer_available":false,
        "background":false,"endpoint":"endpoint-B","thread_id":"thread-B","lease":"gui",
        "input_generation":3,"lease_token":"token3","peer_connected":false,
        "peer_generation":0,"connection_seq":0
    });
    let retry_cmd = CommandEnvelope {
        protocol: PROTOCOL, kind: "command".into(), request_id: retry_req.clone(),
        op: OP_SESSION_INSPECT.into(), target: serde_json::json!({"session_id":"A"}),
        payload: serde_json::json!({}), expected_seq: None, expected_epoch: Some(1),
    };
    let retry_reply = desk::HostReply {
        request_id: retry_req, op: OP_SESSION_INSPECT.into(), outcome: "accepted".into(),
        code: "ok".into(), message: String::new(), result: retry_view,
    };
    fixture.ui.on_terminal_return_retry(&retry_cmd, &retry_reply);
    assert_eq!(fixture.ui.pending_terminal_return.as_ref().unwrap().step, TerminalStep::Close);
    wait_for_command_count(&commands, after_reject + 2);
    let close2 = fixture.ui.pending_terminal_return.as_ref().unwrap().request_id.clone();
    let close2_cmd = CommandEnvelope {
        protocol: PROTOCOL, kind: "command".into(), request_id: close2,
        op: OP_TERMINAL_CLOSE.into(), target: serde_json::json!({"session_id":"A"}),
        payload: serde_json::json!({}), expected_seq: None, expected_epoch: Some(1),
    };
    let close2_reply = desk::HostReply {
        request_id: "close-2".into(), op: OP_TERMINAL_CLOSE.into(), outcome: "accepted".into(),
        code: "ok".into(), message: String::new(),
        result: serde_json::json!({"terminal_id":"T-A","thread_id":"thread-B","endpoint":"endpoint-B","input_generation":3}),
    };
    // Use the actual request id emitted by the explicit close.
    let close2_cmd = CommandEnvelope { request_id: fixture.ui.pending_terminal_return.as_ref().unwrap().request_id.clone(), ..close2_cmd };
    fixture.ui.on_terminal_close_reply(&close2_cmd, &close2_reply);
    wait_for_command_count(&commands, after_reject + 3);
    let lease2_req = fixture.ui.pending_terminal_return.as_ref().unwrap().request_id.clone();
    let lease2_cmd = CommandEnvelope {
        protocol: PROTOCOL, kind: "command".into(), request_id: lease2_req,
        op: OP_TERMINAL_LEASE.into(), target: serde_json::json!({"session_id":"A"}),
        payload: serde_json::json!({}), expected_seq: None, expected_epoch: Some(1),
    };
    let lease2_reply = desk::HostReply {
        request_id: "lease-2".into(), op: OP_TERMINAL_LEASE.into(), outcome: "accepted".into(),
        code: "ok".into(), message: String::new(),
        result: serde_json::json!({"owner":"gui","endpoint":"endpoint-B","thread_id":"thread-B",
            "input_generation":3,"lease_token":"token3","peer_connected":false,
            "peer_generation":0,"connection_seq":0}),
    };
    let lease2_cmd = CommandEnvelope { request_id: fixture.ui.pending_terminal_return.as_ref().unwrap().request_id.clone(), ..lease2_cmd };
    fixture.ui.on_terminal_lease(&lease2_cmd, &lease2_reply);
    wait_for_command_count(&commands, after_reject + 4);
    assert!(fixture.ui.terminal().is_some(), "accepted close/lease without matching SessionView must not unlock");
    assert!(fixture.ui.terminal_open);
    let mut confirm_view = inspect_value("A", None);
    confirm_view["terminal"] = serde_json::json!({
        "cwd":"C:\\synthetic","available":true,"history":true,"reason":"",
        "managed_terminal_id":"T-A","hosted_alive":false,"renderer_available":false,
        "background":false,"endpoint":"endpoint-B","thread_id":"thread-B","lease":"gui",
        "input_generation":3,"lease_token":"token3","peer_connected":false,
        "peer_generation":0,"connection_seq":0
    });
    let confirm_reply = desk::HostReply {
        request_id: "confirm".into(), op: OP_SESSION_INSPECT.into(), outcome: "accepted".into(),
        code: "ok".into(), message: String::new(), result: confirm_view.clone(),
    };
    let confirm_view = serde_json::from_value::<fractal_execution::presentation::SessionView>(confirm_view).unwrap();
    fixture.ui.handle_return_confirm("A", &confirm_reply, Some(confirm_view));
    std::thread::sleep(Duration::from_millis(40));
    assert_eq!(commands.lock().unwrap().len(), after_reject + 4, "matching confirm sends no extra command");
    assert!(fixture.ui.terminal().is_none(), "matching canonical view completes handback");
    assert!(!fixture.ui.terminal_open);
    assert!(fixture.ui.terminal_return_failure.is_none());

    // A delayed older receipt must fail before overwriting the newer B binding.
    fixture.ui.set_terminal_for_test(RemoteTerminal {
        session_id: "A".into(), terminal_id: "T-A".into(), renderer_token: "token-A".into(),
        binding: binding_b.clone(), host_epoch: 1,
        contract: TerminalContract { input_generation: Some(5), ..TerminalContract::default() },
        snapshot: terminal::RemoteSnapshot::default(), background: false,
    });
    fixture.ui.terminal_open = true;
    fixture.ui.terminal_endpoint = binding_b.endpoint.clone();
    fixture.ui.terminal_thread = binding_b.thread_id.clone();
    fixture.ui.pending_terminal_return = Some(TerminalReturn {
        session_id: "A".into(), step: TerminalStep::Close, request_id: "stale-close".into(),
        host_epoch: 1, terminal_id: "T-A".into(), binding: binding_b.clone(),
        contract: TerminalContract { input_generation: Some(5), ..TerminalContract::default() },
        open_failure: None,
    });
    let mut stale_command = close_cmd;
    stale_command.request_id = "stale-close".into();
    let mut stale_reply = close_reply;
    stale_reply.request_id = "stale-close".into();
    stale_reply.result = serde_json::json!({
        "terminal_id":"T-A", "endpoint":"endpoint-A", "thread_id":"thread-A", "input_generation":4
    });
    fixture.ui.on_terminal_close_reply(&stale_command, &stale_reply);
    std::thread::sleep(Duration::from_millis(40));
    assert_eq!(commands.lock().unwrap().len(), after_reject + 4, "stale receipt sends no command");
    assert_eq!(fixture.ui.terminal().unwrap().binding, binding_b);
    assert_eq!(fixture.ui.terminal_endpoint, "endpoint-B");
    assert_eq!(fixture.ui.terminal_thread, "thread-B");
    assert!(fixture.ui.terminal_open);
    assert!(fixture.ui.pending_terminal_return.is_none());
    drop(recorder);
}

#[test]
#[ignore = "owned IPC listener is denied under worker sandbox; Root normal build runs this synthetic lifecycle sequence"]
fn late_a_verify_and_accepted_only_terminate_do_not_mutate_b() {
    Headless::install();
    let mut fixture = ViewerFixture::new();
    let binding_a = TerminalBinding { endpoint: "endpoint-a".into(), thread_id: "thread-a".into() };
    let binding_b = TerminalBinding { endpoint: "endpoint-b".into(), thread_id: "thread-b".into() };
    let terminal = |session: &str, id: &str, binding: &TerminalBinding| RemoteTerminal {
        session_id: session.into(), terminal_id: id.into(), renderer_token: format!("token-{id}"),
        binding: binding.clone(), host_epoch: 1, contract: TerminalContract::default(),
        snapshot: terminal::RemoteSnapshot::default(), background: false,
    };
    fixture.ui.set_terminal_for_test(terminal("B", "T-B", &binding_b));
    fixture.ui.terminal_session = "B".into();
    fixture.ui.terminal_endpoint = binding_b.endpoint.clone();
    fixture.ui.terminal_thread = binding_b.thread_id.clone();
    fixture.ui.terminal_host_epoch = 1;
    fixture.ui.pending_terminal_verify = Some(PendingTerminalVerify {
        session_id: "A".into(), request_id: "verify-a".into(), host_epoch: 1,
        kind: TerminalMutationKind::Background, terminal_id: "T-A".into(),
        binding: binding_a.clone(), contract: TerminalContract::default(),
    });
    let verify = CommandEnvelope {
        protocol: PROTOCOL, kind: "command".into(), request_id: "verify-a".into(),
        op: OP_SESSION_INSPECT.into(), target: serde_json::json!({"session_id":"A"}),
        payload: serde_json::json!({}), expected_seq: None, expected_epoch: Some(1),
    };
    let verify_reply = desk::HostReply {
        request_id: "verify-a".into(), op: OP_SESSION_INSPECT.into(), outcome: "accepted".into(),
        code: "ok".into(), message: String::new(),
        result: serde_json::json!({"summary":{"id":"A"},"terminal":{"managed_terminal_id":"T-A","hosted_alive":false,"background":true}}),
    };
    fixture.ui.on_terminal_verify_reply(&verify, &verify_reply);
    assert_eq!(fixture.ui.terminal().unwrap().terminal_id, "T-B", "late A verification must not mutate B");
    assert_eq!(fixture.ui.terminal_session, "B");

    fixture.ui.pending_terminal_mutation = Some(TerminalMutation {
        session_id: "B".into(), terminal_id: "T-B".into(), request_id: "terminate-b".into(),
        host_epoch: 1, kind: TerminalMutationKind::Terminate,
        binding: binding_b.clone(), contract: TerminalContract::default(),
    });
    let terminate = CommandEnvelope {
        protocol: PROTOCOL, kind: "command".into(), request_id: "terminate-b".into(),
        op: OP_TERMINAL_TERMINATE.into(), target: serde_json::json!({"session_id":"B"}),
        payload: terminal_lifecycle_payload("T-B", "token-T-B"), expected_seq: None, expected_epoch: Some(1),
    };
    let terminate_reply = desk::HostReply {
        request_id: "terminate-b".into(), op: OP_TERMINAL_TERMINATE.into(), outcome: "accepted".into(),
        code: "ok".into(), message: String::new(),
        result: serde_json::json!({"terminal_id":"T-B","closed":true}),
    };
    fixture.ui.on_terminal_mutation_reply(&terminate, &terminate_reply);
    assert_eq!(fixture.ui.terminal().unwrap().terminal_id, "T-B", "accepted-only receipt must not unlock or hide B");
    assert!(fixture.ui.pending_terminal_return.is_none());
}

#[test]
#[ignore = "owned IPC listener is denied under worker sandbox; Root normal build runs this synthetic composer test"]
fn whole_fractal_withdraw_selects_unique_content_target_via_composer() {
    Headless::install();
    let mut fixture = ViewerFixture::new();
    let ui = AppWindow::new().unwrap();
    let commands = fixture.commands.clone();
    let snapshot = fixture.ui.snapshot.clone();
    let worker = fixture.respond_sequence(
        vec![OP_MEMORY_STATE, OP_MEMORY_RULE, OP_MEMORY_STATE],
        snapshot,
    );
    let state = Rc::new(RefCell::new(fixture.ui));
    bind_callbacks(&ui, state.clone());
    state.borrow_mut().sync(&ui);
    ui.invoke_submit("/fractal withdraw Format B".into());
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        state.borrow_mut().poll_host();
        let seen = commands.lock().unwrap();
        let states = seen.iter().filter(|command| command.op == OP_MEMORY_STATE).count();
        let rules = seen.iter().filter(|command| command.op == OP_MEMORY_RULE).count();
        if states >= 2 && rules >= 1 { break; }
        std::thread::sleep(Duration::from_millis(5));
    }
    worker.join().unwrap();
    let seen = commands.lock().unwrap();
    let withdraw = seen.iter().find(|command| command.op == OP_MEMORY_RULE).expect("withdraw command");
    assert_eq!(withdraw.payload["change"]["target"]["memory_id"], "b");
    assert_eq!(withdraw.payload["change"]["target"]["revision"], 4);
    assert_eq!(withdraw.payload["user_text"], "/fractal withdraw Format B");
    assert!(!withdraw.payload["user_text"].as_str().unwrap().contains("source/"));
}

#[test]
fn correction_mode_is_bound_to_the_exact_session() {
    let target = fractal_execution::handoff::E1Revision {
        source_id:"source".into(), memory_id:"rule".into(), revision:1,
    };
    let mode = ("session-a".to_string(), target);
    assert!(correction_mode_matches(Some(&mode), Some("session-a")));
    assert!(!correction_mode_matches(Some(&mode), Some("session-b")));
    assert!(!correction_mode_matches(Some(&mode), None));
    assert!(!correction_mode_matches(None, Some("session-a")));
}

#[test]
fn effort_choices_are_local_to_the_selected_model_and_never_a_provider_aggregate() {
    let models = vec![
        ModelChoice { id:"empty-effort".into(), label:"No effort".into(), detail:String::new(), efforts:vec![], default_effort:String::new() },
        ModelChoice { id:"with-effort".into(), label:"With effort".into(), detail:String::new(),
            efforts:vec![fractal_execution::model::Choice{id:"high".into(),label:"high".into(),detail:String::new()}],
            default_effort:"high".into() },
    ];
    assert!(efforts_for_model(&models, "empty-effort").is_empty(), "an empty model list is not replaced by another model's options");
    assert_eq!(efforts_for_model(&models, "with-effort").len(), 1);
    assert!(efforts_for_model(&models, "missing").is_empty());
}

#[test]
fn sent_summary_separates_written_accepted_and_not_sent_stages() {
    let mut sent = SentTurn {
        attempt_id:"attempt".into(),stage:"queued".into(),model:"model-a".into(),effort:"high".into(),
        cwd:"C:\\synthetic".into(),connection_id:"session/3".into(),native_thread_id:"thread-a".into(),
        native_turn_id:String::new(),observed_at:1,
    };
    let queued = sent_summary(Some(&sent));
    assert!(queued.contains("ожидает записи") && queued.contains("подготовлено"), "{queued}");
    assert!(!queued.contains("передано"), "queued must not claim the wire already carried parameters: {queued}");
    sent.stage="written".into();
    assert!(sent_summary(Some(&sent)).contains("ещё не подтверждён"));
    sent.stage="accepted".into(); sent.native_turn_id="turn-a".into();
    let accepted = sent_summary(Some(&sent));
    assert!(accepted.contains("принято native") && accepted.contains("turn-a"), "{accepted}");
    assert!(accepted.contains("model-a") && accepted.contains("high") && accepted.contains("C:\\synthetic"));
    sent.stage="not-sent".into();
    assert!(sent_summary(Some(&sent)).contains("не состоялась"));
    assert!(sent_summary(None).contains("ещё не наблюдалась"));
}

#[test]
fn compact_configuration_keeps_requested_unknown_and_observed_distinct() {
    let mut face = desk::ConfigFace::default();
    face.requested_model = "requested-new".into();
    face.requested_effort = "high".into();
    assert_eq!(configuration_summary(Some(&face)), "Параметры CLI ещё не подтверждены");
    face.known = true;
    face.pending = true;
    assert!(configuration_summary(Some(&face)).contains("CLI не сообщил действующую модель"));
    assert!(!configuration_summary(Some(&face)).contains("requested-new"));
    face.effective_model = "observed-old".into();
    assert!(configuration_summary(Some(&face)).contains("усилие не сообщено"));
    assert!(!configuration_summary(Some(&face)).contains("high"));
    face.effective_effort = "medium".into();
    face.pending = false;
    assert_eq!(configuration_summary(Some(&face)), "CLI: observed-old · medium");
    face.request_inflight = true;
    assert!(configuration_summary(Some(&face)).starts_with("Выбор отправляется"));
}

#[test]
fn permission_card_shows_action_and_keeps_the_exact_request_in_disclosure() {
    let request = PermissionRequest { id:"permission-opaque".into(),title:"Разрешение на команду".into(),
        detail:r#"{"command":["tool","--read"],"reason":"Прочитать выбранный файл","threadId":"private-opaque"}"#.into(),
        options:vec![] };
    let shown = permission_card(&request);
    assert_eq!(shown.body.as_str(), "tool --read\nПрочитать выбранный файл");
    assert_eq!(shown.detail.as_str(), request.detail);
    assert!(!shown.body.contains("private-opaque"));
}

#[test]
fn history_page_answer_replaces_the_empty_conversation_surface() {
    Headless::install();
    let mut f = ViewerFixture::new();
    let id = f.ui.active_id().unwrap();
    f.ui.desk.next_history(&id).unwrap();
    f.ui.desk.arm_history("owned-empty", &id);
    f.ui.desk.observe_history(&desk::HostReply {
        request_id:"owned-empty".into(),op:"history.page".into(),outcome:"accepted".into(),code:"ok".into(),message:String::new(),
        result:serde_json::json!({"session_id":id,"fragments":[],"next":null,"complete":true}),
    }).unwrap();
    assert!(f.ui.desk.next_history(&id).is_none());
    let mut shot = f.ui.snapshot.clone();
    shot.seq += 1;
    shot.state.session_mut(&id).unwrap().in_flight = Some("new-observed-attempt".into());
    f.ui.apply_snapshot(shot);
    let refresh = f.ui.desk.next_history(&id).expect("a new observed attempt must reopen the old history end");
    assert_eq!(refresh.payload["start_index"], 0);
    f.ui.desk.arm_history("owned-history", &id);
    f.ui.desk.observe_history(&desk::HostReply {
        request_id:"owned-history".into(),op:"history.page".into(),outcome:"accepted".into(),code:"ok".into(),message:String::new(),
        result:serde_json::json!({"session_id":id,"fragments":[{"index":0,"message_id":"answer","role":"assistant","author":"QA",
            "status":"complete","meta":"","body_sha256":"stable","body_offset":0,"body_total_bytes":6,
            "body":"Answer","message_complete":true}],"next":null,"complete":true}),
    }).unwrap();
    let ui = AppWindow::new().unwrap();
    f.ui.sync(&ui);
    assert!(!ui.get_conversation_empty(), "bounded snapshot headers cannot hide the independently loaded history");
    assert!(ui.get_live_page1().iter().any(|row| row.body.as_str() == "Answer"));
}

#[test]
fn journal_merges_current_headers_with_the_loaded_paged_catalogue() {
    let mut f = ViewerFixture::new();
    f.ui.state = AppState::fresh();
    let first = f.ui.state.new_unbound_session("codex");
    f.ui.desk.accept_session_page(&serde_json::json!({
        "items":[{"id":first,"project_id":null,"title":"Stale title","provider":"stale-provider"}],
        "complete":false,"revision":1,"next":"older-page"
    }), false).unwrap();
    assert!(f.ui.desk.session_catalogue_loaded());
    f.ui.desk.accept_session_page(&serde_json::json!({
        "items":[{"id":"catalogue-only","project_id":null,"title":"Older history","provider":"codex"}],
        "complete":true,"revision":1,"next":null
    }), true).unwrap();

    // A later authoritative snapshot moves/renames the first session and adds
    // a second one without reloading the catalogue or older transcripts.
    let mut snapshot = f.ui.snapshot.clone();
    snapshot.seq += 1;
    snapshot.state = f.ui.state.clone();
    let mut updated = snapshot.state.unbound_sessions.remove(0);
    updated.title = "Current title".into();
    updated.provider = "grok".into();
    snapshot.state.ensure_project(std::path::Path::new("C:\\journal-project"));
    snapshot.state.projects[0].sessions.push(updated);
    let second = snapshot.state.new_unbound_session("codex");
    snapshot.state.session_mut(&second).unwrap().title = "New conversation".into();
    assert!(f.ui.apply_snapshot(snapshot));

    let rows = f.ui.navigation_rows("");
    let conversations: Vec<_> = rows.iter().filter(|row| row.kind == "session").collect();
    assert_eq!(conversations.len(), 3, "new and catalogue-only sessions survive without duplicate IDs");
    let first_index = rows.iter().position(|row| row.id == first).unwrap();
    assert_eq!(rows[first_index].title, "Current title");
    assert_eq!(rows[first_index].detail, "grok");
    let group = rows[..first_index].iter().rev().find(|row| row.kind == "project").unwrap();
    assert_eq!(group.id, "C:\\journal-project", "current project ownership wins over the cached header");
    assert!(conversations.iter().any(|row| row.id == second && row.title == "New conversation"));
    assert!(conversations.iter().any(|row| row.id == "catalogue-only" && row.title == "Older history"));
    let matches = f.ui.navigation_rows("current title grok");
    assert_eq!(matches.iter().filter(|row| row.kind == "session").count(), 1);
    assert!(matches.iter().any(|row| row.id == first));
    assert!(!f.ui.navigation_rows("stale title").iter().any(|row| row.kind == "session"));
}

#[test]
fn r4_bare_slash_edit_keeps_the_composer_until_an_explicit_tui_pick() {
    Headless::install();
    let mut f = ViewerFixture::new();
    let session_id = f.ui.active_id().unwrap();
    f.ui.desk.set_commands(&session_id, "available", vec![desk::NativeCommandRow {
        id: "compact".into(), name: "compact".into(), description: "Native compact".into(),
        supported: true, reason: String::new(),
    }]);
    let ui = AppWindow::new().unwrap();
    let state = Rc::new(RefCell::new(f.ui));
    bind_callbacks(&ui, state.clone());
    r4::bind(&ui);
    state.borrow_mut().sync(&ui);
    let cs = ui.global::<ChatState>();
    cs.invoke_draft_edited("/".into());
    assert_eq!(ui.get_draft(), "/");
    assert_eq!(state.borrow().desk.composer(&session_id), Some("/"));
    assert!(cs.get_slash_open());
    assert_eq!(cs.get_slash_items().row_count(), 2);
    assert_eq!(cs.get_slash_cursor(), -1, "typing / must not preselect a switch of input owner");
    cs.invoke_submit("/".into());
    assert_eq!(state.borrow().desk.composer(&session_id), Some("/"));
    assert!(state.borrow().pending_terminal_open.is_none(), "bare submit cannot transfer input");
    assert!(state.borrow().pending_terminal_open.is_none());
    assert!(!ui.get_terminal_open());
    assert!(state.borrow().terminal().is_none());
    cs.invoke_draft_edited("/".into());
    assert!(state.borrow().pending_terminal_open.is_none(), "repeated edits cannot open the terminal");

    cs.invoke_draft_edited("/co".into());
    assert_eq!(ui.get_draft(), "/co");
    assert!(cs.get_slash_open());
    assert_eq!(cs.get_slash_items().row_count(), 1);
    assert_eq!(cs.get_slash_items().row_data(0).unwrap().id, "compact");
    cs.invoke_slash_pick("compact".into());
    assert_eq!(ui.get_draft(), "/compact ", "a native choice only fills the composer");
    assert!(!cs.get_slash_open());
    assert!(state.borrow().pending_terminal_open.is_none());

    cs.invoke_draft_edited("/fractal help".into());
    assert_eq!(ui.get_draft(), "/fractal help", "a whole adapter command is preserved");
    assert!(!cs.get_slash_open());
    assert!(state.borrow().pending_terminal_open.is_none());

    // Explicitly choosing the terminal still uses its admitted submit path.
    cs.invoke_draft_edited("/".into());
    cs.invoke_slash_pick("fractal:tui".into());
    let st = state.borrow();
    let picked = st.pending_terminal_open.as_ref().unwrap();
    assert_eq!(picked.initial_input.as_deref(), Some("/"));
    assert_eq!(picked.draft_before, "");
    assert!(ui.get_draft().is_empty());
}

#[test]
fn local_fractal_help_opens_the_visible_r4_page_without_a_model() {
    Headless::install();
    let fixture = ViewerFixture::new();
    let window = AppWindow::new().unwrap();
    let state = Rc::new(RefCell::new(fixture.ui));
    bind_callbacks(&window, state.clone());
    r4::bind(&window);
    state.borrow_mut().sync(&window);
    window.invoke_submit("/fractal help".into());
    assert_eq!(window.global::<Shell>().get_overlay(), "help");
    assert!(fixture.commands.lock().unwrap().iter().all(|c| c.op != OP_CHAT_SEND));
}

#[test]
fn late_input_refusal_is_reported_in_the_source_tab() {
    Headless::install();
    let mut f = ViewerFixture::new();
    let source = f.ui.active_id().unwrap();
    let request = f.ui.command(OP_CHAT_CONFIG, serde_json::json!({"session_id": source}), Value::Null).unwrap();
    let other = f.ui.state.new_session("grok").unwrap();
    f.ui.select_session(&other);
    f.ui.status = "Другой исполнитель готов".into();

    let deadline = Instant::now() + Duration::from_secs(3);
    while f.ui.pending.contains_key(&request) {
        assert!(Instant::now() < deadline, "the viewer never consumed its tagged refusal");
        if let Ok(fractal_execution::ipc::ServerIncoming::Command { command, reply, .. }) =
            f.server.incoming.recv_timeout(Duration::from_millis(10))
        {
            let receipt = if command.request_id == request {
                fractal_execution::CommandReceipt::rejected(&request, &command.op, 2,
                    "model_unavailable", "requested model unavailable")
            } else {
                fractal_execution::CommandReceipt::accepted(&command.request_id, &command.op, 2, "recorded")
            };
            let _ = reply.send(fractal_execution::protocol::WireReply {
                protocol: PROTOCOL, kind: "reply".into(), snapshot_seq: 2, receipt, snapshot: None,
            });
        }
        f.ui.poll_host();
    }
    assert_eq!(f.ui.active_id().as_deref(), Some(other.as_str()));
    assert_eq!(f.ui.status, "Другой исполнитель готов");
    f.ui.select_session(&source);
    assert!(f.ui.status.contains("model_unavailable"), "{}", f.ui.status);
}

#[test]
fn local_fractal_status_opens_current_session_diagnostics_without_native_input() {
    Headless::install();
    let mut fixture = ViewerFixture::new();
    let _recorder = fixture.record_commands();
    let selected = fixture.ui.active_id().unwrap();
    let window = AppWindow::new().unwrap();
    let state = Rc::new(RefCell::new(fixture.ui));
    bind_callbacks(&window, state.clone());
    r4::bind(&window);
    state.borrow_mut().sync(&window);
    {
        let mut st = state.borrow_mut();
        let face = st.desk.config.entry(selected.clone()).or_default();
        face.known = true;
        face.requested_model = "requested-next".into();
        face.effective_model = "observed-now".into();
        face.effective_effort.clear();
    }
    window.invoke_submit("/fractal status".into());
    let shell = window.global::<Shell>();
    assert_eq!(shell.get_overlay(), "settings");
    assert_eq!(shell.get_settings_section(), "diag");
    assert_eq!(state.borrow().active_id().as_deref(), Some(selected.as_str()));
    let detail = window.get_effective_line();
    assert!(detail.contains("запрошено requested-next / —") && detail.contains("действует observed-now / —"), "{detail}");
    assert!(state.borrow().native_completions.is_empty());
    assert!(fixture.commands.lock().unwrap().iter().all(|c| !matches!(c.op.as_str(),
        OP_CHAT_SEND | desk::OP_NATIVE_COMMAND | OP_WORK_START)));
}

#[test]
fn r4_native_recovery_requires_confirmation_of_the_displayed_binding() {
    Headless::install();
    let ui = AppWindow::new().unwrap();
    r4::bind(&ui);
    let chat = ui.global::<ChatState>();
    let shell = ui.global::<Shell>();
    let requests = Rc::new(RefCell::new(Vec::new()));
    let recorded = requests.clone();
    ui.on_restart_native(move |session, thread| recorded.borrow_mut().push((session.to_string(), thread.to_string())));
    chat.invoke_session_action("recover-native".into());
    assert!(shell.get_confirm_kind().is_empty());

    chat.set_missing_native_session("tab-a".into());
    chat.set_missing_native_thread("old-a".into());
    chat.invoke_session_action("recover-native".into());
    assert_eq!(shell.get_confirm_kind(), "recover-native");
    shell.invoke_confirm_result(false);
    assert!(requests.borrow().is_empty());

    chat.invoke_session_action("recover-native".into());
    chat.set_missing_native_session("tab-b".into());
    chat.set_missing_native_thread("old-b".into());
    shell.invoke_confirm_result(true);
    assert_eq!(requests.borrow().as_slice(), &[("tab-a".to_owned(), "old-a".to_owned())]);
}

#[test]
fn native_archive_readout_is_scoped_to_the_current_tab_and_its_verified_predecessor() {
    Headless::install();
    let mut f = ViewerFixture::new();
    let ui = AppWindow::new().unwrap();
    let id = f.ui.active_id().unwrap();
    let session = f.ui.state.session_mut(&id).unwrap();
    session.native_session_id = Some("missing".into());
    session.native_thread_history = vec!["known-prior".into()];
    session.context_lost_reason = "codex_rollout_missing".into();
    let (mut command, mut reply) = inspect_wire(&id, "archive-query", serde_json::json!({}));
    command.expected_epoch = Some(f.ui.client.host_epoch);
    command.op = fractal_execution::protocol::OP_SESSION_ARCHIVE_INSPECT.into();
    command.payload = serde_json::json!({"expected_native_id":"missing"});
    reply.receipt.op = command.op.clone();
    reply.receipt.result = serde_json::json!({"session_id":id,"expected_native_id":"missing","previous_native_id":"known-prior","status":"found"});
    f.ui.route_contract(&command, &reply);
    f.ui.sync(&ui);
    assert_eq!(ui.global::<Shell>().get_confirm_kind(), "archive-address");
    assert_eq!(ui.get_archive_address_to_copy(), "known-prior");
    f.ui.state.session_mut(&id).unwrap().native_session_id = Some("replacement".into());
    f.ui.sync(&ui);
    assert!(ui.global::<Shell>().get_confirm_kind().is_empty());
    assert!(ui.get_archive_address_to_copy().is_empty());
    f.ui.route_contract(&command, &reply);
    assert!(f.ui.archive_report.is_none());
}

#[test]
fn recovery_confirmation_cannot_rebind_another_thread_after_focus_changes() {
    Headless::install();
    let mut f = ViewerFixture::new();
    let id = f.ui.active_id().unwrap();
    let session = f.ui.state.session_mut(&id).unwrap();
    session.native_session_id = Some("old-b".into());
    session.context_lost_reason = "codex_rollout_missing".into();
    assert_eq!(f.ui.missing_native_binding(), Some((id.clone(), "old-b".into())));
    f.ui.restart_native(id, "old-a".into());
    assert!(f.ui.status.contains("изменились"));
    assert!(f.commands.lock().unwrap().is_empty());
}

#[test]
fn addressed_proposal_in_the_feed_uses_the_shown_session_and_current_binding() {
    Headless::install();
    let mut f = ViewerFixture::new();
    let _recorder = f.record_commands();
    let session_id = f.ui.active_id().unwrap();
    let project = f.ui.state.project_of_session(&session_id).unwrap().clone();
    let session = f.ui.state.session_mut(&session_id).unwrap();
    session.native_session_id = Some("parent-thread".into());
    session.delegation_proposal = Some(serde_json::from_value(serde_json::json!({
        "id":"proposal-1", "goal":"Сверить файл", "criteria":"Проверяемая сумма", "status":"pending",
        "project_root":project.path, "project_id":project.id, "native_thread_id":"parent-thread",
        "native_turn_id":"turn-1", "attempt_id":"attempt-1","call_id":"call-1",
        "context_generation":session.context_generation, "config_revision":session.config_revision
    })).unwrap());
    let card = f.ui.current_offer(Some(&session_id));
    assert_eq!(card.goal, "Сверить файл");
    assert_eq!(card.criteria, "Проверяемая сумма");
    assert_eq!(card.project.as_str(), project.path.as_str());
    assert!(card.can_issue && card.can_decline);
    f.ui.decide_proposal("another-proposal", "issue");
    assert!(f.commands.lock().unwrap().is_empty());

    f.ui.decide_proposal("proposal-1", "issue");
    wait_for_command_count(&f.commands, 1);
    let command = f.commands.lock().unwrap()[0].clone();
    assert_eq!(command.op, fractal_execution::protocol::OP_WORK_PROPOSAL_DECIDE);
    assert_eq!(command.target["session_id"], session_id.as_str());
    assert_eq!(command.payload, serde_json::json!({"proposal_id":"proposal-1","decision":"issue"}));

    f.ui.state.session_mut(&session_id).unwrap().native_session_id = Some("new-thread".into());
    assert!(!f.ui.current_offer(Some(&session_id)).can_decline);
    f.ui.decide_proposal("proposal-1", "decline");
    assert_eq!(f.commands.lock().unwrap().len(), 1);
}

struct ViewerFixture { server: FixtureServer, ui: Ui, home: PathBuf, commands:std::sync::Arc<std::sync::Mutex<Vec<CommandEnvelope>>>, _cleanup: FixtureHome }
struct CommandRecorder {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}
impl Drop for CommandRecorder {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(handle) = self.handle.take() { let _ = handle.join(); }
    }
}
fn wait_for_command_count(
    commands: &std::sync::Arc<std::sync::Mutex<Vec<CommandEnvelope>>>,
    expected: usize,
) {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let count = commands.lock().unwrap().len();
        assert!(count <= expected, "unexpected extra command: got {count}, expected {expected}");
        if count == expected { return; }
        assert!(Instant::now() < deadline, "timed out waiting for {expected} fixture commands; got {count}");
        std::thread::sleep(Duration::from_millis(5));
    }
}
fn wait_for_recorded_command(
    commands: &std::sync::Arc<std::sync::Mutex<Vec<CommandEnvelope>>>,
    request_id: &str,
) -> CommandEnvelope {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(command) = commands.lock().unwrap().iter().find(|c| c.request_id == request_id) {
            return command.clone();
        }
        assert!(Instant::now() < deadline, "timed out waiting for fixture request {request_id}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

struct FixtureHome(PathBuf);
struct FixtureServer(Option<fractal_execution::ipc::ServerHandle>);
impl FixtureServer {
    fn take(&mut self) -> Option<fractal_execution::ipc::ServerHandle> { self.0.take() }
    fn stop(&self) { if let Some(server)=&self.0 { server.stop(); } }
}
impl Drop for FixtureServer { fn drop(&mut self) { self.stop(); } }
impl std::ops::Deref for FixtureServer {
    type Target=fractal_execution::ipc::ServerHandle;
    fn deref(&self)->&Self::Target { self.0.as_ref().expect("owned fixture server") }
}

impl ViewerFixture {
    fn new() -> Self {
        let home = std::env::temp_dir().join(new_id("fractal-viewer-regression"));
        Self::at(home)
    }

    fn at(home: PathBuf) -> Self {
        std::fs::create_dir(&home).unwrap();
        let server = fractal_execution::ipc::start_server(&home, 1).unwrap();
        // Listener publication is asynchronous; a missing endpoint now fails
        // fast so production demand-start does not spend ten seconds probing.
        let deadline = Instant::now() + Duration::from_secs(2);
        let client = loop {
            match fractal_execution::ipc::Client::attach(&home, "owned-ui-test") {
                Ok(client) => break client,
                Err(error) => {
                    assert!(Instant::now() < deadline, "owned IPC listener did not publish: {error}");
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        };
        let mut state = AppState::default_for(&home);
        let session = state.new_session("codex").unwrap();
        let snapshot = Snapshot { protocol:PROTOCOL, kind:"snapshot".into(), home:home.display().to_string(),
            host_epoch:1, seq:1, state, catalogs:Default::default(), contexts:Default::default(),
            connected_sessions:vec![session], permissions:Vec::new(), status_line:String::new(),
            process_label:String::new(), process_text:String::new(), notices:Vec::new(), history_truncated:false,
            runtime:Default::default(), runtime_truncated:false };
        let mut ui = Ui::from_snapshot(home.clone(), Viewer::start(client).unwrap(), snapshot.clone(), None);
        ui.apply_snapshot(snapshot);
        Self { ui, server:FixtureServer(Some(server)), home:home.clone(), commands:Default::default(), _cleanup:FixtureHome(home) }
    }
    fn record_commands(&mut self) -> CommandRecorder {
        self.record_commands_with_snapshot(None)
    }

    fn record_commands_with_snapshot(&mut self, snapshot: Option<Snapshot>) -> CommandRecorder {
        let server = self.server.take().unwrap();
        let commands = self.commands.clone();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = stop.clone();
        let handle = std::thread::spawn(move || {
            let server = FixtureServer(Some(server));
            while !flag.load(std::sync::atomic::Ordering::SeqCst) {
                match server.incoming.recv_timeout(Duration::from_millis(20)) {
                    Ok(fractal_execution::ipc::ServerIncoming::Command { command, reply, .. }) => {
                        let receipt = fractal_execution::CommandReceipt::accepted(
                            &command.request_id, &command.op, 1, "recorded test dispatch",
                        );
                        let _ = reply.send(fractal_execution::protocol::WireReply {
                            protocol: PROTOCOL, kind: "reply".into(), receipt,
                            snapshot_seq: 1,
                            snapshot: snapshot.as_ref().filter(|_| command.op == fractal_execution::protocol::OP_SNAPSHOT).cloned(),
                        });
                        commands.lock().unwrap().push(command);
                    }
                    _ => {}
                }
            }
            server.stop();
        });
        CommandRecorder { stop, handle: Some(handle) }
    }

    fn respond(&mut self, op: &'static str, mut snapshot: Snapshot) -> std::thread::JoinHandle<()> {
        self.respond_sequence(vec![op],snapshot)
    }
    fn respond_sequence(&mut self, expected:Vec<&'static str>, mut snapshot:Snapshot)->std::thread::JoinHandle<()> {
        let server = self.server.take().unwrap();
        let commands=self.commands.clone();
        std::thread::spawn(move || {
            let server=FixtureServer(Some(server));
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut observed = 0;
            while Instant::now() < deadline {
                let Ok(event) = server.incoming.recv_timeout(Duration::from_millis(30)) else { continue; };
                let fractal_execution::ipc::ServerIncoming::Command { command, reply, .. } = event else { continue; };
                commands.lock().unwrap().push(command.clone());
                let id = command.target.get("session_id").and_then(Value::as_str).unwrap_or("");
                snapshot.seq += 1;
                let result = match command.op.as_str() {
                    "draft.set" => {
                        let session = snapshot.state.session_mut(id).expect("owned draft target");
                        session.draft = command.payload["text"].as_str().unwrap().to_string();
                        session.draft_revision += 1;
                        serde_json::to_value(fractal_execution::presentation::DraftAck {
                            session_id:id.to_string(),draft_revision:session.draft_revision,
                            client_edit_id:command.payload["client_edit_id"].as_str().unwrap().to_string(),
                            cleared:false,
                        }).unwrap()
                    }
                    OP_CHAT_SEND => {
                        let session = snapshot.state.session_mut(id).expect("owned send target");
                        let cleared = session.draft == command.payload["text"].as_str().unwrap();
                        if cleared { session.draft.clear(); session.draft_revision += 1; }
                        serde_json::to_value(fractal_execution::presentation::ChatSendResult {
                            attempt_id:"owned-attempt".into(),config_revision:session.config_revision,
                            draft_ack:fractal_execution::presentation::DraftAck {
                                session_id:id.to_string(),draft_revision:session.draft_revision,
                                client_edit_id:command.payload["client_edit_id"].as_str().unwrap().to_string(),
                                cleared,
                            },
                        }).unwrap()
                    }
                    OP_MEMORY_STATE => {
                        let rule = |memory_id: &str, revision: i64| serde_json::json!({
                            "revision": {"source_id":"source","memory_id":memory_id,"revision":revision},
                            "instruction": format!("Format {memory_id}"),
                            "condition": format!("cond {memory_id}"),
                            "exceptions": []
                        });
                        let content = command.payload.get("content").and_then(Value::as_str).unwrap_or("");
                        let (matched, target) = if content.is_empty() {
                            ("none", Value::Null)
                        } else if content == "Format B" {
                            ("unique", serde_json::json!({"source_id":"source","memory_id":"b","revision":4}))
                        } else if content == "Format" {
                            ("ambiguous", Value::Null)
                        } else {
                            ("none", Value::Null)
                        };
                        serde_json::json!({
                            "kind":"rule", "candidates_complete":true,
                            "candidates":[rule("a", 3), rule("b", 4)],
                            "revisions":[
                                {"source_id":"source","memory_id":"a","revision":3},
                                {"source_id":"source","memory_id":"b","revision":4}
                            ],
                            "withdraw_match":matched, "withdraw_target":target
                        })
                    }
                    OP_MEMORY_RULE => {
                        let change = &command.payload["change"];
                        assert_eq!(change["kind"], "withdraw", "test exercises explicit withdrawal");
                        serde_json::json!({
                            "event_id":"owned-withdraw",
                            "revision":change["target"].clone(),
                            "status":"withdrawn",
                            "previous":null
                        })
                    }
                    OP_SESSION_SELECT => {
                        assert!(snapshot.state.select_session(id));
                        serde_json::json!({"session_id":id})
                    }
                    OP_PROJECT_ENSURE => {
                        let path=PathBuf::from(command.payload["path"].as_str().unwrap());
                        let project=snapshot.state.ensure_project(&path);
                        serde_json::json!({"project_id":project})
                    }
                    desk::OP_PROJECT_CREATE => {
                        let target=PathBuf::from(command.payload["parent_path"].as_str().unwrap()).join(command.payload["name"].as_str().unwrap());
                        std::fs::create_dir(&target).unwrap();
                        let project=snapshot.state.ensure_project(&target);
                        serde_json::json!({"project_id":project,"path":target})
                    }
                    OP_SESSION_CREATE => {
                        let provider=command.payload["provider"].as_str().unwrap();
                        let id=if let Some(project)=command.payload["project_id"].as_str() {
                            snapshot.state.active_project=Some(project.to_string());
                            snapshot.state.new_session(provider).unwrap()
                        } else {snapshot.state.new_unbound_session(provider)};
                        serde_json::json!({"session_id":id})
                    }
                    desk::OP_VIEWER_SAVE => {
                        assert_eq!(command.payload["expected_revision"].as_u64(),Some(snapshot.state.presentation.revision));
                        snapshot.state.presentation.open_sessions=serde_json::from_value(command.payload["open_sessions"].clone()).unwrap();
                        snapshot.state.presentation.selected_session=serde_json::from_value(command.payload["selected_session"].clone()).unwrap();
                        snapshot.state.presentation.selected_project=serde_json::from_value(command.payload["selected_project"].clone()).unwrap();
                        snapshot.state.presentation.revision+=1;
                        serde_json::json!({"revision":snapshot.state.presentation.revision})
                    }
                    _ => serde_json::json!({}),
                };
                let mut receipt = fractal_execution::CommandReceipt::accepted(
                    &command.request_id,&command.op,snapshot.seq,"typed owned fixture");
                receipt.result = result;
                if command.op==expected[observed] { observed+=1; }
                if reply.send(fractal_execution::protocol::WireReply {
                    protocol:PROTOCOL,kind:"reply".into(),receipt,
                    snapshot_seq:snapshot.seq,snapshot:Some(snapshot.clone()),
                }).is_err() { break; }
                if observed==expected.len() { break; }
            }
            server.stop();
            assert_eq!(observed,expected.len(),"owned fixture did not observe the expected operations before its finite deadline");
        })
    }
}
impl Drop for FixtureHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn inspect_value(id: &str, attempt: Option<&str>) -> Value {
    serde_json::json!({
        "summary":{"id":id,"project_id":null,"title":"Owned session","provider":"grok","updated_at":1,
            "message_count":0,"draft_revision":0,"config_revision":0,"mode":"chat","work_id":null,
            "recovery_state":if attempt.is_some(){"running"}else{"idle"}},
        "draft":"","draft_revision":0,"attachment_refs":[],
        "config":{"revision":0,"requested_model":"a-model","requested_effort":"high","requested_mode":null,
            "effective_model":null,"effective_effort":null,"effective_mode":null,"pending":false,"models":[],"modes":[]},
        "runtime":{"session_id":id,"actor_id":null,"attempt_id":attempt,"connection_epoch":1,"host_epoch":1,
            "phase":if attempt.is_some(){"running"}else{"idle"},"busy":attempt.is_some(),"ready":true,
            "observed_at":1,"cause":null,"timings":[]},
        "permissions":[],"commands_status":"available","commands":[],"attachment_capabilities":[],
        "recovery":{"state":if attempt.is_some(){"running"}else{"idle"},"reason":null,
            "can_reattach":attempt.is_some(),"can_continue":false,"continuation_kind":null,"basis_revision":0},
        "instructions":[]
    })
}

fn inspect_wire(id: &str, request: &str, value: Value) -> (CommandEnvelope, fractal_execution::protocol::WireReply) {
    let command = CommandEnvelope {protocol:PROTOCOL,kind:"command".into(),request_id:request.into(),
        op:desk::OP_SESSION_INSPECT.into(),target:serde_json::json!({"session_id":id}),payload:serde_json::json!({}),
        expected_seq:None,expected_epoch:Some(1)};
    let mut receipt = fractal_execution::CommandReceipt::accepted(request,desk::OP_SESSION_INSPECT,2,"owned inspect");
    receipt.result=value;
    (command,fractal_execution::protocol::WireReply{protocol:PROTOCOL,kind:"reply".into(),receipt,snapshot_seq:2,snapshot:None})
}

fn held_runtime(id: &str) -> fractal_execution::presentation::RuntimeView {
    let mut runtime=inspect_value(id,None)["runtime"].clone();
    runtime["actor_id"]=serde_json::json!("owned-actor");
    runtime["actor_pinned"]=serde_json::json!(true);
    runtime["scope_hold_reason"]=serde_json::json!("owned_processes_unresolved");
    runtime["phase"]=serde_json::json!("scope_held");
    runtime["owned_active_processes"]=serde_json::json!(4);
    runtime["owned_baseline_processes"]=serde_json::json!(2);
    runtime["outcome"]=serde_json::json!({"attempt_id":"completed-attempt","state":"complete",
        "source":"native_terminal","observed_at":1,"connection_epoch":1,
        "native_session_id":null,"native_turn_id":null,"cause":null});
    serde_json::from_value(runtime).unwrap()
}

#[test]
fn appwindow_scope_held_preserves_send_and_addresses_stop_before_switching_tabs() {
    use std::sync::mpsc;
    Headless::install();
    let ui=AppWindow::new().unwrap();
    let mut fixture=ViewerFixture::new();
    let origin=fixture.ui.active_id().unwrap();
    let destination=fixture.ui.state.new_session("grok").unwrap();
    fixture.ui.state.active_session=Some(origin.clone());
    fixture.ui.state.presentation.selected_session=Some(origin.clone());
    fixture.ui.state.presentation.open_sessions=vec![origin.clone(),destination.clone()];
    let mut shot=fixture.ui.snapshot.clone(); shot.state=fixture.ui.state.clone(); shot.seq+=1;
    shot.runtime.insert(origin.clone(),held_runtime(&origin));
    assert!(fixture.ui.apply_snapshot(shot.clone()));
    let server=fixture.server.take().unwrap();
    let (stop_seen,stop_received)=mpsc::channel();
    let (release_stop,stop_gate)=mpsc::channel();
    let worker=std::thread::spawn(move || {
        let server=FixtureServer(Some(server));
        let deadline=Instant::now()+Duration::from_secs(5);
        let mut saw_stop=false; let mut saw_select=false;
        while !(saw_stop && saw_select) && Instant::now()<deadline {
            let Ok(event)=server.incoming.recv_timeout(Duration::from_millis(20)) else {continue;};
            let fractal_execution::ipc::ServerIncoming::Command{command,reply,..}=event else {continue;};
            assert_ne!(command.op,OP_CHAT_SEND,"Stop and a tab switch must not send a prompt");
            if command.op==OP_CHAT_STOP {
                saw_stop=true; stop_seen.send(command.clone()).unwrap();
                stop_gate.recv_timeout(Duration::from_secs(3)).unwrap();
            }
            if command.op==OP_SESSION_SELECT {
                saw_select=true;
                assert!(shot.state.select_session(command.target["session_id"].as_str().unwrap()));
            }
            shot.seq+=1;
            let receipt=fractal_execution::CommandReceipt::accepted(&command.request_id,&command.op,shot.seq,"owned scope fixture");
            let snapshot=if command.op=="snapshot" {Some(shot.clone())} else {None};
            let _=reply.send(fractal_execution::protocol::WireReply{protocol:PROTOCOL,kind:"reply".into(),receipt,
                snapshot_seq:shot.seq,snapshot});
        }
        assert!(saw_stop && saw_select,"both actual production callbacks must reach the peer");
    });
    let state=Rc::new(RefCell::new(fixture.ui));
    bind_callbacks(&ui,state.clone()); state.borrow_mut().sync(&ui);
    assert!(!ui.get_session_busy(),"a held process count is not a running turn");
    assert!(ui.get_pinned_stop_available());
    assert!(ui.get_runtime_line().contains("исход: complete"));
    assert!(ui.get_runtime_line().contains("это не признак работы модели"));
    assert!(!ui.get_runtime_line().contains("Фоновая активность native ещё наблюдается"));
    ui.invoke_stop();
    let stop=stop_received.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(stop.target["session_id"].as_str(),Some(origin.as_str()));
    assert_eq!(stop.payload,serde_json::json!({"attempt_id":"completed-attempt"}));
    assert_eq!(stop.expected_epoch,Some(1));
    ui.invoke_session_picked(destination.clone().into());
    assert_eq!(ui.get_selected_session().as_str(),destination);
    assert!(!ui.get_pinned_stop_available(),"the held actor control belongs to its source tab");
    release_stop.send(()).unwrap();
    let deadline=Instant::now()+Duration::from_secs(3);
    while state.borrow().desk.stop_pending(&origin) || !state.borrow().pending.is_empty() {
        state.borrow_mut().poll_host(); state.borrow_mut().sync(&ui);
        assert!(Instant::now()<deadline,"both correlated receipts must arrive");
        std::thread::sleep(Duration::from_millis(5));
    }
    worker.join().unwrap();
    assert_eq!(ui.get_selected_session().as_str(),destination);
    assert_eq!(state.borrow().desk.runtime_face(&origin,1).unwrap().actor_pinned,Some(true),
        "a Stop request ACK does not confirm owned-process retirement");
    drop(ui); drop(state);

    // A separate explicit Send traverses draft save and chat.send on the same
    // completed, held session. No unobserved pin may disable that gesture.
    let ui=AppWindow::new().unwrap();
    let mut fixture=ViewerFixture::new();
    let origin=fixture.ui.active_id().unwrap();
    let mut shot=fixture.ui.snapshot.clone(); shot.seq+=1;
    shot.runtime.insert(origin.clone(),held_runtime(&origin));
    fixture.ui.apply_snapshot(shot.clone());
    let commands=fixture.commands.clone();
    let worker=fixture.respond_sequence(vec![fractal_execution::protocol::OP_DRAFT_SET,OP_CHAT_SEND],shot);
    let state=Rc::new(RefCell::new(fixture.ui));
    bind_callbacks(&ui,state.clone()); state.borrow_mut().sync(&ui);
    assert!(!ui.get_session_busy());
    ui.set_draft("next explicit request".into()); ui.invoke_draft_changed(ui.get_draft());
    ui.invoke_submit(ui.get_draft());
    let deadline=Instant::now()+Duration::from_secs(3);
    while !commands.lock().unwrap().iter().any(|command|command.op==OP_CHAT_SEND)
        || state.borrow().queued_submits.contains_key(&origin) || !state.borrow().desk.sends.is_empty() {
        state.borrow_mut().poll_host(); state.borrow_mut().sync(&ui);
        assert!(Instant::now()<deadline,"a count-only pin must permit the actual next explicit send");
        std::thread::sleep(Duration::from_millis(5));
    }
    worker.join().unwrap();
    let commands=commands.lock().unwrap();
    let send=commands.iter().find(|command|command.op==OP_CHAT_SEND).unwrap();
    assert_eq!(send.target["session_id"].as_str(),Some(origin.as_str()));
    assert!(!commands.iter().any(|command|command.op==OP_CHAT_STOP));
}

#[test]
fn scope_held_stop_requires_observed_pin_and_the_current_source_connection() {
    let mut fixture=ViewerFixture::new();
    let id=fixture.ui.active_id().unwrap();
    let valid=held_runtime(&id);
    for pin in [None,Some(false)] {
        let mut runtime=valid.clone(); runtime.actor_pinned=pin;
        fixture.ui.desk.observe_runtime(&id,runtime);
        assert!(fixture.ui.held_stop_attempt(&id).is_none(),"counts alone are not a confirmed pin");
    }
    let mut runtime=valid.clone(); runtime.outcome.as_mut().unwrap().connection_epoch=Some(0);
    fixture.ui.desk.observe_runtime(&id,runtime);
    assert!(fixture.ui.held_stop_attempt(&id).is_none(),"a previous connection outcome cannot retire the actor");
    let mut runtime=valid.clone(); runtime.host_epoch=2;
    fixture.ui.desk.observe_runtime(&id,runtime);
    assert!(fixture.ui.held_stop_attempt(&id).is_none(),"a previous host identity is not reused");
    fixture.ui.desk.observe_runtime(&id,valid.clone());
    assert_eq!(fixture.ui.held_stop_attempt(&id),Some("completed-attempt"));
    assert!(!fixture.ui.session_is_busy(&id));
    let mut cleanup=valid.clone(); cleanup.observed_at+=1; cleanup.busy=true;
    cleanup.scope_hold_reason=Some("cleanup_pending".into()); cleanup.attempt_id=Some("completed-attempt".into());
    fixture.ui.desk.observe_runtime(&id,cleanup);
    assert!(fixture.ui.session_is_busy(&id),"confirmed cleanup is distinct from count-only scope holding");
    assert_eq!(fixture.ui.held_stop_attempt(&id),Some("completed-attempt"));
    fixture.ui.desk.observe_runtime(&id,valid);
    assert!(fixture.ui.session_is_busy(&id),"a late older inspect cannot undo confirmed cleanup");
}

#[test]
fn stale_inspect_cannot_bypass_desk_and_replace_the_second_session_consumer() {
    let mut fixture=ViewerFixture::new();
    let id="outside-snapshot";
    fixture.ui.desk.inspect_intent(id); fixture.ui.desk.note_inspect("old".into(),id,false);
    fixture.ui.desk.inspect_intent(id); fixture.ui.desk.note_inspect("new".into(),id,false);
    let (command,reply)=inspect_wire(id,"new",inspect_value(id,Some("attempt-current")));
    fixture.ui.route_contract(&command,&reply);
    assert_eq!(fixture.ui.inspected_sessions[id].in_flight.as_deref(),Some("attempt-current"));
    let (command,reply)=inspect_wire(id,"old",inspect_value(id,None));
    fixture.ui.inspect_inflight.insert(id.into(),"still-live".into());
    fixture.ui.route_contract(&command,&reply);
    assert_eq!(fixture.ui.inspected_sessions[id].in_flight.as_deref(),Some("attempt-current"));
    assert_eq!(fixture.ui.inspect_inflight[id],"still-live");
}

#[test]
fn inspected_session_cache_retains_thin_headers_and_evicts_closed_history() {
    let mut fixture=ViewerFixture::new();
    for index in 0..80 {
        let id=fixture.ui.state.new_session("grok").unwrap();
        fixture.ui.state.session_mut(&id).unwrap().messages.push(ChatMessage::new("tool","fixture",&"x".repeat(32_000)));
        let request=format!("inspect-{index}");
        fixture.ui.desk.inspect_intent(&id); fixture.ui.desk.note_inspect(request.clone(),&id,false);
        let (command,reply)=inspect_wire(&id,&request,inspect_value(&id,None));
        fixture.ui.route_contract(&command,&reply);
    }
    assert!(fixture.ui.inspected_sessions.len()<=64);
    assert!(fixture.ui.inspected_sessions.values().all(|session|session.messages.is_empty()));
    assert_eq!(fixture.ui.state.iter_sessions().filter(|session|!session.messages.is_empty()).count(),80);
}

#[test]
fn close_before_debounce_waits_for_the_exact_draft_ack() {
    let mut fixture=ViewerFixture::new();
    fixture.ui.draft_changed("last edit before close".into());
    let peer=fixture.respond(fractal_execution::protocol::OP_DRAFT_SET,fixture.ui.snapshot.clone());
    fixture.ui.begin_close();
    assert!(!fixture.ui.close_ready());
    let deadline=Instant::now()+Duration::from_secs(3);
    while fixture.ui.desk.has_unsaved_drafts() && Instant::now()<deadline {
        fixture.ui.poll_host(); std::thread::sleep(Duration::from_millis(5));
    }
    peer.join().unwrap();
    assert_eq!(fixture.ui.active().unwrap().draft,"last edit before close");
    assert!(fixture.ui.close_ready());
}

#[test]
fn selected_loading_session_keeps_actual_input_across_unrelated_snapshots() {
    Headless::install();
    let ui=AppWindow::new().unwrap();
    let mut fixture=ViewerFixture::new();
    fixture.ui.desk.accept_session_page(&serde_json::json!({"items":[{
        "id":"loading-B","project_id":null,"title":"B","provider":"grok"}],"next":null,"complete":true,"revision":1}),false).unwrap();
    fixture.ui.desk.select_local("loading-B"); fixture.ui.desk.mark_view_dirty();
    let mut unrelated=fixture.ui.snapshot.clone(); unrelated.seq+=1;
    let state=Rc::new(RefCell::new(fixture.ui));
    bind_callbacks(&ui,state.clone()); state.borrow_mut().sync(&ui);
    assert_eq!(ui.get_selected_session().as_str(),"loading-B");
    ui.set_draft("abc".into()); ui.invoke_draft_changed(ui.get_draft());
    state.borrow_mut().apply_snapshot(unrelated); state.borrow_mut().sync(&ui);
    assert_eq!(ui.get_draft().as_str(),"abc");
    ui.set_draft("abcd".into()); ui.invoke_draft_changed(ui.get_draft());
    assert_eq!(state.borrow().desk.composer("loading-B"),Some("abcd"));
    assert_eq!(state.borrow().desk.known_config_revision("loading-B"),None,"loading does not invent revision zero");
    fixture.server.stop();
    drop(ui); drop(state);
}

#[test]
fn project_callbacks_open_nongit_create_and_keep_empty_focus_bound_to_the_project() {
    Headless::install();
    let ui=AppWindow::new().unwrap();
    let mut fixture=ViewerFixture::new();
    let parent=std::env::temp_dir().join(new_id("fractal-window-projects"));
    std::fs::create_dir(&parent).unwrap();
    let _project_cleanup=FixtureHome(parent.clone());
    let existing=parent.join("nongit"); std::fs::create_dir(&existing).unwrap();
    let commands=fixture.commands.clone();
    let peer=fixture.respond_sequence(vec![OP_PROJECT_ENSURE,OP_SESSION_CREATE,desk::OP_PROJECT_CREATE,desk::OP_VIEWER_SAVE],fixture.ui.snapshot.clone());
    let state=Rc::new(RefCell::new(fixture.ui));
    bind_callbacks(&ui,state.clone()); state.borrow_mut().sync(&ui);
    ui.invoke_open_existing(existing.display().to_string().into());
    let deadline=Instant::now()+Duration::from_secs(4);
    while ui.get_project_name().as_str()!="nongit" || ui.get_has_session() {
        state.borrow_mut().poll_host(); state.borrow_mut().sync(&ui);
        assert!(Instant::now()<deadline,"existing directory must become the visible empty project context");
        std::thread::sleep(Duration::from_millis(5));
    }
    let project=state.borrow().selected_project_id().expect("empty project still has an exact identity");
    assert!(state.borrow().active_id().is_none());
    assert!(!existing.join(".git").exists());
    ui.invoke_new_session();
    while !ui.get_has_session() {
        state.borrow_mut().poll_host(); state.borrow_mut().sync(&ui);
        assert!(Instant::now()<deadline,"explicit New creates a bound logical conversation");
        std::thread::sleep(Duration::from_millis(5));
    }
    let log=commands.lock().unwrap();
    let created=log.iter().find(|command|command.op==OP_SESSION_CREATE).unwrap();
    assert_eq!(created.payload["project_id"].as_str(),Some(project.as_str()));
    drop(log);
    ui.invoke_project_create(parent.display().to_string().into(),"created-child".into());
    while ui.get_project_name().as_str()!="created-child" || !state.borrow().desk.view_is_saved() {
        state.borrow_mut().poll_host(); state.borrow_mut().sync(&ui);
        assert!(Instant::now()<deadline,"create receipt must reach project/view consumers");
        std::thread::sleep(Duration::from_millis(5));
    }
    peer.join().unwrap();
    assert!(parent.join("created-child").is_dir());
    assert!(!ui.get_has_session(),"opening a new directory does not manufacture an empty conversation");
    assert!(commands.lock().unwrap().iter().all(|command|!matches!(command.op.as_str(),OP_CHAT_SEND|OP_WORK_START|desk::OP_NATIVE_COMMAND|OP_CHAT_STOP)));
    drop(ui); drop(state);
}

#[test]
fn actual_mode_picker_uses_offered_id_and_waits_for_native_effective_fact() {
    Headless::install();
    let ui=AppWindow::new().unwrap();
    let mut fixture=ViewerFixture::new();
    let id=fixture.ui.active_id().unwrap();
    let face=fixture.ui.desk.config.entry(id.clone()).or_default();
    face.revision=Some(4);face.known=true;face.effective_mode="provider-mode-a".into();
    face.modes=vec![
        desk::FaceCap{id:"provider-mode-a".into(),label:"Native A".into(),supported:true,enforcement:"native".into(),reason:"dialogue mode".into()},
        desk::FaceCap{id:"provider-mode-b".into(),label:"Native B".into(),supported:true,enforcement:"native".into(),reason:"dialogue mode".into()},
        desk::FaceCap{id:"unsupported-mode".into(),label:"Unavailable".into(),supported:false,enforcement:"unsupported".into(),reason:"no verified route".into()},
    ];
    let server=fixture.server.take().unwrap();
    let captured=std::sync::Arc::new(std::sync::Mutex::new(None::<CommandEnvelope>));
    let captured_worker=captured.clone();
    let mode_snapshot=fixture.ui.snapshot.clone();
    let worker=std::thread::spawn(move||{
        let server=FixtureServer(Some(server));
        let deadline=Instant::now()+Duration::from_secs(3);
        while Instant::now()<deadline {
            let Ok(fractal_execution::ipc::ServerIncoming::Command{command,reply,..})=server.incoming.recv_timeout(Duration::from_millis(20))else{continue;};
            let wanted=command.op==OP_CHAT_CONFIG;
            let mut receipt=fractal_execution::CommandReceipt::accepted(&command.request_id,&command.op,2,"owned mode peer");
            if wanted {
                *captured_worker.lock().unwrap()=Some(command.clone());
                receipt.result=serde_json::json!({"revision":5,"requested_model":"","requested_effort":"","requested_mode":"provider-mode-b",
                    "effective_model":null,"effective_effort":null,"effective_mode":"provider-mode-a","pending":true,"models":[],"modes":[]});
            }
            let snapshot=if command.op=="snapshot"{Some(mode_snapshot.clone())}else{None};
            let _=reply.send(fractal_execution::protocol::WireReply{protocol:PROTOCOL,kind:"reply".into(),receipt,snapshot_seq:2,snapshot});
            if wanted{return;}
        }
        panic!("mandatory mode request did not arrive");
    });
    let state=Rc::new(RefCell::new(fixture.ui));
    bind_callbacks(&ui,state.clone());state.borrow_mut().sync(&ui);
    assert_eq!(ui.get_available_modes().row_count(),2,"unsupported mode is not an enabled choice");
    ui.invoke_mode_picked("provider-mode-b".into());
    assert_eq!(state.borrow().desk.config[&id].effective_mode,"provider-mode-a");
    let deadline=Instant::now()+Duration::from_secs(3);
    while state.borrow().desk.config[&id].request_inflight {
        state.borrow_mut().poll_host();state.borrow_mut().sync(&ui);
        assert!(Instant::now()<deadline);std::thread::sleep(Duration::from_millis(5));
    }
    worker.join().unwrap();
    let command=captured.lock().unwrap().clone().expect("actual chat.config mode on wire");
    let request:fractal_execution::presentation::ChatConfigRequest=serde_json::from_value(command.payload.clone()).unwrap();
    assert_eq!(command.target["session_id"].as_str(),Some(id.as_str()));
    assert_eq!(request.mode.as_deref(),Some("provider-mode-b"));assert_eq!(request.expected_config_revision,4);
    assert!(request.model.is_none() && request.effort.is_none(),"mode choice does not reset companion settings");
    assert_eq!(state.borrow().desk.config[&id].effective_mode,"provider-mode-a","host admission is not a native mode update");
    assert!(state.borrow().desk.config[&id].pending);
    drop(ui);drop(state);
}

#[test]
fn polling_cannot_overwrite_unsaved_draft_and_new_epoch_needs_reattach() {
    let mut f = ViewerFixture::new();
    let mut old = f.ui.snapshot.clone();
    f.ui.draft_changed("new unsaved draft".into());
    old.seq += 1;
    old.state.active_session_mut().unwrap().draft = "stale saved draft".into();
    assert!(f.ui.apply_snapshot(old.clone()));
    assert_eq!(f.ui.active().unwrap().draft, "new unsaved draft");
    let id = f.ui.active_id();
    old.host_epoch += 1;
    old.state.active_session = None;
    assert!(!f.ui.apply_snapshot(old));
    assert_eq!(f.ui.active_id(), id);
    assert_eq!(f.ui.active().unwrap().draft, "new unsaved draft");
}

#[test]
fn async_submit_receipt_keeps_a_newer_draft_and_never_waits_on_the_renderer() {
    let mut f = ViewerFixture::new();
    // A prepared CLI can report its default without an explicit user choice.
    // That observed value must not change the requested capture basis of Send.
    let id = f.ui.active_id().unwrap();
    let config = f.ui.desk.config.entry(id).or_default();
    config.known = true;
    config.effective_model = "observed-default".into();
    config.effective_effort = "medium".into();
    config.revision = Some(0);
    f.ui.draft_changed("first submitted request".into());
    let mut accepted = f.ui.snapshot.clone();
    accepted.state.active_session_mut().unwrap().draft.clear();
    let responder = f.respond(OP_CHAT_SEND, accepted);
    let started = Instant::now();
    f.ui.submit("first submitted request".into());
    assert!(started.elapsed() < Duration::from_millis(100));
    assert_eq!(f.ui.active().unwrap().draft, "first submitted request");
    f.ui.draft_changed("new draft typed before ACK".into());
    let deadline = Instant::now() + Duration::from_secs(3);
    while !f.ui.pending.is_empty() && Instant::now() < deadline {
        f.ui.poll_host();
        std::thread::sleep(Duration::from_millis(5));
    }
    responder.join().unwrap();
    assert!(f.ui.pending.is_empty());
    assert_eq!(f.ui.active().unwrap().draft, "new draft typed before ACK");
}

#[test]
fn switching_view_during_background_turn_preserves_both_session_drafts() {
    let mut f = ViewerFixture::new();
    let origin = f.ui.active_id().unwrap();
    f.ui.state.active_session_mut().unwrap().in_flight = Some("background-attempt".into());
    f.ui.busy = true;
    f.ui.draft_changed("background draft".into());
    let mut selected = f.ui.snapshot.clone();
    selected.state = f.ui.state.clone();
    let destination = selected.state.new_session("grok").unwrap();
    selected.state.active_session_mut().unwrap().draft = "destination draft".into();
    let responder = f.respond(OP_SESSION_SELECT, selected);
    f.ui.select_session(&destination);
    let deadline = Instant::now() + Duration::from_secs(3);
    while !f.ui.active().is_some_and(|session| session.id == destination && session.draft == "destination draft")
        && Instant::now() < deadline {
        f.ui.poll_host(); std::thread::sleep(Duration::from_millis(5));
    }
    responder.join().unwrap();
    assert_eq!(f.ui.active_id().as_deref(), Some(destination.as_str()));
    assert_eq!(f.ui.active().unwrap().draft, "destination draft");
    assert_eq!(f.ui.state.session(&origin).unwrap().draft, "background draft");
    assert_eq!(f.ui.state.session(&origin).unwrap().in_flight.as_deref(), Some("background-attempt"));
}

#[test]
fn work_projection_distinguishes_receipts_revocation_and_partial_outcomes() {
    for (source, rendered) in [("native_accepted", "native-accepted"), ("output_observed", "output-observed"),
        ("revoke_requested", "revoke-requested"), ("partial", "partial"), ("stale_revision", "stale"),
        ("continuation_terminal", "continued"), ("unknown", "unknown"), ("future", "unavailable")] {
        assert_eq!(Ui::display_stage(source), rendered);
    }
}

fn permission(kind: &str, id: &str) -> PermissionRequest {
    PermissionRequest {
        id: "opaque".into(),
        title: "tool".into(),
        detail: String::new(),
        options: vec![
            PermissionOption { id: "1".into(), label: "Remember".into(), kind: "allow_always".into() },
            PermissionOption { id: id.into(), label: "No".into(), kind: kind.into() },
        ],
    }
}

#[test]
fn permission_semantics_use_kind_not_caption_or_position() {
    let mut p = permission("reject_once", "2");
    assert!(pick_permission_option(&p, "allow-once").is_none());
    assert_eq!(pick_permission_option(&p, "deny").as_deref(), Some("2"));
    p.options.push(PermissionOption { id: "3".into(), label: "Yes".into(), kind: "allow_once".into() });
    assert_eq!(pick_permission_option(&p, "allow-once").as_deref(), Some("3"));
    p.options.retain(|o| o.kind == "allow_always");
    assert!(pick_permission_option(&p, "allow-once").is_none());
    assert!(pick_permission_option(&p, "deny").is_none());
    p.options[0].kind.clear();
    p.options[0].id = "approve_all_future_requests".into();
    assert!(pick_permission_option(&p, "allow-once").is_none());
}

#[test]
fn cancel_turn_is_not_presented_as_decline_and_does_not_hide_real_decline() {
    let mut p = permission("cancel_turn", "cancel");
    assert!(pick_permission_option(&p, "deny").is_none());
    assert!(pick_permission_option(&p, "allow-once").is_none());
    p.options.push(PermissionOption { id: "decline".into(), label: "Decline this operation".into(), kind: "reject_once".into() });
    assert_eq!(pick_permission_option(&p, "deny").as_deref(), Some("decline"));
}

#[test]
fn unknown_work_stage_never_renders_as_success_vocabulary() {
    assert_eq!(Ui::display_stage("issued"), "running");
    assert_eq!(Ui::display_stage("result_ready"), "result");
    assert_eq!(Ui::display_stage("unknown"), "unknown");
    assert_eq!(Ui::display_stage("future-unrecognized-stage"), "unavailable");
}

#[test]
fn long_strings_are_unicode_safe() {
    assert_eq!(short_chars("Привет", 4), "При…");
    assert_eq!(short_chars("ok", 4), "ok");
    assert!(short_path(r"C:\Users\admin\fractal\dev\window-prototype", 20).contains('…'));
}

#[test]
fn slint_reading_stays_available_while_a_session_is_busy() {
    Headless::install();
    let ui = AppWindow::new().unwrap();
    ui.set_has_session(true);
    ui.set_session_busy(true);
    ui.set_live_page1(ModelRc::new(VecModel::from(vec![card("text", "QA", "Already received answer", "")])));
    r4::project(&ui);
    assert_eq!(ui.global::<ChatState>().get_mode().as_str(), "running");
    assert!(ui.global::<ChatState>().get_feed().iter().any(|row| row.body == "Already received answer"));
    assert!(!ui.global::<ChatState>().get_provider_reason().is_empty());
    assert!(ui.get_navigation_open(), "a busy conversation leaves history navigation available");
}

#[test]
fn appwindow_callbacks_keep_the_other_session_and_the_stop_target() {
    use std::sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}, mpsc};
    let _platform = Headless::install();
    let ui = AppWindow::new().expect("real generated AppWindow");
    ui.set_motion(false);
    let mut fixture = ViewerFixture::new();
    let origin = fixture.ui.active_id().unwrap();
    let destination = fixture.ui.state.new_session("grok").unwrap();
    fixture.ui.state.active_session = Some(origin.clone());
    fixture.ui.state.presentation.selected_session = Some(origin.clone());
    fixture.ui.state.presentation.open_sessions = vec![origin.clone(), destination.clone()];
    fixture.ui.state.presentation.revision += 1;
    let mut shot = fixture.ui.snapshot.clone();
    shot.state = fixture.ui.state.clone();
    for id in [&origin, &destination] {
        let session=shot.state.session_mut(id).unwrap();
        session.model="a-model".into(); session.effort="high".into();
    }
    let catalog: fractal_execution::protocol::CatalogView = serde_json::from_value(serde_json::json!({
        "models":[
            {"id":"a-model","label":"A","detail":"owned fixture","efforts":[{"id":"high","label":"High","detail":""},{"id":"low","label":"Low","detail":""}],"default_effort":"high"},
            {"id":"b-model","label":"B","detail":"owned fixture","efforts":[{"id":"high","label":"High","detail":""},{"id":"low","label":"Low","detail":""}],"default_effort":"high"}
        ]
    })).unwrap();
    shot.catalogs.insert(origin.clone(), catalog.clone());
    shot.catalogs.insert(destination.clone(), catalog);
    shot.seq += 1;
    fixture.ui.apply_snapshot(shot.clone());
    let server = fixture.server.take().unwrap();
    let captured = Arc::new(Mutex::new(Vec::<CommandEnvelope>::new()));
    let captured_worker = captured.clone();
    let stopped = Arc::new(AtomicBool::new(false));
    let stopped_worker = stopped.clone();
    let (send_seen, send_received) = mpsc::channel();
    let (release_send, send_gate) = mpsc::channel();
    let (config_seen, config_received) = mpsc::channel();
    let (release_config, config_gate) = mpsc::channel();
    let worker = std::thread::spawn(move || {
            let server=FixtureServer(Some(server));
        let mut seq = 10u64;
        let mut view_revision = shot.state.presentation.revision;
        let mut first_send=true;
        let mut config_revision=0u64;
        while !stopped_worker.load(Ordering::SeqCst) {
            let Ok(event) = server.incoming.recv_timeout(Duration::from_millis(20)) else { continue; };
            let fractal_execution::ipc::ServerIncoming::Command { command, reply, .. } = event else { continue };
            captured_worker.lock().unwrap().push(command.clone());
            seq += 1;
            let id = command.target.get("session_id").and_then(Value::as_str).unwrap_or("");
            let result = match command.op.as_str() {
                OP_CHAT_SEND => {
                    send_seen.send(command.clone()).unwrap();
                    if first_send {
                        first_send=false;
                        send_gate.recv_timeout(Duration::from_secs(3)).expect("test releases the real send ACK");
                    }
                    let session=shot.state.session_mut(id).unwrap();
                    assert_eq!(command.payload["expected_draft_revision"].as_u64(),Some(session.draft_revision));
                    assert_eq!(command.payload["expected_config_revision"].as_u64(),Some(session.config_revision));
                    let cleared=session.draft==command.payload["text"].as_str().unwrap();
                    if cleared { session.draft.clear(); session.draft_revision+=1; }
                    serde_json::to_value(fractal_execution::presentation::ChatSendResult {
                        attempt_id: format!("attempt-{id}"),
                        config_revision: command.payload["expected_config_revision"].as_u64().unwrap(),
                        draft_ack: fractal_execution::presentation::DraftAck {
                            session_id: id.to_string(), draft_revision: session.draft_revision,
                            client_edit_id: command.payload["client_edit_id"].as_str().unwrap().to_string(),
                            cleared,
                        },
                    }).unwrap()
                }
                "draft.set" => {
                    let session=shot.state.session_mut(id).unwrap();
                    assert_eq!(command.payload["expected_draft_revision"].as_u64(),Some(session.draft_revision));
                    let text=command.payload["text"].as_str().unwrap();
                    if session.draft!=text { session.draft=text.to_string(); session.draft_revision+=1; }
                    serde_json::json!({"session_id":id,"draft_revision":session.draft_revision,
                        "client_edit_id":command.payload["client_edit_id"],"cleared":false})
                },
                OP_CHAT_CONFIG => {
                    let session=shot.state.session_mut(id).unwrap();
                    assert_eq!(command.payload["expected_config_revision"].as_u64(),Some(session.config_revision));
                    config_revision+=1;
                    session.config_revision=config_revision;
                    session.model=command.payload["model"].as_str().unwrap().into();
                    session.effort=command.payload["effort"].as_str().unwrap().into();
                    if config_revision==1 {
                        config_seen.send(command.clone()).unwrap();
                        config_gate.recv_timeout(Duration::from_secs(3)).expect("test releases the real config ACK");
                    }
                    serde_json::json!({
                        "revision": config_revision, "requested_model": command.payload["model"],
                        "requested_effort": command.payload["effort"], "requested_mode": null,
                        "effective_model": null, "effective_effort": null, "effective_mode": null,
                        "pending": true, "models": shot.catalogs.get(id).unwrap().models, "modes": []
                    })
                },
                desk::OP_VIEWER_SAVE => { view_revision += 1; serde_json::json!({"revision": view_revision}) }
                desk::OP_SESSION_INSPECT => {
                    let session=shot.state.session(id).unwrap();
                    let mut view=inspect_value(id,session.in_flight.as_deref());
                    view["draft"]=serde_json::json!(session.draft);
                    view["draft_revision"]=serde_json::json!(session.draft_revision);
                    view["summary"]["draft_revision"]=serde_json::json!(session.draft_revision);
                    view["config"]["revision"]=serde_json::json!(session.config_revision);
                    view["config"]["requested_model"]=serde_json::json!(session.model);
                    view["config"]["requested_effort"]=serde_json::json!(session.effort);
                    view["config"]["models"]=serde_json::json!(shot.catalogs.get(id).unwrap().models);
                    view
                },
                fractal_execution::protocol::OP_HISTORY => serde_json::json!({
                    "session_id":id,"fragments":[],"next":null,"complete":true
                }),
                desk::OP_SESSION_LIST | desk::OP_PROJECT_LIST | desk::OP_ACTIVITY_PAGE =>
                    serde_json::json!({"items":[],"next":null,"complete":true,"revision":1}),
                _ => serde_json::json!({}),
            };
            let mut receipt = fractal_execution::CommandReceipt::accepted(
                &command.request_id, &command.op, seq, "scripted owned peer");
            receipt.result = result;
            let snapshot = if command.op == "snapshot" {
                let mut next = shot.clone(); next.seq = seq; Some(next)
            } else { None };
            let _ = reply.send(fractal_execution::protocol::WireReply {
                protocol: PROTOCOL, kind: "reply".into(), receipt,
                snapshot_seq: seq, snapshot,
            });
        }
        server.stop();
    });
    let state = Rc::new(RefCell::new(fixture.ui));
    bind_callbacks(&ui, state.clone());
    state.borrow_mut().sync(&ui);
    ui.set_draft("send A".into());
    ui.invoke_draft_changed(ui.get_draft());
    ui.invoke_submit(ui.get_draft());
    let send_deadline = Instant::now() + Duration::from_secs(2);
    let sent = loop {
        state.borrow_mut().poll_host();
        if let Ok(sent) = send_received.try_recv() { break sent; }
        assert!(Instant::now() < send_deadline, "mandatory real chat.send after exact draft save");
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(sent.target["session_id"].as_str(), Some(origin.as_str()));
    assert!(sent.payload["client_edit_id"].is_string());
    assert!(state.borrow().desk.sends.contains_key(&sent.request_id));
    ui.set_draft("new A".into());
    ui.invoke_draft_changed(ui.get_draft());
    ui.invoke_stop();
    ui.invoke_session_picked(destination.clone().into());
    assert_eq!(ui.get_selected_session().as_str(), destination);
    assert_eq!(ui.get_draft().as_str(), "", "production sync changes actual composer to B");
    ui.set_draft("draft B".into());
    ui.invoke_draft_changed(ui.get_draft());
    ui.invoke_effort_picked("low".into());
    ui.invoke_model_picked("b-model".into());
    assert_eq!(ui.get_selected_model().as_str(),"b-model");
    assert_eq!(ui.get_selected_effort().as_str(),"low");
    ui.invoke_submit(ui.get_draft());
    assert!(ui.get_available_models().row_count() >= 2, "the real picker has offered models");
    assert_eq!(state.borrow().desk.composer(&origin), Some("new A"));
    release_send.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut first_config=None;
    loop {
        state.borrow_mut().poll_host(); state.borrow_mut().sync(&ui);
        if first_config.is_none() { first_config=config_received.try_recv().ok(); }
        let got_stop=captured.lock().unwrap().iter().any(|request|request.op==OP_CHAT_STOP);
        if !state.borrow().desk.sends.contains_key(&sent.request_id) && got_stop && first_config.is_some() { break; }
        assert!(Instant::now()<deadline,"real A ACK, Stop and first B config must traverse the peer");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(ui.get_draft().as_str(),"draft B","late A reply leaves actual B input while config waits");
    assert_eq!(state.borrow().desk.composer(&origin),Some("new A"));
    let first_config=first_config.unwrap();
    assert_eq!(first_config.payload["model"],"a-model");
    assert_eq!(first_config.payload["effort"],"low");
    release_config.send(()).unwrap();
    loop {
        state.borrow_mut().poll_host(); state.borrow_mut().sync(&ui);
        let sent_b=captured.lock().unwrap().iter().any(|request|request.op==OP_CHAT_SEND && request.target["session_id"]==destination);
        let pending_b=state.borrow().desk.sends.values().any(|capture|capture.session_id==destination)
            || state.borrow().queued_submits.contains_key(&destination);
        if sent_b && !pending_b { break; }
        assert!(Instant::now()<deadline,"coalesced config ACK and B send must finish");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(ui.get_draft().as_str(),"","confirmed B ACK clears only its captured edit");
    let log=captured.lock().unwrap();
    let stop=log.iter().find(|request|request.op==OP_CHAT_STOP).expect("actual Stop on wire");
    assert_eq!(stop.target["session_id"].as_str(),Some(origin.as_str()));
    let configs:Vec<_>=log.iter().filter(|request|request.op==OP_CHAT_CONFIG).collect();
    assert_eq!(configs.len(),2);
    assert_eq!(configs[0].payload["expected_config_revision"],0);
    assert_eq!(configs[1].payload["model"],"b-model");
    assert_eq!(configs[1].payload["effort"],"low","companion effort is the newer user intent");
    assert_eq!(configs[1].payload["expected_config_revision"],1);
    let sent_b=log.iter().find(|request|request.op==OP_CHAT_SEND && request.target["session_id"]==destination).unwrap();
    assert_eq!(sent_b.payload["expected_config_revision"],2,"Send waits for the accepted requested configuration");
    assert_eq!(sent_b.payload["text"],"draft B");
    assert_eq!(state.borrow().desk.composer(&origin),Some("new A"));
    drop(log);
    stopped.store(true, Ordering::SeqCst);
    worker.join().expect("owned scripted peer joined");
    drop(ui);
    drop(state);
}

#[test]
fn real_window_reader_reaches_a_large_middle_tool_through_history_wire() {
    use std::sync::{Arc, atomic::{AtomicBool, AtomicUsize, Ordering}};
    Headless::install();
    let ui = AppWindow::new().unwrap();
    ui.set_motion(false);
    let mut fixture = ViewerFixture::new();
    let session = fixture.ui.active_id().unwrap();
    // Exercise the required >2MB boundary without turning this UI contract
    // test into an unrelated throughput benchmark of the old pager's SHA loop.
    let body = "Юникод🙂 инструмент\n".repeat(60_000);
    assert!(body.len() > 2_000_000);
    let mut durable = fixture.ui.state.clone();
    durable.session_mut(&session).unwrap().messages = vec![
        ChatMessage::new("tool", "owned fixture", &body),
        ChatMessage::new("assistant", "owned fixture", "trailing assistant"),
    ];
    // The live snapshot deliberately has only a tiny preview. Durable pages
    // come from the real production history handler in the scripted peer.
    fixture.ui.state.session_mut(&session).unwrap().messages = vec![
        ChatMessage::new("tool", "owned fixture", "bounded preview"),
        ChatMessage::new("assistant", "owned fixture", "trailing assistant"),
    ];
    let mut shot = fixture.ui.snapshot.clone();
    shot.state = fixture.ui.state.clone(); shot.history_truncated = true; shot.seq += 1;
    fixture.ui.apply_snapshot(shot.clone());
    let server = fixture.server.take().unwrap();
    let stopped = Arc::new(AtomicBool::new(false));
    let stopped_worker = stopped.clone();
    let effects = Arc::new(AtomicUsize::new(0));
    let effects_worker = effects.clone();
    let history_calls=Arc::new(AtomicUsize::new(0));
    let history_calls_worker=history_calls.clone();
    let worker = std::thread::spawn(move || {
            let server=FixtureServer(Some(server));
        let mut seq = 10;
        let worker_deadline=Instant::now()+Duration::from_secs(45);
        while !stopped_worker.load(Ordering::SeqCst) && Instant::now()<worker_deadline {
            let Ok(event) = server.incoming.recv_timeout(Duration::from_millis(20)) else { continue; };
            let fractal_execution::ipc::ServerIncoming::Command { command, reply, .. } = event else { continue };
            seq += 1;
            let receipt = if command.op == fractal_execution::protocol::OP_HISTORY {
                history_calls_worker.fetch_add(1,Ordering::SeqCst);
                fractal_execution::history::handle(&durable, &command, seq)
            } else {
                if matches!(command.op.as_str(), OP_CHAT_SEND | OP_WORK_START | desk::OP_NATIVE_COMMAND) {
                    effects_worker.fetch_add(1, Ordering::SeqCst);
                }
                fractal_execution::CommandReceipt::accepted(&command.request_id, &command.op, seq, "owned reader peer")
            };
            let snapshot = if command.op == "snapshot" { let mut next = shot.clone(); next.seq = seq; Some(next) } else { None };
            let _ = reply.send(fractal_execution::protocol::WireReply {
                protocol:PROTOCOL, kind:"reply".into(), receipt, snapshot_seq:seq, snapshot,
            });
        }
        server.stop();
    });
    let state = Rc::new(RefCell::new(fixture.ui));
    bind_callbacks(&ui, state.clone());
    state.borrow_mut().sync(&ui);
    ui.invoke_reader_open_message("1".into());
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut collected = String::new();
    loop {
        while state.borrow().body_reader.inflight() {
            state.borrow_mut().poll_host(); state.borrow_mut().sync(&ui);
            assert!(Instant::now() < deadline, "real UI reader must finish a bounded history page: calls={} collected={} offset={} closed={} note={} status={}",
                history_calls.load(Ordering::SeqCst),collected.len(),state.borrow().body_reader.byte_offset(),state.borrow().client.is_closed(),
                state.borrow().body_reader.note(),state.borrow().status);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(ui.get_reader_open());
        let chunk = ui.get_reader_body().to_string();
        assert!(!chunk.is_empty(), "no absent-body skip may pass this test");
        assert!(chunk.len() <= reader::DISPLAY_BYTES);
        assert_eq!(state.borrow().body_reader.byte_offset(), collected.len());
        collected.push_str(&chunk);
        assert!(state.borrow().body_reader.storage_bytes() <= reader::WIRE_BYTES + 96 * 1024);
        if !ui.get_reader_can_next() { break; }
        ui.invoke_reader_step(1);
    }
    assert_eq!(collected, body, "every byte of the middle tool is visible through actual Slint properties");
    assert!(ui.get_reader_can_next_message());
    ui.invoke_reader_step(2);
    while state.borrow().body_reader.inflight() {
        state.borrow_mut().poll_host(); state.borrow_mut().sync(&ui);
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(ui.get_reader_body().as_str(), "trailing assistant");
    assert_eq!(effects.load(Ordering::SeqCst), 0, "reading does not dispatch a model or work");
    ui.invoke_reader_close();
    assert!(!ui.get_reader_open());
    stopped.store(true, Ordering::SeqCst);
    worker.join().unwrap();
    drop(ui); drop(state);
}

/// Literal copied product host -> production Viewer/controller -> AppWindow.
/// The only offline write follows physical clean exit, uses store validation,
/// and creates owned QA history. This is not a model/tool or memory test.
#[test]
#[ignore = "finite real-product-host history proof; explicit fresh owned root and executables"]
fn real_product_host_history_reader_whole_case() {
    use std::process::{Child, Command, Stdio};
    use slint::platform::WindowEvent;
    let root=PathBuf::from(std::env::var_os("FRACTAL_CONNECTED_HISTORY_ROOT").expect("owned proof root"));
    assert!(root.is_dir());
    let home=root.join("authority"); assert!(!home.exists(),"fresh owned authority only");
    let host=PathBuf::from(std::env::var_os("FRACTAL_HOST_EXE").expect("copied product host"));
    let peer=PathBuf::from(std::env::var_os("FRACTAL_CODEX_EXE").expect("owned synthetic metadata peer"));
    assert!(host.is_file() && peer.is_file());
    let audit=root.join("peer-audit"); std::fs::create_dir(&audit).unwrap();
    struct OwnedHost { child:Child, home:PathBuf, finished:bool }
    impl OwnedHost {
        fn start(host:&std::path::Path, home:&std::path::Path, root:&std::path::Path, peer:&std::path::Path, audit:&std::path::Path, label:&str)->Self {
            let mut command=Command::new(host);
            command.args(["host","--home"]).arg(home).arg("--cwd").arg(root)
                .env("FRACTAL_CODEX_EXE",peer).env("FRACTAL_GROK_EXE",root.join("absent-grok.exe"))
                .env("FRACTAL_DSH_CMD",root.join("absent-dsh.cmd")).env("FRACTAL_OWNED_PEER_AUDIT",audit)
                .stdin(Stdio::null()).stdout(std::fs::File::create(root.join(format!("{label}.stdout.log"))).unwrap())
                .stderr(std::fs::File::create(root.join(format!("{label}.stderr.log"))).unwrap());
            #[cfg(windows)] { use std::os::windows::process::CommandExt; command.creation_flags(0x08000000); }
            Self{child:command.spawn().expect("owned copied host starts"),home:home.into(),finished:false}
        }
        fn client(&mut self)->fractal_execution::ipc::Client {
            let deadline=Instant::now()+Duration::from_secs(10);
            loop {
                if let Ok(client)=fractal_execution::ipc::Client::attach(&self.home,"window") {return client;}
                assert!(self.child.try_wait().unwrap().is_none(),"owned host exited before attach");
                assert!(Instant::now()<deadline,"owned host attach deadline");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        fn shutdown(&mut self,client:&fractal_execution::ipc::Client)->Value {
            let reply=client.call(CommandEnvelope{protocol:PROTOCOL,kind:"command".into(),request_id:new_id("history-shutdown"),
                op:"host.shutdown".into(),target:Value::Null,payload:Value::Null,expected_seq:None,expected_epoch:Some(client.host_epoch)},Duration::from_secs(5)).unwrap();
            assert_eq!(reply.receipt.outcome,"accepted");
            let deadline=Instant::now()+Duration::from_secs(8);
            let exit=loop {if let Some(exit)=self.child.try_wait().unwrap(){break exit;}
                assert!(Instant::now()<deadline,"owned host physical exit deadline");std::thread::sleep(Duration::from_millis(20));};
            self.finished=true; assert_eq!(exit.code(),Some(0));
            serde_json::json!({"pid":self.child.id(),"epoch":client.host_epoch,"receipt":reply.receipt,"physical_exit_code":exit.code()})
        }
    }
    impl Drop for OwnedHost {
        fn drop(&mut self) {
            if !self.finished {
                if let Ok(client)=fractal_execution::ipc::Client::attach(&self.home,"window") {
                    let _=client.call(CommandEnvelope{protocol:PROTOCOL,kind:"command".into(),request_id:new_id("history-failure-cleanup"),op:"host.shutdown".into(),target:Value::Null,payload:Value::Null,expected_seq:None,expected_epoch:Some(client.host_epoch)},Duration::from_secs(3));
                }
                let deadline=Instant::now()+Duration::from_secs(5);
                while self.child.try_wait().ok().flatten().is_none() && Instant::now()<deadline {std::thread::sleep(Duration::from_millis(20));}
                if self.child.try_wait().ok().flatten().is_none() {let _=self.child.kill();let _=self.child.wait();}
            }
        }
    }
    let mut first=OwnedHost::start(&host,&home,&root,&peer,&audit,"initial-host");
    let client=first.client();
    let initial_exit=first.shutdown(&client); drop(client); drop(first);
    // No active authority writer exists here. Exactly one validated offline
    // save replaces 130 fsync-per-session public fixture setup operations.
    let mut durable:AppState=serde_json::from_slice(&std::fs::read(fractal_execution::store::state_path(&home)).unwrap()).unwrap();
    assert!(durable.clean_shutdown);
    durable.projects.clear(); durable.unbound_sessions.clear();
    let count=fractal_execution::presentation::PAGE_HEADER_LIMIT+2;
    for index in 0..count {
        let mut session=fractal_execution::Session::new("codex",&format!("Owned history {index}"));
        session.draft=format!("catalogue draft {index}"); session.draft_revision=1;
        durable.unbound_sessions.push(session);
    }
    let anchor=durable.unbound_sessions[0].id.clone();
    let target=durable.unbound_sessions[count-1].id.clone();
    durable.unbound_sessions[0].draft="anchor draft preserved".into();
    durable.unbound_sessions[0].messages=vec![ChatMessage::new("assistant","QA","ANCHOR-ONLY-BODY")];
    let unit="Юникод🙂 \"\\\n";
    let body=format!("TOOL-START\n{}\nTOOL-MIDDLE\n{}\nTOOL-END",unit.repeat(85_000),unit.repeat(85_000));
    assert!(body.len()>2_000_000);
    let last=durable.unbound_sessions.last_mut().unwrap();
    // Unbound snapshot headers have a16KiB cap. A valid longer draft makes
    // this target itself absent, rather than relying on preceding budget use
    // (the projector may skip a large row and still admit a later small one).
    let initial_target_draft="target draft preserved ".repeat(1024);
    last.draft=initial_target_draft.clone();
    last.messages=vec![ChatMessage::new("user","QA","TARGET-BEFORE"),ChatMessage::new("tool","owned synthetic fixture",&body),ChatMessage::new("assistant","QA","TARGET-AFTER")];
    durable.active_project=None;durable.active_session=Some(anchor.clone());
    durable.presentation.open_sessions=vec![anchor.clone()];durable.presentation.selected_session=Some(anchor.clone());durable.presentation.selected_project=None;
    durable.index_revision+=1;durable.presentation.revision+=1;
    fractal_execution::store::save(&home,&durable).expect("owned offline state passes production validity checks");
    std::fs::write(root.join("expected-tool.utf8"),&body).unwrap();
    let mut running=OwnedHost::start(&host,&home,&root,&peer,&audit,"history-host");
    let client=running.client();let epoch=client.host_epoch;
    let initial=client.snapshot().unwrap().snapshot.unwrap();
    assert!(initial.history_truncated && initial.state.session(&target).is_none(),"target genuinely outside initial bounded snapshot");
    assert!(epoch>initial_exit["epoch"].as_u64().unwrap());
    Headless::install();
    let adapter=SOFTWARE_WINDOW.with(|slot|slot.borrow().as_ref().unwrap().clone());
    adapter.set_size(slint::PhysicalSize::new(900,1000));
    let ui=AppWindow::new().unwrap();ui.set_motion(false);ui.set_live(true);ui.set_event_demo(false);
    let mut bridge=Ui::from_snapshot(home.clone(),Viewer::start(fractal_execution::ipc::Client::attach(&home,"window").unwrap()).unwrap(),initial,None);
    bridge.read_history=true;
    let state=Rc::new(RefCell::new(bridge));bind_callbacks(&ui,state.clone());state.borrow_mut().sync(&ui);ui.show().unwrap();
    let deadline=Instant::now()+Duration::from_secs(90);
    let settle=|phase:&str,predicate:&dyn Fn()->bool| {
        loop {{let mut st=state.borrow_mut();st.poll_host();st.sync(&ui);}
            slint::platform::update_timers_and_animations();
            assert_eq!(state.borrow().snapshot.host_epoch,epoch,"same actual host epoch throughout AppWindow path");
            if predicate(){break;}
            assert!(Instant::now()<deadline,"finite wholecase deadline {phase}: {}",ui.get_status());
            std::thread::sleep(Duration::from_millis(2));}
    };
    settle("first actual index page",&||state.borrow().desk.session_catalogue_loaded());
    assert_eq!(state.borrow().desk.sessions.len(),128);
    assert!(!ui.get_navigation_entries().iter().any(|row|row.id.as_str()==target));
    ui.invoke_catalogue_more();
    settle("public journal continuation discovers omitted target",&||ui.get_navigation_entries().iter().any(|row|row.id.as_str()==target));
    assert_eq!(state.borrow().desk.sessions.len(),count);
    ui.invoke_session_picked(target.clone().into());
    settle("target selected and draft inspected",&||ui.get_selected_session().as_str()==target && ui.get_draft().as_str()==initial_target_draft);
    ui.invoke_focus_composer();ui.window().dispatch_event(WindowEvent::KeyPressed{text:" + new edit".into()});
    ui.window().dispatch_event(WindowEvent::KeyReleased{text:" + new edit".into()});
    let target_draft=ui.get_draft().to_string();assert!(target_draft.contains(" + new edit"));
    ui.invoke_reader_open_message("2".into());
    let mut reconstructed=String::new();let mut display_ranges=Vec::new();let mut reader_requests=Vec::<String>::new();
    loop {
        // BodyReader's existing Debug surface exposes its bound ticket for
        // evidence only. No reply is intercepted or replaced by the test.
        let diagnostic=format!("{:?}",state.borrow().body_reader);
        if let Some(ticket)=diagnostic.split("ticket: Some(Ticket { id: ").nth(1) {
            let id:String=serde_json::from_str(ticket.split(',').next().unwrap()).unwrap();
            if !reader_requests.contains(&id){reader_requests.push(id);}
        }
        settle("actual AppWindow history range",&||!state.borrow().body_reader.inflight());
        let chunk=ui.get_reader_body().to_string();assert!(!chunk.is_empty() && chunk.len()<=reader::DISPLAY_BYTES);
        assert_eq!(state.borrow().body_reader.byte_offset(),reconstructed.len());
        assert_eq!(state.borrow().body_reader.session_id(),Some(target.as_str()));
        display_ranges.push(serde_json::json!({"offset":reconstructed.len(),"bytes":chunk.len(),"can_next":ui.get_reader_can_next()}));
        reconstructed.push_str(&chunk);
        assert!(state.borrow().body_reader.storage_bytes()<=reader::WIRE_BYTES+96*1024);
        assert_eq!(ui.get_draft().as_str(),target_draft);
        if !ui.get_reader_can_next(){break;}
        ui.invoke_reader_step(1);
    }
    assert_eq!(reconstructed,body,"every actual displayed UTF-8 byte, including all three markers");
    assert!(reader_requests.len()>1);
    std::fs::write(root.join("appwindow-tool.utf8"),&reconstructed).unwrap();
    ui.invoke_reader_step(2);settle("adjacent actual assistant",&||!state.borrow().body_reader.inflight());
    assert_eq!(ui.get_reader_body().as_str(),"TARGET-AFTER");
    ui.invoke_reader_close();
    // Independent real-IPC receipt transcript supplies exact fragment IDs,
    // hashes and cursor refusals from the same host epoch as the UI path.
    let mut receipts=Vec::new();let mut wire_body=String::new();let mut cursor=Value::Null;let mut first_cursor=None;
    let call=|session:&str,payload:Value|client.call(CommandEnvelope{protocol:PROTOCOL,kind:"command".into(),request_id:new_id("history-proof"),op:fractal_execution::protocol::OP_HISTORY.into(),target:serde_json::json!({"session_id":session}),payload,expected_seq:None,expected_epoch:Some(epoch)},Duration::from_secs(5)).unwrap();
    for _ in 0..64 {
        assert!(Instant::now()<deadline);
        let reply=call(&target,if cursor.is_null(){serde_json::json!({"start_index":1})}else{serde_json::json!({"cursor":cursor})});
        assert_eq!(reply.receipt.outcome,"accepted");
        let page:fractal_execution::presentation::HistoryPage=serde_json::from_value(reply.receipt.result.clone()).unwrap();
        assert_eq!(page.session_id,target);
        for fragment in page.fragments.iter().filter(|fragment|fragment.index==1) {
            assert_eq!(fragment.body_offset,wire_body.len());assert_eq!(fragment.body_total_bytes,body.len());wire_body.push_str(&fragment.body);
        }
        if first_cursor.is_none(){first_cursor=page.next.clone();}
        let mut record=serde_json::to_value(&reply.receipt).unwrap();
        for fragment in record["result"]["fragments"].as_array_mut().unwrap(){fragment.as_object_mut().unwrap().remove("body");}
        receipts.push(record);
        if page.complete{break;}
        cursor=serde_json::to_value(page.next.unwrap()).unwrap();
    }
    assert_eq!(wire_body,body);std::fs::write(root.join("wire-tool.utf8"),&wire_body).unwrap();
    let good=serde_json::to_value(first_cursor.unwrap()).unwrap();
    let mut stale=good.clone();stale["body_sha256"]=serde_json::json!("0".repeat(64));
    let mut wrong_id=good.clone();wrong_id["message_id"]=serde_json::json!("foreign-message");
    let mut bad_boundary=good.clone();bad_boundary["offset"]=serde_json::json!("TOOL-START\n".len()+1);
    for (session,payload,code) in [(&target,serde_json::json!({"cursor":stale}),"stale_cursor"),(&target,serde_json::json!({"cursor":wrong_id}),"stale_cursor"),(&target,serde_json::json!({"cursor":bad_boundary}),"invalid_argument"),(&anchor,serde_json::json!({"cursor":good}),"stale_cursor")] {
        let reply=call(session,payload);assert_eq!(reply.receipt.outcome,"rejected");assert_eq!(reply.receipt.code,code);
        assert_ne!(reply.receipt.result.get("complete"),Some(&Value::Bool(true)));receipts.push(serde_json::to_value(reply.receipt).unwrap());
    }
    ui.invoke_session_picked(anchor.clone().into());settle("anchor selection and draft restored",&||ui.get_selected_session().as_str()==anchor && ui.get_draft().as_str()=="anchor draft preserved");
    ui.invoke_reader_open_message("1".into());settle("other session actual body",&||!state.borrow().body_reader.inflight());
    assert_eq!(ui.get_reader_body().as_str(),"ANCHOR-ONLY-BODY");ui.invoke_reader_close();
    ui.invoke_session_picked(target.clone().into());settle("new target draft survives history and selection",&||ui.get_selected_session().as_str()==target && ui.get_draft().as_str()==target_draft);
    let snapshot=client.snapshot().unwrap().snapshot.unwrap();assert_eq!(snapshot.host_epoch,epoch);
    assert!(snapshot.runtime.values().all(|runtime|!runtime.busy && runtime.attempt_id.is_none()));
    let final_inspect=client.call(CommandEnvelope{protocol:PROTOCOL,kind:"command".into(),request_id:new_id("history-final-inspect"),op:desk::OP_SESSION_INSPECT.into(),target:serde_json::json!({"session_id":target}),payload:Value::Null,expected_seq:None,expected_epoch:Some(epoch)},Duration::from_secs(5)).unwrap();
    assert_eq!(final_inspect.receipt.result["draft"],target_draft);
    ui.hide().unwrap();drop(ui);drop(state);
    let final_exit=running.shutdown(&client);
    let persisted:AppState=serde_json::from_slice(&std::fs::read(fractal_execution::store::state_path(&home)).unwrap()).unwrap();
    assert!(persisted.clean_shutdown);assert_eq!(persisted.session(&target).unwrap().messages[1].body,body);
    assert_eq!(persisted.session(&anchor).unwrap().draft,"anchor draft preserved");assert_eq!(persisted.session(&target).unwrap().draft,target_draft);
    assert!(persisted.iter_sessions().all(|session|session.in_flight.is_none() && session.last_outcome.is_none()),"read/select produced no model attempt");
    std::fs::write(root.join("proof.json"),serde_json::to_vec_pretty(&serde_json::json!({"scope":"real product host IPC/history + actual AppWindow public callbacks; synthetic offline history, no model/tool/memory claim",
        "initial_exit":initial_exit,"final_exit":final_exit,"host_epoch":epoch,"anchor":anchor,"target":target,"session_count":count,"outside_initial_snapshot":true,"journal_pages":2,
        "reader_request_ids":reader_requests,"display_ranges":display_ranges,"actual_host_history_receipts":receipts,"final_inspect":final_inspect.receipt,
        "body_bytes":body.len(),"exact_appwindow_and_wire_utf8_reconstruction":true,"drafts_preserved":true,"no_model_attempts":true})).unwrap()).unwrap();
}

pub(crate) struct Headless {
    window: Rc<slint::platform::software_renderer::MinimalSoftwareWindow>,
    start: std::time::Instant,
}

thread_local! {
    static SOFTWARE_WINDOW: RefCell<Option<Rc<slint::platform::software_renderer::MinimalSoftwareWindow>>> = const { RefCell::new(None) };
}

impl Headless {
    pub(crate) fn install() {
        thread_local! { static INSTALLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
        INSTALLED.with(|installed| {
            if installed.get() { return; }
            let window = slint::platform::software_renderer::MinimalSoftwareWindow::new(Default::default());
            let platform = Headless { window: window.clone(), start: std::time::Instant::now() };
            slint::platform::set_platform(Box::new(platform)).expect("slint platform");
            window.set_size(slint::PhysicalSize::new(900, 740));
            SOFTWARE_WINDOW.with(|slot| *slot.borrow_mut() = Some(window));
            installed.set(true);
        });
    }
}

/// Production AppWindow rendered by Slint's software backend. This test never
/// creates a desktop window or sends OS mouse/keyboard events. All scene data
/// are explicitly synthetic; the separate wire tests exercise the controller.
fn qa_picker_catalogue(ui:&AppWindow) {
    ui.set_available_models(ModelRc::new(VecModel::from(vec![
        ChoiceEntry{id:"qa-balanced".into(),title:"QA balanced".into(),detail:"Synthetic offered model".into()},
        ChoiceEntry{id:"qa-detailed".into(),title:"QA detailed".into(),detail:"Synthetic offered model".into()},
    ])));
    ui.set_available_efforts(ModelRc::new(VecModel::from(vec![
        ChoiceEntry{id:"medium".into(),title:"medium".into(),detail:"Synthetic offered effort".into()},
        ChoiceEntry{id:"high".into(),title:"high".into(),detail:"Synthetic offered effort".into()},
    ])));
    ui.set_selected_model("qa-balanced".into());ui.set_selected_effort("high".into());
    ui.set_model_choice_state("ready".into());ui.set_effort_choice_state("ready".into());
    ui.set_model_choice_reason("".into());ui.set_effort_choice_reason("".into());
}

#[test]
fn r4_projection_and_callbacks_keep_offered_ids_and_navigation() {
    Headless::install();
    let ui = AppWindow::new().unwrap();
    ui.set_has_session(true);
    ui.set_selected_session("owned-session".into());
    qa_picker_catalogue(&ui);
    ui.set_navigation_entries(ModelRc::new(VecModel::from(vec![
        NavigationEntry { id:"".into(), title:"Без проекта".into(), detail:"".into(), kind:"project".into(), depth:0, expanded:true, busy:false, terminal_alive:false, terminal_background:false },
        NavigationEntry { id:"owned-session".into(), title:"Owned".into(), detail:"codex".into(), kind:"session".into(), depth:1, expanded:false, busy:false, terminal_alive:false, terminal_background:false },
    ])));
    r4::bind(&ui);
    r4::project(&ui);
    let cs = ui.global::<ChatState>();
    let shell = ui.global::<Shell>();
    assert_eq!(cs.get_model_id().as_str(), "qa-balanced");
    assert_eq!(cs.get_model_label().as_str(), "QA balanced");
    assert_eq!(cs.get_models().row_count(), 2);
    assert_eq!(cs.get_efforts().row_count(), 2);
    assert!(cs.get_models().iter().all(|row| row.enabled));
    assert!(shell.get_nav().iter().any(|row| row.id == "owned-session" && row.active));

    let events = Rc::new(RefCell::new(Vec::new()));
    let captured = events.clone();
    ui.on_provider_picked(move |id| captured.borrow_mut().push(("provider", id.to_string())));
    let captured = events.clone();
    ui.on_model_picked(move |id| captured.borrow_mut().push(("model", id.to_string())));
    let captured = events.clone();
    ui.on_effort_picked(move |id| captured.borrow_mut().push(("effort", id.to_string())));
    let captured = events.clone();
    ui.on_navigation_picked(move |kind, id| { assert_eq!(kind.as_str(), "session"); captured.borrow_mut().push(("navigation", id.to_string())); });
    cs.invoke_provider_picked("deepseek".into());
    cs.invoke_model_picked(cs.get_models().row_data(1).unwrap().id);
    cs.invoke_effort_picked(cs.get_efforts().row_data(1).unwrap().id);
    shell.invoke_nav_open("owned-session".into());
    assert_eq!(*events.borrow(), vec![("provider", "dsh".into()), ("model", "qa-detailed".into()), ("effort", "high".into()), ("navigation", "owned-session".into())]);

    shell.set_overlay("journal".into());
    shell.invoke_journal_action("owned-session".into(), "open".into());
    assert_eq!(shell.get_overlay().as_str(), "");
    assert_eq!(events.borrow().last().unwrap(), &("navigation", "owned-session".into()));
}

#[test]
fn appwindow_work_panel_reads_public_facts_without_parent_inspect() {
    Headless::install();
    let mut fixture = ViewerFixture::new();
    let recorder = fixture.record_commands();
    let commands = fixture.commands.clone();
    let fixture = Rc::new(RefCell::new(fixture));
    let ui = AppWindow::new().unwrap();
    r4::bind(&ui);
    let session = fixture.borrow().ui.active_id().unwrap();
    {
        let mut fx = fixture.borrow_mut();
        fx.ui.initial_focus_pending = false;
        fx.ui.desk.set_composer(&session, "черновик-основной-не-трогать".to_string());
        let row = fx.ui.state.session_mut(&session).unwrap();
        row.draft = "черновик-основной-не-трогать".into();
        row.messages.push(fractal_execution::model::ChatMessage {
            id: "parent-secret".into(), role: "assistant".into(), author: "parent".into(),
            body: "СЕКРЕТ-РОДИТЕЛЯ".into(), status: "complete".into(), meta: String::new(),
            updated_at: 1, display_mode: String::new(), display_raw: None, origin_id: String::new(),
        });
        let mut work = fractal_execution::model::WorkRecord::default();
        work.work_id = "w-addr".into();
        work.session_id = session.clone();
        work.stage = "assignment_accepted".into();
        work.result_text = "СЕКРЕТ-РЕЗУЛЬТАТ".into();
        work.primary_final_text = "СЕКРЕТ-ЧАТ".into();
        fx.ui.state.works.push(work);
        fx.ui.sync(&ui);
    }
    let fx_open = fixture.clone();
    let weak = ui.as_weak();
    ui.on_activity_picked(move |id| {
        let Some(ui) = weak.upgrade() else { return };
        let mut fx = fx_open.borrow_mut();
        fx.ui.open_activity(id.to_string());
        fx.ui.sync(&ui);
    });
    let fx_close = fixture.clone();
    let weak = ui.as_weak();
    ui.on_activity_close(move || {
        let Some(ui) = weak.upgrade() else { return };
        let mut fx = fx_close.borrow_mut();
        fx.ui.close_activity_view();
        fx.ui.sync(&ui);
    });
    let fx_more = fixture.clone();
    let weak = ui.as_weak();
    ui.on_activity_more(move || {
        let Some(ui) = weak.upgrade() else { return };
        let mut fx = fx_more.borrow_mut();
        fx.ui.continue_activity_page();
        fx.ui.sync(&ui);
    });

    let side = ui.global::<SideState>();
    let listed = side.get_works().iter().find(|row| row.id.as_str() == "work-w-addr").expect("snapshot work id");
    assert_eq!(listed.state.as_str(), "неизвестно");
    assert_eq!(listed.mode.as_str(), "неизвестно");
    assert!(!listed.provider.is_empty());
    side.invoke_open_work(listed.id);
    assert!(side.get_open());
    assert!(!side.get_input_enabled());
    let snapshot_text = side_text(&side);
    assert!(snapshot_text.contains("фаза поручение принято"));
    assert!(snapshot_text.contains("событие неизвестно"));
    assert!(snapshot_text.contains("время неизвестно"));
    assert!(snapshot_text.contains("исход неизвестно"));
    assert!(!snapshot_text.contains("СЕКРЕТ"));
    assert_eq!(ui.get_draft().as_str(), "черновик-основной-не-трогать");
    assert!(!fixture.borrow().ui.initial_focus_pending);

    let page = |kind: &str, at: u64, outcome: &str, complete: bool| serde_json::json!({
        "revision": 5, "complete": complete, "next": if complete { serde_json::Value::Null } else { serde_json::json!("cursor-2") },
        "items": [
            {"id": "actor-parent", "session_id": session, "work_id": "w-addr", "phase": "streaming", "source": "host_observed", "observed_at": 0, "details_available": false},
            {"id": "evt-a", "session_id": session, "work_id": "w-addr", "phase": "assignment_accepted", "source": "control/owner",
             "observed_at": at, "attempt_id": "att-1", "details_available": true, "wait_reason": kind, "outcome": outcome}
        ]
    });
    fixture.borrow_mut().ui.desk.accept_activity_page(&page("attempt.presend", 1_700_000_000_000, "", false), false).unwrap();
    fixture.borrow_mut().ui.sync(&ui);
    assert!(side.get_has_more());
    let after_page = side_text(&side);
    assert!(after_page.contains("событие attempt.presend"));
    assert!(after_page.contains("источник control/owner"));
    assert!(after_page.contains("2023-11-14"));
    assert!(after_page.contains("исход неизвестно"));
    assert!(after_page.contains("работа w-addr"));
    assert!(!after_page.contains("СЕКРЕТ"));
    assert!(side.get_works().iter().any(|row| row.id.as_str() == "actor-parent"));
    assert!(side.get_works().iter().any(|row| row.id.as_str() == "work-w-addr"));
    side.invoke_open_work("actor-parent".into());
    assert!(side.get_title().starts_with("снимок"));
    assert!(!side_text(&side).contains("СЕКРЕТ"));
    side.invoke_open_work("work-w-addr".into());
    let clock = side.get_meta().to_string();
    side.invoke_more();
    wait_for_command_count(&commands, 1);

    fixture.borrow_mut().ui.desk.accept_activity_page(&page("attempt.started", 1_700_000_005_000, "", true), false).unwrap();
    fixture.borrow_mut().ui.sync(&ui);
    let started = side_text(&side);
    assert!(started.contains("событие attempt.started"));
    assert!(started.contains("исход неизвестно"));
    let started_clock = side.get_meta().to_string();
    assert_ne!(started_clock, clock);
    fixture.borrow_mut().ui.desk.accept_activity_page(&page("attempt.started", 1_700_000_005_000, "stopped_before_return", true), false).unwrap();
    fixture.borrow_mut().ui.sync(&ui);
    let finished = side_text(&side);
    assert!(finished.contains("исход stopped_before_return"));
    assert!(!finished.contains("исход неизвестно"));
    assert_eq!(side.get_meta().as_str(), started_clock.as_str(), "a repeated poll must not advance the recorded time");
    assert_eq!(side.get_works().iter().filter(|row| row.id.as_str() == "work-w-addr").count(), 1);
    assert!(!fixture.borrow().ui.initial_focus_pending);

    side.invoke_close();
    assert!(!side.get_open());
    assert_eq!(ui.get_draft().as_str(), "черновик-основной-не-трогать");
    assert_eq!(fixture.borrow().ui.desk.composer(&session), Some("черновик-основной-не-трогать"));
    assert_eq!(fixture.borrow().ui.active_id().as_deref(), Some(session.as_str()));
    side.invoke_open_work("work-w-addr".into());
    assert!(side_text(&side).contains("исход stopped_before_return"));
    assert!(!side.get_input_enabled());

    let sent = commands.lock().unwrap().clone();
    assert!(sent.iter().all(|command| command.op != "session.inspect"), "parent inspect was sent: {sent:?}");
    assert!(sent.iter().all(|command| command.op != OP_CHAT_SEND));
    assert!(sent.iter().any(|command| command.op == "activity.page" && command.payload.get("cursor").and_then(|value| value.as_str()) == Some("cursor-2")));
    drop(fixture);
    drop(recorder);
}

fn side_text(side: &SideState) -> String {
    side.get_msgs().iter().map(|msg| msg.body.to_string()).collect::<Vec<_>>().join("\n")
}

#[test]
fn independent_r4_rails_hide_and_restore_with_public_keyboard_input() {
    use slint::platform::{Key, WindowEvent};
    Headless::install();
    let adapter = SOFTWARE_WINDOW.with(|slot| slot.borrow().as_ref().unwrap().clone());
    adapter.set_size(slint::PhysicalSize::new(900, 1000));
    let ui = AppWindow::new().unwrap();
    r4::bind(&ui);
    ui.show().unwrap();
    let shell = ui.global::<Shell>();
    let key = |key: slint::SharedString, pressed| {
        ui.window().dispatch_event(if pressed { WindowEvent::KeyPressed { text:key } } else { WindowEvent::KeyReleased { text:key } });
    };
    let toggle = |right| {
        key(Key::Control.into(), true);
        if right { key(Key::Shift.into(), true); }
        key("b".into(), true); key("b".into(), false);
        if right { key(Key::Shift.into(), false); }
        key(Key::Control.into(), false);
    };
    shell.set_left_mode("compact".into());
    shell.set_right_mode("expanded".into());
    toggle(false);
    assert_eq!(shell.get_left_mode().as_str(), "hidden");
    assert_eq!(shell.get_right_mode().as_str(), "expanded");
    toggle(false);
    assert_eq!(shell.get_left_mode().as_str(), "expanded");
    toggle(true);
    assert_eq!(shell.get_right_mode().as_str(), "hidden");
    assert_eq!(shell.get_left_mode().as_str(), "expanded");
    toggle(true);
    assert_eq!(shell.get_right_mode().as_str(), "expanded");
    adapter.set_size(slint::PhysicalSize::new(1440, 900));
    assert_eq!(shell.get_left_mode().as_str(), "expanded");
    assert_eq!(shell.get_right_mode().as_str(), "expanded");
    ui.hide().unwrap();
}

#[test]
fn dark_composer_enter_submits_the_real_draft() {
    use slint::platform::{Key, WindowEvent};
    Headless::install();
    let adapter = SOFTWARE_WINDOW.with(|slot| slot.borrow().as_ref().unwrap().clone());
    adapter.set_size(slint::PhysicalSize::new(900, 1000));
    let ui = AppWindow::new().unwrap();
    ui.set_has_session(true);
    ui.set_draft("normal synthetic task".into());
    r4::bind(&ui);
    r4::project(&ui);
    ui.show().unwrap();
    let sent = Rc::new(RefCell::new(String::new()));
    let captured = sent.clone();
    ui.on_submit(move |text| *captured.borrow_mut() = text.to_string());
    ui.invoke_focus_composer();
    ui.window().dispatch_event(WindowEvent::KeyPressed { text: Key::Return.into() });
    ui.window().dispatch_event(WindowEvent::KeyReleased { text: Key::Return.into() });
    assert_eq!(sent.borrow().as_str(), "normal synthetic task");
    ui.hide().unwrap();
}

#[test]
fn picker_projection_keeps_unknown_and_known_empty_catalogues_explicit_without_ids() {
    Headless::install();
    let ui=AppWindow::new().unwrap();let mut fixture=ViewerFixture::new();
    let session=fixture.ui.active_id().unwrap();
    fixture.ui.sync(&ui);
    assert_eq!(ui.get_model_choice_state().as_str(),"loading");
    assert_eq!(ui.get_effort_choice_state().as_str(),"loading");
    assert!(!ui.get_model_choice_reason().is_empty() && !ui.get_effort_choice_reason().is_empty());
    assert_eq!(ui.global::<ChatState>().get_models().row_count(), 0);
    assert_eq!(ui.global::<ChatState>().get_efforts().row_count(), 0);
    let mut unsupported=inspect_value(&session,None)["runtime"].clone();
    unsupported["cause"]=serde_json::json!({"code":"unsupported","message":"CLI reports that model selection is unsupported","next_action":null});
    fixture.ui.desk.observe_runtime(&session,serde_json::from_value(unsupported).unwrap());fixture.ui.sync(&ui);
    assert_eq!(ui.get_model_choice_state().as_str(),"unavailable");
    assert_eq!(ui.get_model_choice_reason().as_str(),"CLI reports that model selection is unsupported");
    fixture.ui.snapshot.catalogs.insert(session,serde_json::from_value(serde_json::json!({"models":[],"efforts":[]})).unwrap());
    fixture.ui.sync(&ui);
    assert_eq!(ui.get_model_choice_state().as_str(),"unavailable");
    assert_eq!(ui.get_effort_choice_state().as_str(),"unavailable");
    assert!(ui.get_model_choice_reason().contains("не предложил") && ui.get_effort_choice_reason().contains("не предложил"));
    assert_eq!(ui.get_available_models().row_count(),0);assert_eq!(ui.get_available_efforts().row_count(),0);
    assert_eq!(ui.global::<ChatState>().get_models().row_count(), 0);
    assert_eq!(ui.global::<ChatState>().get_efforts().row_count(), 0);
}

#[test]
fn terminal_runtime_rejects_late_inspect_before_the_session_header_consumer() {
    Headless::install();let ui=AppWindow::new().unwrap();let mut fixture=ViewerFixture::new();
    let id=fixture.ui.active_id().unwrap();let running=inspect_value(&id,Some("attempt-A"));
    fixture.ui.desk.inspect_intent(&id);fixture.ui.desk.note_inspect("early".into(),&id,false);
    let (early,reply)=inspect_wire(&id,"early",running.clone());
    fixture.ui.desk.observe_inspect(&id,&contract_reply(&reply)).unwrap();
    fixture.ui.desk.inspect_intent(&id);fixture.ui.desk.note_inspect("late".into(),&id,false);
    fixture.ui.inspect_inflight.insert(id.clone(),"late".into());
    let mut terminal=running["runtime"].clone();
    terminal["attempt_id"]=Value::Null;terminal["busy"]=serde_json::json!(false);terminal["phase"]=serde_json::json!("idle");
    terminal["observed_at"]=serde_json::json!(20);
    terminal["outcome"]=serde_json::json!({"attempt_id":"attempt-A","state":"failed","source":"native_terminal",
        "observed_at":20,"connection_epoch":1,"native_session_id":null,"native_turn_id":null,"cause":null});
    fixture.ui.desk.observe_runtime(&id,serde_json::from_value(terminal).unwrap());
    let (command,reply)=inspect_wire(&id,"late",running);
    fixture.ui.route_contract(&command,&reply);
    assert!(!fixture.ui.inspected_sessions.contains_key(&id),"late header cannot recreate the old running attempt");
    assert!(!fixture.ui.inspect_inflight.contains_key(&id),"completed stale read does not prevent a later fresh read");
    fixture.ui.sync(&ui);
    assert!(!ui.get_session_busy());assert!(ui.get_recovery_note().contains("ошибкой"));
    assert!(!ui.get_recovery_note().contains("жив") && !ui.get_recovery_can_continue());
    drop(early);
}

struct HostShutdown(PathBuf);
impl Drop for HostShutdown {
    fn drop(&mut self) {
        let Ok(client) = fractal_execution::ipc::Client::attach(&self.0, "window") else { return; };
        let command = |op: &str, target: Value, payload: Value| CommandEnvelope {
            protocol: PROTOCOL, kind: "command".into(), request_id: new_id("qa-cleanup"), op: op.into(),
            target, payload, expected_seq: None, expected_epoch: Some(client.host_epoch),
        };
        let timeout = Duration::from_secs(3);
        // Stop only exact attempts observed in this test's fresh home.
        if let Some(snapshot) = client.snapshot().ok().and_then(|reply| reply.snapshot) {
            for (session, runtime) in snapshot.runtime {
                if let Some(attempt) = runtime.attempt_id.filter(|_| runtime.busy) {
                    let stop = command(OP_CHAT_STOP, serde_json::json!({"session_id":session}), serde_json::json!({"attempt_id":attempt}));
                    let _ = client.call(stop, timeout);
                }
            }
        }
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if client.snapshot().ok().and_then(|reply| reply.snapshot)
                .is_some_and(|snapshot| snapshot.runtime.values().all(|runtime| !runtime.busy)) { break; }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = client.call(command("host.shutdown", Value::Null, Value::Null), timeout);
    }
}

/// Optional finite end-to-end check against an explicitly supplied compatible
/// production host and owned synthetic native peer. Never uses a user home.
#[test]
#[ignore = "requires owned QA home and explicit host/peer executable paths"]
fn design_connected_host_path() {
    use slint::platform::{Key, WindowEvent};
    let home=PathBuf::from(std::env::var_os("FRACTAL_DESIGN_HOME").expect("owned QA home"));
    let qa_root=PathBuf::from(std::env::var_os("FRACTAL_DESIGN_QA_ROOT").expect("explicit owned QA root"));
    assert_eq!(home.parent().and_then(|path|path.canonicalize().ok()),qa_root.canonicalize().ok());
    assert!(qa_root.is_dir() && !home.exists(),"connected proof requires a fresh direct child of the owned QA root");
    assert!(std::env::var_os("FRACTAL_HOST_EXE").is_some());
    assert!(std::env::var_os("FRACTAL_CODEX_EXE").is_some());
    for key in ["FRACTAL_GROK_EXE","FRACTAL_DSH_CMD"] {
        let omitted=PathBuf::from(std::env::var_os(key).expect("other prepare lanes must use an explicit absent owned path"));
        assert!(omitted.starts_with(&home) && !omitted.is_file(),"this UI proof launches only its owned Codex peer");
    }
    std::fs::create_dir_all(&home).unwrap();
    let _shutdown=HostShutdown(home.clone());
    Headless::install();
    let adapter=SOFTWARE_WINDOW.with(|slot|slot.borrow().as_ref().unwrap().clone());
    adapter.set_size(slint::PhysicalSize::new(900,1000));
    let ui=AppWindow::new().unwrap(); ui.set_motion(false); ui.set_live(true); ui.set_event_demo(false);
    let mut bridge=Ui::attach(home.clone(),None,None).expect("owned production host attaches");
    bridge.read_history=true; // Same production switch as main(), not the thin fixture default.
    let state=Rc::new(RefCell::new(bridge));
    bind_callbacks(&ui,state.clone()); r4::bind(&ui); state.borrow_mut().sync(&ui); ui.show().unwrap();
    let settle=|phase:&str,predicate:&dyn Fn()->bool| {
        eprintln!("QA phase: {phase}");
        let deadline=Instant::now()+Duration::from_secs(15);
        loop {
            {let mut st=state.borrow_mut(); st.poll_host(); st.sync(&ui);}
            slint::platform::update_timers_and_animations();
            if predicate(){break;}
            assert!(Instant::now()<deadline,"owned connected path deadline in {phase}: {}",ui.get_status());
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let save=|name:&str| {
        use std::io::Write;
        ui.window().request_redraw();
        let mut pixels=vec![slint::Rgb8Pixel::default();900*1000];
        adapter.draw_if_needed(|renderer| { renderer.render(&mut pixels,900); });
        let mut file=std::fs::File::create(home.join(format!("{name}.ppm"))).unwrap();
        writeln!(file,"P6\n900 1000\n255").unwrap();
        let bytes:Vec<u8>=pixels.iter().flat_map(|p|[p.r,p.g,p.b]).collect();
        file.write_all(&bytes).unwrap();
    };
    let send=|text:&str| {
        settle("previous source draft clear acknowledged",&||ui.get_draft().is_empty());
        ui.invoke_focus_composer();
        ui.window().dispatch_event(WindowEvent::KeyPressed{text:text.into()});
        ui.window().dispatch_event(WindowEvent::KeyReleased{text:text.into()});
        assert_eq!(ui.get_draft().as_str(),text);
        ui.window().dispatch_event(WindowEvent::KeyPressed{text:Key::Return.into()});
        ui.window().dispatch_event(WindowEvent::KeyReleased{text:Key::Return.into()});
    };
    ui.global::<Shell>().invoke_new_tab("chat".into());
    settle("new no-project conversation",&||ui.get_has_session() && ui.get_available_models().row_count()>0);
    let unbound=ui.get_selected_session().to_string();
    assert!(ui.get_project_path().is_empty());
    assert!(ui.get_navigation_entries().iter().any(|row|row.id.is_empty() && row.title=="Без проекта"));
    let project=home.with_file_name(format!("{}-project",home.file_name().unwrap().to_string_lossy()));
    std::fs::create_dir_all(&project).unwrap(); // Sibling of authority, never an overlap.
    ui.invoke_project_open(project.to_string_lossy().into_owned().into());
    settle("open nongit project",&||std::fs::canonicalize(ui.get_project_path().as_str()).ok()==std::fs::canonicalize(&project).ok() && !ui.get_project_path().is_empty());
    ui.invoke_new_session();
    settle("new project conversation",&||ui.get_selected_session().as_str()!=unbound && ui.get_available_models().row_count()>0);
    let origin=ui.get_selected_session().to_string();
    let model=ui.get_available_models().row_data(0).unwrap().id;
    ui.global::<ChatState>().invoke_model_picked(model.clone());
    settle("public model selection acknowledged",&||ui.get_selected_model()==model
        && state.borrow().desk.config.get(&origin).is_some_and(|face|!face.request_inflight && face.revision.is_some()));
    settle("offered efforts available",&||ui.get_available_efforts().row_count()>0);
    let effort=ui.get_available_efforts().row_data(0).unwrap().id;
    ui.global::<ChatState>().invoke_effort_picked(effort.clone());
    settle("public effort selection acknowledged",&||ui.get_selected_effort()==effort
        && state.borrow().desk.config.get(&origin).is_some_and(|face|!face.request_inflight));
    let attachment=project.join("qa-note.txt");std::fs::write(&attachment,"Owned QA attachment, no adjacent directory access.").unwrap();
    ui.invoke_attach_submit(attachment.to_string_lossy().into_owned().into());
    settle("attachment host reference prepared",&||state.borrow().desk.attachments.get(&origin).is_some_and(|chips|chips.iter().any(|chip|chip.state=="staged" && !chip.id.is_empty())));
    send("QA ordinary answer with an attached file");
    settle("public send and rendered native answer",&||!ui.get_session_busy() && ui.get_live_page1().iter().any(|row|row.kind=="text" && row.body.contains("Синтетический ответ")));
    assert!(!ui.get_status().contains("Ожидаю подтверждение host"),"accepted send is no longer displayed as an unacknowledged host request");
    assert!(ui.get_recovery_note().is_empty(),"actual native completed outcome must not be presented as unknown");
    assert_eq!(ui.get_selected_session().as_str(),origin,"same open AppWindow receives response");
    save("connected-answer");
    send("QA_HOLD");settle("actual held native turn started",&||ui.get_session_busy()
        && ui.get_draft().is_empty()
        && state.borrow().snapshot.runtime.get(&origin).and_then(|runtime|runtime.attempt_id.as_ref()).is_some_and(|attempt|
            state.borrow().snapshot.state.session(&origin).is_some_and(|session|session.messages.iter().any(|message|
                message.id==format!("user-{attempt}") && message.status=="done"))));
    let held_attempt=state.borrow().snapshot.runtime[&origin].attempt_id.clone().unwrap();
    ui.invoke_session_picked(unbound.clone().into());settle("switch away while busy",&||ui.get_selected_session().as_str()==unbound);
    ui.invoke_focus_composer();ui.window().dispatch_event(WindowEvent::KeyPressed{text:"independent draft".into()});
    ui.window().dispatch_event(WindowEvent::KeyReleased{text:"independent draft".into()});
    ui.invoke_session_picked(origin.clone().into());settle("return to busy origin",&||ui.get_selected_session().as_str()==origin && ui.get_session_busy());
    ui.invoke_stop();settle("same attempt observed native stop",&||!ui.get_session_busy()
        && state.borrow().snapshot.runtime.get(&origin).and_then(|runtime|runtime.outcome.as_ref()).is_some_and(|outcome|
            outcome.attempt_id==held_attempt && outcome.source==fractal_execution::model::OutcomeSource::NativeTerminal
            && matches!(outcome.state.as_str(),"cancelled"|"interrupted")));
    send("QA_PERMISSION");settle("observed native permission",&||ui.get_permission_pending());
    assert!(!ui.get_permission_title().is_empty() && !ui.get_permission_body().is_empty(),"decision pane contains the actual native request before its choices");
    save("connected-permission");
    ui.window().dispatch_event(WindowEvent::KeyPressed{text:Key::Escape.into()});
    ui.window().dispatch_event(WindowEvent::KeyReleased{text:Key::Escape.into()});
    let offered=ui.get_permission_options().iter().next().expect("actual native choice").id;
    ui.invoke_permission_option(offered);settle("exact permission reply terminal",&||!ui.get_permission_pending() && !ui.get_session_busy());
    send("QA_ERROR");
    settle("visible native 401 terminal",&||ui.get_process_text().contains("401") && !ui.get_session_busy());
    assert!(!ui.get_session_busy());
    assert!(!ui.get_status().contains("Ожидаю подтверждение host"),"terminal outcome cannot retain an obsolete local waiting notice");
    assert!(ui.get_recovery_note().contains("ошибкой") && !ui.get_recovery_note().contains("жив"),"native failure must defeat the earlier running inspection immediately");
    assert!(!ui.get_recovery_can_continue(),"terminal error alone does not invent a continuation");
    save("connected-error");
    ui.window().dispatch_event(WindowEvent::KeyPressed{text:Key::Escape.into()});
    ui.window().dispatch_event(WindowEvent::KeyReleased{text:Key::Escape.into()});
    ui.invoke_session_picked(unbound.clone().into());settle("independent draft restored",&||ui.get_selected_session().as_str()==unbound);
    assert_eq!(ui.get_draft().as_str(),"independent draft");
    let proof=serde_json::json!({"protocol":PROTOCOL,"host_epoch":state.borrow().snapshot.host_epoch,"own_home":home,"unbound_session":unbound,"project_session":origin,"new_no_project":true,"nongit_project":true,"attachment_observed":true,"public_input_send_and_rendered_answer_same_window":true,"model_effort_r4_callbacks":true,"native_terminal_defeats_stale_recovery":true,"busy_switch_return_stop":true,"stopped_native_attempt":held_attempt,"stop_basis":"same-attempt native_terminal cancelled/interrupted after actual native TurnStarted","native_permission_exact_offered_choice":true,"native_401_remains_visible":true,"independent_draft_preserved":true,"external_provider":"owned synthetic Codex peer; no auth/profile/model"});
    std::fs::write(home.join("connected-proof.json"),serde_json::to_vec_pretty(&proof).unwrap()).unwrap();
    ui.hide().unwrap();
}

impl slint::platform::Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
        Ok(self.window.clone())
    }
    fn duration_since_start(&self) -> std::time::Duration { self.start.elapsed() }
}

#[test]
fn provider_mapping_is_opaque_and_stable() {
    assert_eq!(provider_index("codex"), 0);
    assert_eq!(provider_index("grok"), 1);
    assert_eq!(provider_index("dsh"), 2);
    assert_eq!(provider_index("mlai"), 3);
    assert_eq!(provider_index("unknown"), 0);
}

fn tui_inspect_view(
    id: &str,
    thread: &str,
    endpoint: &str,
    available: bool,
    lease: &str,
    lease_token: &str,
    generation: u64,
    history: bool,
) -> Value {
    let mut view = inspect_value(id, None);
    view["summary"]["message_count"] = serde_json::json!(if history { 2 } else { 0 });
    view["terminal"] = serde_json::json!({
        "endpoint": endpoint,
        "thread_id": thread,
        "cwd": "C:\\synthetic",
        "available": available,
        "lease": lease,
        "input_generation": generation,
        "peer_generation": if generation > 0 { 1 } else { 0 },
        "connection_seq": if generation > 0 { 1 } else { 0 },
        "lease_token": lease_token,
        "peer_connected": generation > 0,
        "managed_terminal_id": "",
        "hosted_alive": false,
        "renderer_available": false,
        "background": false,
        "history": history,
        "reason": if available { "" } else { "host actor is not connected" },
    });
    view
}

fn tui_host_reply(request_id: &str, op: &str, outcome: &str, result: Value) -> desk::HostReply {
    desk::HostReply {
        request_id: request_id.into(), op: op.into(), outcome: outcome.into(),
        code: if outcome == "accepted" { "ok".into() } else { "native_unavailable".into() },
        message: if outcome == "accepted" { String::new() } else { "prepare could not resume this exact thread".into() },
        result,
    }
}

fn tui_command(request_id: &str, op: &str, session: &str) -> CommandEnvelope {
    CommandEnvelope {
        protocol: PROTOCOL, kind: "command".into(), request_id: request_id.into(), op: op.into(),
        target: serde_json::json!({"session_id": session}), payload: serde_json::json!({}),
        expected_seq: None, expected_epoch: Some(1),
    }
}

fn tui_view_draft(view: &mut Value, draft: &str) {
    view["draft"] = serde_json::json!(draft);
    view["draft_revision"] = serde_json::json!(1);
}

/// Route a synthetic host reply through the real `route_contract` dispatch.
/// This exercises the same op/request/step routing as `poll_host` without a
/// live IPC host, including the WaitReady inspect arm that the old code missed.
fn tui_route(
    fixture: &mut ViewerFixture,
    request_id: &str,
    op: &str,
    session: &str,
    outcome: &str,
    result: Value,
) {
    let command = tui_command(request_id, op, session);
    let mut receipt = if outcome == "accepted" {
        fractal_execution::CommandReceipt::accepted(request_id, op, 2, "owned fixture")
    } else {
        fractal_execution::CommandReceipt::rejected(
            request_id, op, 2, "native_unavailable",
            "prepare could not resume this exact thread",
        )
    };
    receipt.result = result;
    let reply = fractal_execution::protocol::WireReply {
        protocol: PROTOCOL, kind: "reply".into(), receipt, snapshot_seq: 2, snapshot: None,
    };
    fixture.ui.route_contract(&command, &reply);
}

/// Regression for the actual product failure: a deliberate TUI open on a
/// detached saved logical session used to stop at `Native TUI недоступен`
/// because the ordinary inspect is read-only and the idle actor was released.
/// The corrected path uses the existing `session.prepare`/ensure_backend and
/// waits for a fresh inspect, then leases exactly the old native thread.
#[test]
#[ignore = "owned IPC listener is denied under worker sandbox; Root normal build runs this synthetic TUI-open sequence"]
fn explicit_tui_open_prepares_detached_saved_thread_and_opens_exact_binding() {
    let mut fixture = ViewerFixture::new();
    let session = fixture.ui.active_id().unwrap();
    {
        let row = fixture.ui.state.session_mut(&session).unwrap();
        row.native_session_id = Some("thread-saved".into());
        row.native_binding_provisional = false;
    }
    fixture.ui.draft_changed("draft before open".into());
    let recorder = fixture.record_commands();
    let commands = fixture.commands.clone();

    fixture.ui.open_terminal_with_input(Some("/".into()));
    wait_for_command_count(&commands, 1);
    let inspect = fixture.ui.pending_terminal_open.as_ref().expect("explicit open").request_id.clone();
    assert_eq!(fixture.ui.pending_terminal_open.as_ref().unwrap().initial_input.as_deref(), Some("/"));
    fixture.ui.open_terminal_with_input(Some("/".into()));
    std::thread::sleep(Duration::from_millis(30));
    assert_eq!(commands.lock().unwrap().len(), 1, "a duplicate open gesture sends no second inspect");
    assert_eq!(fixture.ui.pending_terminal_open.as_ref().unwrap().request_id, inspect);

    let mut detached = tui_inspect_view(&session, "thread-saved", "", false, "", "", 0, true);
    tui_view_draft(&mut detached, "draft before open");
    tui_route(&mut fixture, &inspect, OP_SESSION_INSPECT, &session, "accepted", detached);
    assert_eq!(fixture.ui.pending_terminal_open.as_ref().unwrap().step, TerminalStep::Prepare);
    assert_eq!(fixture.ui.pending_terminal_open.as_ref().unwrap().expected_thread, "thread-saved");
    let prepare = fixture.ui.pending_terminal_open.as_ref().unwrap().request_id.clone();
    wait_for_command_count(&commands, 2);
    assert_eq!(commands.lock().unwrap()[1].op, desk::OP_SESSION_PREPARE);

    // A reply for a superseded prepare request must be ignored.
    tui_route(&mut fixture, "stale-prepare", desk::OP_SESSION_PREPARE, &session, "rejected", serde_json::json!({}));
    assert_eq!(fixture.ui.pending_terminal_open.as_ref().unwrap().step, TerminalStep::Prepare);
    assert_eq!(fixture.ui.pending_terminal_open.as_ref().unwrap().request_id, prepare);

    tui_route(&mut fixture, &prepare, desk::OP_SESSION_PREPARE, &session, "accepted",
        serde_json::json!({"prepared":[session]}));
    assert_eq!(fixture.ui.pending_terminal_open.as_ref().unwrap().step, TerminalStep::WaitReady);

    fixture.ui.pump_terminal_open();
    wait_for_command_count(&commands, 3);
    let fresh = fixture.ui.pending_terminal_open.as_ref().unwrap().request_id.clone();
    assert_eq!(commands.lock().unwrap()[2].op, OP_SESSION_INSPECT);
    let mut ready = tui_inspect_view(&session, "thread-saved", "endpoint-saved", true, "gui", "token-0", 1, true);
    tui_view_draft(&mut ready, "draft before open");
    tui_route(&mut fixture, &fresh, OP_SESSION_INSPECT, &session, "accepted", ready);
    assert_eq!(fixture.ui.pending_terminal_open.as_ref().unwrap().step, TerminalStep::Lease);
    wait_for_command_count(&commands, 4);
    let lease = commands.lock().unwrap()[3].clone();
    assert_eq!(lease.op, OP_TERMINAL_LEASE);
    assert_eq!(lease.payload["owner"], "terminal");
    assert_eq!(lease.payload["thread_id"], "thread-saved");
    let lease_id = fixture.ui.pending_terminal_open.as_ref().unwrap().request_id.clone();

    let lease_token = format!("{session}:1:2");
    tui_route(&mut fixture, &lease_id, OP_TERMINAL_LEASE, &session, "accepted", serde_json::json!({
        "owner":"terminal","endpoint":"endpoint-saved","thread_id":"thread-saved",
        "input_generation":2,"peer_generation":1,"connection_seq":1,
        "lease_token":lease_token,
    }));
    assert_eq!(fixture.ui.pending_terminal_open.as_ref().unwrap().step, TerminalStep::Confirm);
    wait_for_command_count(&commands, 5);
    let confirm = fixture.ui.pending_terminal_open.as_ref().unwrap().request_id.clone();
    let mut confirmed = tui_inspect_view(&session, "thread-saved", "endpoint-saved", true, "terminal", &lease_token, 2, true);
    tui_view_draft(&mut confirmed, "draft before open");
    tui_route(&mut fixture, &confirm, OP_SESSION_INSPECT, &session, "accepted", confirmed);
    wait_for_command_count(&commands, 6);
    let open = commands.lock().unwrap()[5].clone();
    assert_eq!(open.op, OP_TERMINAL_OPEN);
    assert_eq!(open.payload["initial_input"], "/", "the initial slash is delivered once by terminal.open");
    let open_id = fixture.ui.pending_terminal_remote.as_ref().expect("terminal.open pending").request_id.clone();
    assert_eq!(fixture.ui.pending_terminal_remote.as_ref().unwrap().kind, RemoteKind::Open);

    tui_route(&mut fixture, &open_id, OP_TERMINAL_OPEN, &session, "accepted", serde_json::json!({
        "terminal_id":"T-saved","renderer_token":"renderer-saved","hosted_alive":true,
        "snapshot":{"terminal_id":"T-saved","text":"native tui",
            "cursor_visible":true,"finished":false,"revision":1}
    }));
    let terminal = fixture.ui.terminal().expect("exact hosted terminal");
    assert_eq!(terminal.session_id, session);
    assert_eq!(terminal.binding.endpoint, "endpoint-saved");
    assert_eq!(terminal.binding.thread_id, "thread-saved", "the saved native thread is preserved");
    assert_eq!(terminal.terminal_id, "T-saved");
    assert_eq!(fixture.ui.desk.composer(&session), Some("draft before open"));
    assert_eq!(fixture.ui.state.session(&session).unwrap().draft, "draft before open");
    let ops: Vec<_> = commands.lock().unwrap().iter().map(|command| command.op.clone()).collect();
    assert_eq!(ops, vec![
        OP_SESSION_INSPECT.to_string(), desk::OP_SESSION_PREPARE.to_string(),
        OP_SESSION_INSPECT.to_string(), OP_TERMINAL_LEASE.to_string(),
        OP_SESSION_INSPECT.to_string(), OP_TERMINAL_OPEN.to_string(),
    ], "exactly inspect -> prepare -> fresh inspect -> lease -> confirm -> open; no Send/generation");
    drop(recorder);
}

#[test]
#[ignore = "owned IPC listener is denied under worker sandbox; Root normal build runs this synthetic TUI-open sequence"]
fn explicit_tui_prepare_rejection_keeps_draft_and_creates_no_replacement_pty() {
    let mut fixture = ViewerFixture::new();
    let session = fixture.ui.active_id().unwrap();
    fixture.ui.draft_changed("unsent draft".into());
    let recorder = fixture.record_commands();
    let commands = fixture.commands.clone();

    fixture.ui.open_terminal_with_input(None);
    wait_for_command_count(&commands, 1);
    let inspect = fixture.ui.pending_terminal_open.as_ref().unwrap().request_id.clone();
    let mut detached = tui_inspect_view(&session, "thread-saved", "", false, "", "", 0, true);
    tui_view_draft(&mut detached, "unsent draft");
    tui_route(&mut fixture, &inspect, OP_SESSION_INSPECT, &session, "accepted", detached);
    let prepare = fixture.ui.pending_terminal_open.as_ref().unwrap().request_id.clone();
    wait_for_command_count(&commands, 2);

    tui_route(&mut fixture, &prepare, desk::OP_SESSION_PREPARE, &session, "rejected", serde_json::json!({}));
    assert!(fixture.ui.pending_terminal_open.is_none());
    assert!(!fixture.ui.terminal_open);
    assert!(fixture.ui.terminal().is_none(), "a failed resume never creates a local replacement PTY");
    assert_eq!(fixture.ui.desk.composer(&session), Some("unsent draft"));
    assert_eq!(fixture.ui.state.session(&session).unwrap().draft, "unsent draft");
    assert!(fixture.ui.status.contains("session.prepare отклонён"));
    assert!(fixture.ui.status.contains("prepare could not resume this exact thread"));
    assert_eq!(commands.lock().unwrap().len(), 2, "rejection sends no lease/open and performs no retry");
    drop(recorder);
}

#[test]
#[ignore = "owned IPC listener is denied under worker sandbox; Root normal build runs this synthetic TUI-open sequence"]
fn explicit_tui_prepare_wait_is_bounded_and_keeps_the_original_history() {
    let mut fixture = ViewerFixture::new();
    let session = fixture.ui.active_id().unwrap();
    fixture.ui.draft_changed("bounded draft".into());
    let recorder = fixture.record_commands();
    let commands = fixture.commands.clone();

    fixture.ui.open_terminal_with_input(None);
    wait_for_command_count(&commands, 1);
    let inspect = fixture.ui.pending_terminal_open.as_ref().unwrap().request_id.clone();
    let mut detached = tui_inspect_view(&session, "thread-saved", "", false, "", "", 0, true);
    tui_view_draft(&mut detached, "bounded draft");
    tui_route(&mut fixture, &inspect, OP_SESSION_INSPECT, &session, "accepted", detached);
    let prepare = fixture.ui.pending_terminal_open.as_ref().unwrap().request_id.clone();
    wait_for_command_count(&commands, 2);
    tui_route(&mut fixture, &prepare, desk::OP_SESSION_PREPARE, &session, "accepted",
        serde_json::json!({"prepared":[session]}));
    assert_eq!(fixture.ui.pending_terminal_open.as_ref().unwrap().step, TerminalStep::WaitReady);
    if let Some(pending) = fixture.ui.pending_terminal_open.as_mut() {
        pending.ready_deadline = Instant::now().checked_sub(Duration::from_secs(1));
        pending.ready_inspect_inflight = true;
    }
    fixture.ui.pump_terminal_open();
    assert!(fixture.ui.pending_terminal_open.is_none());
    assert!(!fixture.ui.terminal_open);
    assert!(fixture.ui.status.contains("не стал доступен за 30"));
    assert_eq!(fixture.ui.desk.composer(&session), Some("bounded draft"));
    assert_eq!(fixture.ui.state.session(&session).unwrap().draft, "bounded draft");
    assert_eq!(commands.lock().unwrap().len(), 2, "timeout sends no lease/open and does not retry prepare");
    drop(recorder);
}

#[test]
#[ignore = "owned IPC listener is denied under worker sandbox; Root normal build runs this synthetic TUI-open sequence"]
fn explicit_tui_open_switching_tab_cancels_prepare_without_writing_to_another_session() {
    let mut fixture = ViewerFixture::new();
    let session = fixture.ui.active_id().unwrap();
    let other = fixture.ui.state.new_session("grok").unwrap();
    fixture.ui.state.active_session = Some(session.clone());
    let recorder = fixture.record_commands();
    let commands = fixture.commands.clone();

    fixture.ui.open_terminal_with_input(Some("/".into()));
    wait_for_command_count(&commands, 1);
    let inspect = fixture.ui.pending_terminal_open.as_ref().unwrap().request_id.clone();
    let detached = tui_inspect_view(&session, "thread-saved", "", false, "", "", 0, true);
    tui_route(&mut fixture, &inspect, OP_SESSION_INSPECT, &session, "accepted", detached);
    assert_eq!(fixture.ui.pending_terminal_open.as_ref().unwrap().step, TerminalStep::Prepare);
    let prepare = fixture.ui.pending_terminal_open.as_ref().unwrap().request_id.clone();
    wait_for_command_count(&commands, 2);
    assert_eq!(commands.lock().unwrap()[1].request_id, prepare);
    let before_switch = commands.lock().unwrap().len();
    fixture.ui.select_session(&other);
    tui_route(&mut fixture, &prepare, desk::OP_SESSION_PREPARE, &session, "accepted",
        serde_json::json!({"session_id": session}));
    fixture.ui.pump_terminal_open();
    // Command submission is asynchronous. Once this read has reached the listener,
    // the recorded sequence also contains commands queued by the late reply.
    let barrier = fixture.ui.command(OP_SESSION_INSPECT, serde_json::json!({"session_id":other}), Value::Null).unwrap();
    wait_for_recorded_command(&commands, &barrier);
    assert!(fixture.ui.pending_terminal_open.is_none());
    assert!(!fixture.ui.terminal_open);
    let later: Vec<_> = commands.lock().unwrap().iter().skip(before_switch).cloned().collect();
    assert!(later.iter().all(|command|
        command.target.get("session_id").and_then(Value::as_str) != Some(session.as_str())),
        "the abandoned open must not write to the old session after a tab switch");
    assert!(!later.iter().any(|command| command.op == OP_TERMINAL_LEASE || command.op == OP_TERMINAL_OPEN));
    drop(recorder);
}

#[test]
#[ignore = "owned IPC listener is denied under worker sandbox; Root normal build runs this synthetic TUI-open sequence"]
fn explicit_tui_open_attaches_an_existing_hosted_pty_without_prepare() {
    let mut fixture = ViewerFixture::new();
    let session = fixture.ui.active_id().unwrap();
    let recorder = fixture.record_commands();
    let commands = fixture.commands.clone();

    fixture.ui.open_terminal_with_input(Some("/".into()));
    wait_for_command_count(&commands, 1);
    let inspect = fixture.ui.pending_terminal_open.as_ref().unwrap().request_id.clone();
    let mut hosted = tui_inspect_view(&session, "thread-hosted", "endpoint-hosted", true, "terminal", "token-hosted", 3, true);
    hosted["terminal"]["managed_terminal_id"] = serde_json::json!("T-hosted");
    hosted["terminal"]["hosted_alive"] = serde_json::json!(true);
    tui_route(&mut fixture, &inspect, OP_SESSION_INSPECT, &session, "accepted", hosted);
    wait_for_command_count(&commands, 2);
    let seen = commands.lock().unwrap();
    assert_eq!(seen[1].op, OP_TERMINAL_ATTACH, "an already-hosted exact PTY is attached, not replaced");
    assert!(!seen.iter().any(|command| command.op == desk::OP_SESSION_PREPARE));
    assert_eq!(fixture.ui.pending_terminal_remote.as_ref().unwrap().kind, RemoteKind::Attach);
    drop(seen);
    drop(recorder);
}

#[test]
#[ignore = "owned IPC listener is denied under worker sandbox; Root normal build runs this synthetic TUI-open sequence"]
fn explicit_tui_prepare_allows_a_new_thread_only_without_a_saved_thread() {
    let mut fixture = ViewerFixture::new();
    let session = fixture.ui.active_id().unwrap();
    {
        let row = fixture.ui.state.session_mut(&session).unwrap();
        row.native_session_id = Some("thread-provisional".into());
        row.native_binding_provisional = true;
    }
    let recorder = fixture.record_commands();
    let commands = fixture.commands.clone();

    fixture.ui.open_terminal_with_input(None);
    wait_for_command_count(&commands, 1);
    let inspect = fixture.ui.pending_terminal_open.as_ref().unwrap().request_id.clone();
    let detached = tui_inspect_view(&session, "thread-provisional", "", false, "", "", 0, true);
    tui_route(&mut fixture, &inspect, OP_SESSION_INSPECT, &session, "accepted", detached);
    let prepare = fixture.ui.pending_terminal_open.as_ref().unwrap().request_id.clone();
    wait_for_command_count(&commands, 2);
    tui_route(&mut fixture, &prepare, desk::OP_SESSION_PREPARE, &session, "accepted",
        serde_json::json!({"prepared":[session]}));
    fixture.ui.pump_terminal_open();
    wait_for_command_count(&commands, 3);
    let fresh = fixture.ui.pending_terminal_open.as_ref().unwrap().request_id.clone();
    let ready = tui_inspect_view(&session, "thread-new", "endpoint-new", true, "gui", "token-new", 1, false);
    tui_route(&mut fixture, &fresh, OP_SESSION_INSPECT, &session, "accepted", ready);
    assert_eq!(fixture.ui.pending_terminal_open.as_ref().unwrap().step, TerminalStep::Lease);
    assert_eq!(fixture.ui.pending_terminal_open.as_ref().unwrap().launch.as_ref().unwrap().thread_id, "thread-new");
    wait_for_command_count(&commands, 4);
    assert_eq!(commands.lock().unwrap()[3].payload["thread_id"], "thread-new");
    drop(recorder);
}

#[test]
fn tui_open_readiness_prepares_only_the_explicit_detached_case() {
    let detached = tui_inspect_view("A", "thread-saved", "", false, "", "", 0, true);
    let detached: fractal_execution::presentation::SessionView = serde_json::from_value(detached).unwrap();
    let no_host = HostedView::default();
    assert_eq!(
        terminal_open_readiness(TerminalStep::Inspect, &detached, &no_host, false, false),
        TerminalOpenReadiness::Prepare,
        "only a deliberate detached open may start the existing prepare path",
    );
    assert_eq!(
        terminal_open_readiness(TerminalStep::WaitReady, &detached, &no_host, false, false),
        TerminalOpenReadiness::Waiting,
        "after prepare ACK the same unready view is a bounded wait, not a second prepare",
    );
    assert!(matches!(
        terminal_open_readiness(TerminalStep::Inspect, &detached, &no_host, false, true),
        TerminalOpenReadiness::Fail(reason) if reason.contains("ждёт завершения"),
    ), "a busy turn is not resumed behind its back");
    assert!(matches!(
        terminal_open_readiness(TerminalStep::Inspect, &detached, &no_host, true, false),
        TerminalOpenReadiness::Fail(reason) if reason.contains("из журнала"),
    ), "journal return never creates a fresh PTY");

    let ready = tui_inspect_view("A", "thread-saved", "endpoint-saved", true, "gui", "token-0", 1, true);
    let ready: fractal_execution::presentation::SessionView = serde_json::from_value(ready).unwrap();
    assert_eq!(
        terminal_open_readiness(TerminalStep::Inspect, &ready, &no_host, false, false),
        TerminalOpenReadiness::Ready,
    );

    let empty_endpoint = tui_inspect_view("A", "thread-saved", "", true, "gui", "", 0, true);
    let empty_endpoint: fractal_execution::presentation::SessionView = serde_json::from_value(empty_endpoint).unwrap();
    assert!(matches!(
        terminal_open_readiness(TerminalStep::Inspect, &empty_endpoint, &no_host, false, false),
        TerminalOpenReadiness::Fail(reason) if reason.contains("пустой endpoint"),
    ), "a live actor without an endpoint is reported, not repeatedly prepared");

    let mut hosted = tui_inspect_view("A", "thread-saved", "endpoint-saved", true, "terminal", "token-0", 1, true);
    hosted["terminal"]["managed_terminal_id"] = serde_json::json!("T-hosted");
    hosted["terminal"]["hosted_alive"] = serde_json::json!(true);
    let hosted_view = HostedView::from_value(&hosted);
    let hosted: fractal_execution::presentation::SessionView = serde_json::from_value(hosted).unwrap();
    assert_eq!(
        terminal_open_readiness(TerminalStep::Inspect, &hosted, &hosted_view, false, true),
        TerminalOpenReadiness::Attach,
        "the already-hosted exact PTY is attached even if an old busy flag is visible",
    );
}

#[test]
fn tui_saved_thread_fence_preserves_materialized_thread_but_allows_new_session() {
    assert_eq!(terminal_saved_thread(Some("thread-saved"), false), "thread-saved");
    assert!(terminal_thread_fence_allows("thread-saved", "thread-saved"));
    assert!(!terminal_thread_fence_allows("thread-saved", "thread-replacement"),
        "a materialized saved thread cannot be replaced by a newly generated one");

    assert_eq!(terminal_saved_thread(Some("thread-provisional"), true), "", "the owner marks this thread provisional");
    assert_eq!(terminal_saved_thread(None, false), "");
    assert_eq!(terminal_saved_thread(Some(""), false), "");
    assert!(terminal_thread_fence_allows("", "thread-new"));
}

#[test]
fn tui_prepare_reply_accepts_only_the_actor_of_this_logical_session() {
    let accepted = tui_host_reply("prepare", desk::OP_SESSION_PREPARE, "accepted",
        serde_json::json!({"prepared":["A"]}));
    assert!(terminal_prepare_result("A", &accepted).is_ok());

    let coordinated = tui_host_reply("prepare", desk::OP_SESSION_PREPARE, "accepted",
        serde_json::json!({"prepared":["provider:codex"]}));
    let error = terminal_prepare_result("A", &coordinated).unwrap_err();
    assert!(error.contains("не запустил actor"), "{error}");

    let rejected = desk::HostReply {
        request_id: "prepare".into(), op: desk::OP_SESSION_PREPARE.into(), outcome: "rejected".into(),
        code: "native_unavailable".into(), message: "resume failed".into(), result: serde_json::json!({}),
    };
    let error = terminal_prepare_result("A", &rejected).unwrap_err();
    assert!(error.contains("session.prepare отклонён") && error.contains("resume failed"), "{error}");
}

#[test]
#[ignore = "finite owned IPC fixture; technical lead runs outside worker sandbox"]
fn explicit_tui_empty_history_still_fences_nonprovisional_saved_thread() {
    let mut fixture = ViewerFixture::new();
    let session = fixture.ui.active_id().unwrap();
    {
        let row = fixture.ui.state.session_mut(&session).unwrap();
        row.native_session_id = Some("thread-saved".into());
        row.native_binding_provisional = false;
        row.messages.clear();
    }
    let recorder = fixture.record_commands();
    let commands = fixture.commands.clone();
    fixture.ui.open_terminal_with_input(None);
    wait_for_command_count(&commands, 1);
    let inspect = fixture.ui.pending_terminal_open.as_ref().unwrap().request_id.clone();
    assert_eq!(fixture.ui.pending_terminal_open.as_ref().unwrap().expected_thread, "thread-saved");
    let detached = tui_inspect_view(&session, "thread-saved", "", false, "", "", 0, false);
    fixture.ui.on_terminal_inspect(&session, &inspect,
        &tui_host_reply(&inspect, OP_SESSION_INSPECT, "accepted", detached));
    let prepare = fixture.ui.pending_terminal_open.as_ref().unwrap().request_id.clone();
    wait_for_command_count(&commands, 2);
    fixture.ui.on_terminal_prepare(&tui_command(&prepare, desk::OP_SESSION_PREPARE, &session),
        &tui_host_reply(&prepare, desk::OP_SESSION_PREPARE, "accepted", serde_json::json!({"prepared":[session]})));
    fixture.ui.pump_terminal_open();
    wait_for_command_count(&commands, 3);
    let fresh = fixture.ui.pending_terminal_open.as_ref().unwrap().request_id.clone();
    let replacement = tui_inspect_view(&session, "thread-replacement", "endpoint-new", true, "gui", "token", 1, false);
    fixture.ui.on_terminal_inspect(&session, &fresh,
        &tui_host_reply(&fresh, OP_SESSION_INSPECT, "accepted", replacement));
    assert!(fixture.ui.pending_terminal_open.is_none());
    assert!(fixture.ui.terminal().is_none());
    assert!(fixture.ui.status.contains("другой native thread"), "{}", fixture.ui.status);
    assert_eq!(fixture.ui.state.session(&session).unwrap().native_session_id.as_deref(), Some("thread-saved"));
    assert_eq!(commands.lock().unwrap().len(), 3, "replacement gets no lease or PTY");
    drop(recorder);
}

#[test]
fn retired_local_work_text_never_constructs_work_start() {
    let mut fixture = ViewerFixture::new();
    let recorder = fixture.record_commands();
    fixture.ui.submit("/fractal work summarize the report".into());
    assert!(fixture.ui.status.contains("не из списка Fractal"), "{}", fixture.ui.status);
    fixture.ui.submit("/work summarize the report".into());
    assert!(!fixture.ui.status.contains("Поручение отправлено"), "{}", fixture.ui.status);
    let deadline = Instant::now() + Duration::from_millis(250);
    while Instant::now() < deadline {
        assert!(
            fixture.commands.lock().unwrap().iter().all(|command| command.op != OP_WORK_START),
            "local /work text must not construct work.start; the typed Control path owns it"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(recorder);
}

#[test]
#[ignore = "owned IPC listener"]
fn emergency_handback_after_tab_switch_targets_original_endpoint() {
    let mut fixture = ViewerFixture::new();
    let original = fixture.ui.active_id().unwrap();
    let other = fixture.ui.state.new_session("grok").unwrap();
    fixture.ui.state.active_session = Some(other);
    let recorder = fixture.record_commands();
    let mut process = std::process::Command::new(std::env::current_exe().unwrap());
    process.args(["--list", "--exact", "unused"]).stdout(std::process::Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut process, 0x08000000); // CREATE_NO_WINDOW
    let mut child = process.spawn().unwrap();
    assert!(child.wait().unwrap().success());
    fixture.ui.emergency = Some(EmergencyTerminal {
        session: original.clone(),
        binding: TerminalBinding { endpoint: "original-endpoint".into(), thread_id: "native-id".into() },
        epoch: fixture.ui.client.host_epoch,
        lease_token: "host-token".into(),
        phase: EmergencyPhase::External(child),
        requested_at: Instant::now(),
    });
    fixture.ui.poll_emergency();
    assert_eq!(fixture.ui.emergency_status(), None, "another tab must not display this lease");
    wait_for_command_count(&fixture.commands, 1);
    let sent = fixture.commands.lock().unwrap()[0].clone();
    assert_eq!(sent.target["session_id"], original);
    assert_eq!(sent.payload["endpoint"], "original-endpoint");
    assert_eq!(sent.payload["lease_token"], "host-token");
    assert!(matches!(fixture.ui.emergency.as_ref().unwrap().phase, EmergencyPhase::Returning(_)));
    tui_route(&mut fixture, &sent.request_id, OP_TERMINAL_LEASE, &original, "rejected", Value::Null);
    assert!(matches!(fixture.ui.emergency.as_ref().unwrap().phase, EmergencyPhase::ReturnNeeded));

    fixture.ui.reclaim_emergency();
    wait_for_command_count(&fixture.commands, 2);
    let retry = fixture.commands.lock().unwrap()[1].clone();
    let mut result = serde_json::json!({"session_id":original,"host_epoch":1,"endpoint":"other-endpoint",
        "owner":"gui","thread_id":"new-native-after-clear","lease_token":"returned-token"});
    tui_route(&mut fixture, &retry.request_id, OP_TERMINAL_LEASE, &original, "accepted", result.clone());
    assert!(fixture.ui.emergency.is_some(), "a different endpoint cannot release the source");
    fixture.ui.reclaim_emergency();
    wait_for_command_count(&fixture.commands, 3);
    let last = fixture.commands.lock().unwrap()[2].clone();
    result["endpoint"] = serde_json::json!("original-endpoint");
    tui_route(&mut fixture, &retry.request_id, OP_TERMINAL_LEASE, &original, "accepted", result.clone());
    assert!(fixture.ui.emergency.is_some(), "a stale request cannot release the source");
    tui_route(&mut fixture, &last.request_id, OP_TERMINAL_LEASE, &original, "accepted", result);
    assert!(fixture.ui.emergency.is_none());
    drop(recorder);
}

#[test]
#[ignore = "owned IPC listener"]
fn emergency_lost_grant_reconciles_only_the_original_route() {
    let mut fixture = ViewerFixture::new();
    let original = fixture.ui.active_id().unwrap();
    let other = fixture.ui.state.new_session("grok").unwrap();
    fixture.ui.state.active_session = Some(other);
    let recorder = fixture.record_commands();
    fixture.ui.emergency = Some(EmergencyTerminal {
        session: original.clone(),
        binding: TerminalBinding { endpoint: "endpoint-saved".into(), thread_id: "thread-saved".into() },
        epoch: fixture.ui.client.host_epoch,
        lease_token: String::new(),
        phase: EmergencyPhase::ReturnNeeded,
        requested_at: Instant::now(),
    });
    fixture.ui.reclaim_emergency();
    wait_for_command_count(&fixture.commands, 1);
    let inspect = fixture.commands.lock().unwrap()[0].clone();
    assert_eq!(inspect.op, OP_SESSION_INSPECT);
    assert_eq!(inspect.target["session_id"], original);
    tui_route(&mut fixture, &inspect.request_id, OP_SESSION_INSPECT, &original, "rejected", Value::Null);
    assert!(matches!(fixture.ui.emergency.as_ref().unwrap().phase, EmergencyPhase::ReturnNeeded));
    assert_eq!(fixture.commands.lock().unwrap().len(), 1);
    drop(recorder);
}

#[test]
#[ignore = "owned IPC listener"]
fn emergency_requires_an_addressed_grant_before_opening_a_console() {
    let mut fixture = ViewerFixture::new();
    let source = fixture.ui.active_id().unwrap();
    let recorder = fixture.record_commands();
    fixture.ui.open_emergency();
    wait_for_command_count(&fixture.commands, 1);
    let inspect = fixture.commands.lock().unwrap()[0].clone();
    let mut view = tui_inspect_view(&source, "thread-saved", "endpoint-saved", true, "gui", "prior-token", 1, true);
    view["summary"]["provider"] = serde_json::json!("codex");
    tui_route(&mut fixture, "unrelated", OP_SESSION_INSPECT, &source, "accepted", view.clone());
    assert!(fixture.ui.emergency.is_none());
    tui_route(&mut fixture, &inspect.request_id, OP_SESSION_INSPECT, &source, "accepted", view);
    let Some(EmergencyTerminal { phase: EmergencyPhase::Opening { request, .. }, .. }) = &fixture.ui.emergency else {
        panic!("no addressed lease request: {}", fixture.ui.status);
    };
    let lease = wait_for_recorded_command(&fixture.commands, request);
    assert_eq!(lease.op, OP_TERMINAL_LEASE);
    assert_eq!(lease.payload["owner"], "terminal");
    tui_route(&mut fixture, &lease.request_id, OP_TERMINAL_LEASE, &source, "rejected", Value::Null);
    assert!(fixture.ui.emergency.is_none(), "a refused external lease cannot start a child");
    assert_eq!(fixture.commands.lock().unwrap().iter().filter(|c| c.op == OP_TERMINAL_LEASE).count(), 1);
    drop(recorder);
}

#[test]
#[ignore = "owned IPC listener"]
fn directory_observation_opens_real_files_work_and_only_its_addressed_conversation() {
    Headless::install();
    let adapter = SOFTWARE_WINDOW.with(|slot| slot.borrow().as_ref().unwrap().clone());
    adapter.set_size(slint::PhysicalSize::new(1360, 900));
    let ui = AppWindow::new().unwrap();
    ui.show().unwrap();
    let render = |name: &str| {
        ui.window().request_redraw();
        let mut pixels = vec![slint::Rgb8Pixel::default(); 1360 * 900];
        adapter.draw_if_needed(|renderer| { renderer.render(&mut pixels, 1360); });
        assert!(pixels.iter().any(|p| *p != pixels[0]));
        if let Some(output) = std::env::var_os("FRACTAL_QA_DIRECTORY_VIEWS") {
            use std::io::Write;
            let mut file = std::fs::File::create(PathBuf::from(output).join(format!("{name}.ppm"))).unwrap();
            writeln!(file, "P6\n1360 900\n255").unwrap();
            let rgb = pixels.iter().flat_map(|p| [p.r, p.g, p.b]).collect::<Vec<_>>();
            file.write_all(&rgb).unwrap();
        }
    };
    let mut fixture = ViewerFixture::new();
    let recorder = fixture.record_commands_with_snapshot(Some(fixture.ui.snapshot.clone()));
    let ordinary = fixture.home.join("ordinary");
    let empty = fixture.home.join("empty");
    std::fs::create_dir(&ordinary).unwrap();
    let git = |args: &[&str]| {
        let reply = std::process::Command::new("git").current_dir(&ordinary)
            .args(["-c", "user.name=Directory test", "-c", "user.email=directory@example.invalid",
                "-c", "commit.gpgSign=false", "-c", "core.hooksPath="])
            .args(args).output().unwrap();
        assert!(reply.status.success(), "{}", String::from_utf8_lossy(&reply.stderr));
        String::from_utf8(reply.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-q", "-b", "project-observation"]);
    git(&["commit", "-q", "--allow-empty", "-m", "Initial directory proof"]);
    let head = git(&["rev-parse", "HEAD"]);
    git(&["pack-refs", "--all"]);
    std::fs::write(ordinary.join("fractal.md"), "A real passport from this directory.").unwrap();
    std::fs::create_dir(&empty).unwrap();
    let project = fixture.ui.state.ensure_project(&ordinary);
    let primary = fixture.ui.state.new_session("codex").unwrap();
    fixture.ui.state.works.push(WorkRecord { work_id: "work-A".into(), project_id: project, session_id: primary.clone(),
        goal: "Compare two CSVs".into(), criteria: "Both totals agree".into(), result_text: "Both totals are 12.".into(),
        stage_label: "Проверено".into(), ..Default::default() });
    let _ = fixture.ui.state.ensure_project(&empty);
    let foreign = fixture.ui.state.new_unbound_session("grok");
    fixture.ui.state.works.push(WorkRecord { work_id: "foreign".into(), project_id: "unrelated".into(),
        session_id: foreign.clone(), goal: "Another directory".into(), ..Default::default() });
    let state = Rc::new(RefCell::new(fixture.ui));
    bind_callbacks(&ui, state.clone());
    r4::bind(&ui);
    state.borrow_mut().sync(&ui);
    let shell = ui.global::<Shell>();
    let path = ordinary.to_string_lossy().to_string();
    assert!(shell.get_nav().iter().any(|r| r.kind == "directory" && r.id.as_str() == path));
    shell.invoke_folder_info(path.clone().into());
    assert_eq!(shell.get_overlay().as_str(), "directory");
    let await_disk = || {
        let until = Instant::now() + Duration::from_secs(3);
        while ui.get_directory_passport() == "Чтение…" {
            assert!(Instant::now() < until);
            state.borrow_mut().sync(&ui);
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    await_disk();
    assert_eq!(ui.get_directory_git().as_str(), format!("Ветка project-observation · {head}"));
    assert_eq!(ui.get_directory_passport().as_str(), "A real passport from this directory.");
    assert_eq!(ui.get_directory_path().as_str(), path);
    let works: Vec<_> = ui.get_directory_works().iter().collect();
    assert_eq!(works.len(), 1);
    assert_eq!(works[0].id.as_str(), "work-A");
    assert_eq!(works[0].criteria.as_str(), "Both totals agree");
    assert_eq!(works[0].result.as_str(), "Both totals are 12.");
    assert_eq!(works[0].session_id.as_str(), primary);
    render("directory-with-work");
    assert!(ui.get_directory_sessions().iter().all(|s| s.id.as_str() != foreign));
    let selected_before = fixture.commands.lock().unwrap().iter().filter(|c| c.op == OP_SESSION_SELECT).count();
    ui.invoke_directory_session_picked(foreign.clone().into());
    assert_eq!(shell.get_overlay().as_str(), "directory");
    ui.invoke_directory_session_picked(works[0].session_id.clone());
    assert_eq!(state.borrow().state.active_session.as_deref(), Some(primary.as_str()));
    assert_eq!(shell.get_overlay().as_str(), "");
    let until = Instant::now() + Duration::from_secs(2);
    loop {
        let commands = fixture.commands.lock().unwrap();
        let selects = commands.iter().filter(|c| c.op == OP_SESSION_SELECT).skip(selected_before).collect::<Vec<_>>();
        assert!(!commands.iter().any(|c| c.op == OP_CHAT_SEND || c.op == OP_WORK_START));
        if !selects.is_empty() {
            assert_eq!(selects.len(), 1);
            assert_eq!(selects[0].target["session_id"], primary);
            break;
        }
        drop(commands);
        assert!(Instant::now() < until, "the addressed session.select did not reach IPC");
        std::thread::sleep(Duration::from_millis(5));
    }
    shell.invoke_folder_info(empty.to_string_lossy().as_ref().into());
    await_disk();
    assert_eq!(ui.get_directory_sessions().row_count(), 0);
    assert_eq!(ui.get_directory_works().row_count(), 0);
    assert!(ui.get_directory_git().contains("нет .git"));
    assert!(ui.get_directory_passport().contains("нет fractal.md"));
    render("directory-empty");
    shell.invoke_folder_info(ordinary.join(".git").to_string_lossy().as_ref().into());
    assert_eq!(ui.get_directory_path().as_str(), empty.to_string_lossy().as_ref());
    drop(recorder);
}
