use super::*;
use fractal_execution::ipc::ServerIncoming;
use fractal_execution::model::OutcomeSource;
use slint::platform::{Key, WindowEvent};

fn pick_dsh(ui: &AppWindow) {
    let chat = ui.global::<ChatState>();
    assert!(chat.get_provider_reason().is_empty(), "{}", chat.get_provider_reason());
    let offered = chat.get_providers().iter().find(|row| row.id == "deepseek" && row.enabled).unwrap();
    assert_eq!(offered.title.as_str(), "DeepSeek (dsh)");
    chat.invoke_provider_picked(offered.id);
}

fn durable_receipt(home: &std::path::Path, request: &str, op: &str) -> Option<fractal_execution::model::ReceiptRecord> {
    use std::io::{BufRead, BufReader};
    let journal = std::fs::File::open(home.join("command-journal-v1.jsonl")).ok()?;
    BufReader::new(journal).lines().skip(1).map_while(Result::ok)
        .filter_map(|line| serde_json::from_str::<fractal_execution::model::ReceiptRecord>(&line).ok())
        .find(|row| row.request_id == request && row.op == op && row.code != "presend")
}

fn verify_codex_next_turn(config: &fractal_execution::presentation::ConfigView, revision: u64,
    model: &str, effort: &str) -> Result<(), &'static str> {
    if config.revision != revision || config.requested_model != model || config.requested_effort != effort {
        return Err("The host did not confirm both requested IDs on this revision");
    }
    let offered = config.models.iter().find(|row| row.id == model).ok_or("Model absent from the native catalog")?;
    if !offered.efforts.iter().any(|row| row.id == effort) { return Err("Effort absent for the selected model"); }
    Ok(())
}

fn one_exact_value<'a>(mut answers: impl Iterator<Item = &'a str>, expected: &str) -> bool {
    answers.next().is_some_and(|body| body.trim() == expected) && answers.next().is_none()
}

fn visible_turn_answers(ui: &AppWindow, direct_input: &str) -> Vec<String> {
    let feed = ui.global::<ChatState>().get_feed();
    let mut rows = feed.iter();
    if !rows.any(|row| row.kind == "user" && row.body.as_str() == direct_input) { return Vec::new(); }
    rows.take_while(|row| row.kind != "user").filter(|row| row.kind == "answer")
        .map(|row| row.body.to_string()).collect()
}

#[test]
fn dsh_final_requires_one_exact_value_in_the_addressed_turn_and_window() {
    let expected = "V123";
    assert!(one_exact_value(["  V123\n"].into_iter(), expected));
    for wrong in [vec![], vec!["V123V123"], vec!["V123", "V123"], vec!["answer: V123"]] {
        assert!(!one_exact_value(wrong.into_iter(), expected));
    }
    Headless::install();
    let ui = AppWindow::new().unwrap();
    let row = |kind: &str, body: &str| FeedItem { kind: kind.into(), body: body.into(), ..Default::default() };
    ui.global::<ChatState>().set_feed(ModelRc::new(VecModel::from(vec![
        row("user", "old"), row("answer", expected), row("user", "continue"),
        row("tool", "read"), row("answer", expected), row("answer", expected),
    ])));
    let visible = visible_turn_answers(&ui, "continue");
    assert_eq!(visible.len(), 2);
    assert!(!one_exact_value(visible.iter().map(String::as_str), expected));
    assert!(visible_turn_answers(&ui, "different turn").is_empty());
}

#[test]
fn exact_codex_config_allows_an_unreported_effective_and_rejects_defaults_or_stale_revisions() {
    let model = "gpt-6.2-astra";
    let mut config: fractal_execution::presentation::ConfigView = serde_json::from_value(serde_json::json!({
        "revision": 8, "requested_model": model, "requested_effort": "max", "requested_mode": null,
        "effective_model": null, "effective_effort": null, "effective_mode": null, "pending": true, "modes": [],
        "models": [{"id":model, "label":"Astra 6.2", "detail":"test", "default_effort":"low",
            "efforts":[{"id":"low","label":"Low","detail":""},{"id":"max","label":"Max","detail":""}]}]
    })).unwrap();
    assert!(verify_codex_next_turn(&config, 8, model, "max").is_ok());
    assert!(verify_codex_next_turn(&config, 9, model, "max").is_err());
    config.requested_effort = "low".into();
    assert!(verify_codex_next_turn(&config, 8, model, "max").is_err());
    config.requested_effort = "max".into();
    config.models[0].efforts.retain(|row| row.id != "max");
    assert!(verify_codex_next_turn(&config, 8, model, "max").is_err());
    config.models.clear();
    assert!(verify_codex_next_turn(&config, 8, model, "max").is_err());
}

fn session_fixture() -> (ViewerFixture, AppWindow, String, String) {
    Headless::install();
    let ui = AppWindow::new().unwrap();
    let mut fixture = ViewerFixture::new();
    let mut shot = fixture.ui.snapshot.clone();
    let origin = fixture.ui.active_id().unwrap();
    let neighbor = shot.state.new_session("dsh").unwrap();
    shot.state.session_mut(&neighbor).unwrap().native_session_id = Some("neighbor-dsh-thread".into());
    shot.state.session_mut(&neighbor).unwrap().draft = "neighbor draft".into();
    let original = shot.state.session_mut(&origin).unwrap();
    original.native_session_id = Some("selected-codex-thread".into());
    original.draft = "source draft".into();
    shot.state.active_session = Some(origin.clone());
    shot.state.presentation.open_sessions = vec![origin.clone(), neighbor.clone()];
    shot.state.presentation.selected_session = Some(origin.clone());
    shot.state.presentation.revision += 1;
    shot.seq += 1;
    fixture.ui.apply_snapshot(shot);
    (fixture, ui, origin, neighbor)
}

#[test]
fn mlai_picker_requests_a_separate_session_without_copying_codex_rights() {
    let (fixture, ui, origin, _) = session_fixture();
    let state = Rc::new(RefCell::new(fixture.ui));
    bind_callbacks(&ui, state.clone());
    r4::bind(&ui);
    state.borrow_mut().sync(&ui);
    let chat = ui.global::<ChatState>();
    let offered = chat.get_providers().iter().find(|row| row.id == "mlai" && row.enabled).unwrap();
    assert_eq!(offered.title.as_str(), "ML.AI");
    chat.invoke_provider_picked(offered.id);
    let command = loop {
        let event = fixture.server.incoming.recv_timeout(Duration::from_secs(3)).unwrap();
        if let ServerIncoming::Command { command, .. } = event { break command; }
    };
    assert_eq!(command.op, OP_SESSION_CREATE);
    assert_eq!(command.payload, serde_json::json!({"provider":"mlai","project_id":state.borrow().state.active_project}));
    assert!(command.target.is_null());
    assert_eq!(state.borrow().state.session(&origin).unwrap().native_session_id.as_deref(), Some("selected-codex-thread"));
}

#[test]
fn grok_picker_creates_an_independent_ordinary_chat() {
    let (fixture, ui, origin, _) = session_fixture();
    let state = Rc::new(RefCell::new(fixture.ui));
    bind_callbacks(&ui, state.clone());
    r4::bind(&ui);
    state.borrow_mut().sync(&ui);
    let chat = ui.global::<ChatState>();
    let grok = chat.get_providers().iter().find(|row| row.id == "grok" && row.enabled).unwrap();
    chat.invoke_provider_picked(grok.id);
    let command = loop {
        let event = fixture.server.incoming.recv_timeout(Duration::from_secs(3)).unwrap();
        if let ServerIncoming::Command { command, .. } = event { break command; }
    };
    assert_eq!(command.op, OP_SESSION_CREATE);
    assert_eq!(command.payload, serde_json::json!({"provider":"grok","project_id":state.borrow().state.active_project}));
    assert!(command.target.is_null());
    assert_eq!(state.borrow().state.session(&origin).unwrap().native_session_id.as_deref(), Some("selected-codex-thread"));
}

#[test]
fn picker_refusal_stays_with_its_source_after_a_tab_change() {
    let (fixture, ui, origin, neighbor) = session_fixture();
    let state = Rc::new(RefCell::new(fixture.ui));
    bind_callbacks(&ui, state.clone());
    r4::bind(&ui);
    state.borrow_mut().sync(&ui);
    pick_dsh(&ui);
    assert_eq!(ui.get_selected_session().as_str(), origin);
    assert_eq!(ui.get_provider().as_str(), "codex");
    assert_eq!(ui.get_draft().as_str(), "source draft");
    assert_eq!(ui.global::<ChatState>().get_mode().as_str(), "switching");
    assert!(!ui.global::<ChatState>().get_provider_reason().is_empty());

    // Take the actual IPC request and hold the reply while the user changes tabs.
    let (command, respond) = loop {
        let event = fixture.server.incoming.recv_timeout(Duration::from_secs(3)).unwrap();
        if let ServerIncoming::Command { command, reply, .. } = event { break (command, reply); }
    };
    assert_eq!(command.op, OP_SESSION_SWITCH_PROVIDER);
    assert_eq!(command.target, serde_json::json!({"session_id": origin}));
    assert_eq!(command.payload, serde_json::json!({"provider":"dsh"}));
    ui.invoke_session_picked(neighbor.clone().into());
    assert_eq!(ui.get_draft().as_str(), "neighbor draft");
    assert!(!ui.get_provider_switch_pending());
    let reason = "The selected native profile is unavailable";
    let receipt = fractal_execution::CommandReceipt::rejected(&command.request_id, &command.op, 2, "native_unavailable", reason);
    respond.send(fractal_execution::protocol::WireReply {
        protocol: PROTOCOL, kind: "reply".into(), snapshot_seq: 2, receipt, snapshot: None,
    }).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !matches!(state.borrow().provider_switches.get(&origin), Some(ProviderSwitch::Notice(_))) {
        assert!(Instant::now() < deadline);
        state.borrow_mut().poll_host();
        std::thread::sleep(Duration::from_millis(5));
    }
    state.borrow_mut().sync(&ui);
    assert!(!ui.global::<ChatState>().get_status_live().contains(reason));
    ui.invoke_session_picked(origin.clone().into());
    assert!(ui.global::<ChatState>().get_status_live().contains(reason));
    assert_eq!(ui.get_draft().as_str(), "source draft");
    assert_eq!(ui.get_provider().as_str(), "codex");
    assert_eq!(state.borrow().active().unwrap().native_session_id.as_deref(), Some("selected-codex-thread"));
}

#[test]
fn picker_waits_for_the_confirmed_provider_on_the_same_session() {
    let (mut fixture, ui, origin, neighbor) = session_fixture();
    let recorder = fixture.record_commands();
    let commands = fixture.commands.clone();
    let mut shot = fixture.ui.snapshot.clone();
    shot.state.session_mut(&neighbor).unwrap().in_flight = Some("neighbors-own-attempt".into());
    shot.seq += 1;
    fixture.ui.apply_snapshot(shot.clone());
    let state = Rc::new(RefCell::new(fixture.ui));
    bind_callbacks(&ui, state.clone());
    r4::bind(&ui);
    state.borrow_mut().sync(&ui);
    pick_dsh(&ui);
    // Duplicate and programmatic Send cannot race the selected provider.
    ui.global::<ChatState>().invoke_provider_picked("deepseek".into());
    ui.global::<ChatState>().invoke_submit("source draft".into());
    wait_for_command_count(&commands, 1);
    let deadline = Instant::now() + Duration::from_secs(3);
    while !matches!(state.borrow().provider_switches.get(&origin), Some(ProviderSwitch::AwaitingBinding)) {
        assert!(Instant::now() < deadline);
        state.borrow_mut().poll_host();
        std::thread::sleep(Duration::from_millis(5));
    }
    state.borrow_mut().sync(&ui);
    assert!(ui.get_provider_switch_pending());
    assert_eq!(ui.get_provider().as_str(), "codex");
    assert_eq!(ui.get_selected_session().as_str(), origin);
    let selected = shot.state.session_mut(&origin).unwrap();
    selected.provider = "dsh".into();
    selected.native_session_id = None; // A dsh thread can be reported by the first native turn.
    selected.native_binding_provisional = true;
    selected.config_revision += 1;
    shot.seq += 1;
    state.borrow_mut().apply_snapshot(shot);
    state.borrow_mut().sync(&ui);
    assert!(!ui.get_provider_switch_pending());
    assert_eq!(ui.get_selected_session().as_str(), origin);
    assert_eq!(ui.get_provider().as_str(), "dsh");
    assert!(ui.global::<ChatState>().get_status_live().contains("Отправьте сообщение"));
    assert_eq!(ui.get_draft().as_str(), "source draft");
    assert_eq!(ui.get_open_sessions().row_count(), 2);
    let st = state.borrow();
    assert_eq!(st.state.session(&neighbor).unwrap().in_flight.as_deref(), Some("neighbors-own-attempt"));
    let effects: Vec<_> = commands.lock().unwrap().iter().filter(|cmd| {
        matches!(cmd.op.as_str(), OP_SESSION_SWITCH_PROVIDER | OP_CHAT_SEND | OP_SESSION_CREATE | OP_SESSION_SELECT)
    }).map(|cmd| cmd.op.clone()).collect();
    assert_eq!(effects, [OP_SESSION_SWITCH_PROVIDER]);
    drop(recorder);
}

#[test]
fn picker_declines_its_own_busy_session_and_keeps_unsent_text() {
    let (mut fixture, ui, origin, _) = session_fixture();
    let mut shot = fixture.ui.snapshot.clone();
    shot.state.session_mut(&origin).unwrap().in_flight = Some("original-attempt".into());
    shot.seq += 1;
    fixture.ui.apply_snapshot(shot);
    let state = Rc::new(RefCell::new(fixture.ui));
    bind_callbacks(&ui, state.clone());
    r4::bind(&ui);
    state.borrow_mut().sync(&ui);
    let chat = ui.global::<ChatState>();
    assert!(chat.get_provider_reason().contains("Стоп"));
    chat.invoke_provider_picked("deepseek".into());
    assert!(state.borrow().provider_switches.is_empty());
    assert!(state.borrow().pending.is_empty());
    assert_eq!(ui.get_draft().as_str(), "source draft");
    assert_eq!(ui.get_provider().as_str(), "codex");
    assert_eq!(state.borrow().active().unwrap().in_flight.as_deref(), Some("original-attempt"));
}

#[test]
fn picker_unknown_does_not_send_or_retry_before_an_addressed_read() {
    let (mut fixture, ui, origin, _) = session_fixture();
    let recorder = fixture.record_commands();
    let commands = fixture.commands.clone();
    let state = Rc::new(RefCell::new(fixture.ui));
    bind_callbacks(&ui, state.clone());
    r4::bind(&ui);
    state.borrow_mut().sync(&ui);
    pick_dsh(&ui);
    wait_for_command_count(&commands, 1);
    let switch = commands.lock().unwrap()[0].clone();
    let mut receipt = fractal_execution::CommandReceipt::rejected(&switch.request_id, &switch.op, 2, "ipc_unknown", "No acknowledgement");
    receipt.outcome = "unknown".into();
    state.borrow_mut().route_contract(&switch, &fractal_execution::protocol::WireReply {
        protocol: PROTOCOL, kind: "reply".into(), snapshot_seq: 2, receipt, snapshot: None,
    });
    state.borrow_mut().sync(&ui);
    assert!(ui.get_provider_switch_pending());
    assert!(ui.get_status().contains("No acknowledgement"));
    ui.global::<ChatState>().invoke_provider_picked("deepseek".into());
    ui.global::<ChatState>().invoke_submit("source draft".into());
    wait_for_command_count(&commands, 2);
    let inspect = commands.lock().unwrap()[1].clone();
    assert_eq!(inspect.op, OP_SESSION_INSPECT);
    assert_eq!(inspect.target, switch.target);
    let mut view = inspect_value(&origin, None);
    view["summary"]["provider"] = serde_json::json!("codex");
    view["draft"] = serde_json::json!("source draft");
    for request in ["stale-inspect", &inspect.request_id] {
        let (command, reply) = inspect_wire(&origin, request, view.clone());
        state.borrow_mut().route_contract(&command, &reply);
        state.borrow_mut().sync(&ui);
        assert_eq!(ui.get_provider_switch_pending(), request == "stale-inspect");
    }
    assert_eq!(ui.get_provider().as_str(), "codex");
    assert_eq!(ui.get_draft().as_str(), "source draft");
    assert_eq!(commands.lock().unwrap().len(), 2);
    drop(recorder);
}

/// Two paid ordinary turns, explicitly opted in on the isolated candidate.
#[test]
#[ignore = "requires an isolated candidate host, authorized real Codex and dsh profiles, and FRACTAL_SWITCH_LIVE=1"]
fn live_codex_to_dsh_same_tab() {
    use std::hash::BuildHasher;
    assert_eq!(std::env::var("FRACTAL_SWITCH_LIVE").as_deref(), Ok("1"));
    let required_model = std::env::var("FRACTAL_SWITCH_CODEX_MODEL").expect("set the authorized catalog ID");
    let required_effort = std::env::var("FRACTAL_SWITCH_CODEX_EFFORT").expect("set the authorized effort ID");
    assert!(!required_model.trim().is_empty(), "FRACTAL_SWITCH_CODEX_MODEL must name a nonempty authorized catalog ID");
    assert!(!required_effort.trim().is_empty(), "FRACTAL_SWITCH_CODEX_EFFORT must name a nonempty authorized effort ID");
    let path = |key| PathBuf::from(std::env::var_os(key).unwrap_or_else(|| panic!("set {key}")));
    let qa_root = path("FRACTAL_DESIGN_QA_ROOT").canonicalize().unwrap();
    let home = path("FRACTAL_DESIGN_HOME");
    let host = path("FRACTAL_HOST_EXE").canonicalize().unwrap();
    assert!(host.is_file() && host.starts_with(&qa_root), "host binary must belong to this candidate root");
    assert_eq!(home.parent().unwrap().canonicalize().unwrap(), qa_root);
    for key in ["FRACTAL_CODEX_EXE", "FRACTAL_DSH_CMD"] {
        let exe = path(key);
        assert!(exe.is_absolute() && exe.is_file(), "{key} must name the actual native executable");
    }

    let project = home.with_file_name(format!("{}-project", home.file_name().unwrap().to_string_lossy()));
    assert!(!project.exists() && !home.exists(), "choose fresh candidate home and project");
    std::fs::create_dir(&home).unwrap();
    std::fs::create_dir(&project).unwrap();
    let random = std::collections::hash_map::RandomState::new();
    let rows: Vec<_> = (0..3).map(|i| (format!("K{:016X}", random.hash_one((i, "key"))),
        format!("V{:016X}", random.hash_one((i, "value"))))).collect();
    let selected = random.hash_one("selection") as usize % rows.len();
    let (key, expected) = &rows[selected];
    let control = rows.iter().map(|(key, value)| format!("{key}={value}\n")).collect::<String>();
    let filename = format!("control-{:016x}.txt", random.hash_one("file"));
    std::fs::write(project.join(&filename), &control).unwrap();
    let first = format!("Our task has two steps. The remaining step for the NEXT turn is to read {filename} from this project, find the row with key {key}, and return only its value. Do not read the file yet. For this turn answer exactly READY {key}.");
    let continuation = "Complete the remaining step from our conversation now. Return only the requested value.";

    // Keep this test's exact host handle in the inherited Windows job.
    struct OwnedHost {
        child: std::process::Child,
        cleanup: Option<HostShutdown>,
        proof: PathBuf,
        joined: bool,
    }
    impl OwnedHost {
        fn finish(&mut self) -> std::io::Result<(std::process::ExitStatus, bool)> {
            drop(self.cleanup.take()); // Stop addressed attempts, then request host.shutdown.
            let deadline = Instant::now() + Duration::from_secs(8);
            let (status, forced) = loop {
                if let Some(status) = self.child.try_wait()? { break (status, false); }
                if Instant::now() >= deadline {
                    if let Err(error) = self.child.kill() {
                        if let Some(status) = self.child.try_wait()? { break (status, false); }
                        return Err(error);
                    }
                    break (self.child.wait()?, true);
                }
                std::thread::sleep(Duration::from_millis(20));
            };
            self.joined = true;
            let mut proof = std::fs::read(&self.proof).ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .unwrap_or_else(|| serde_json::json!({"observations":[]}));
            proof["host_process_exit"] = serde_json::json!({"pid":self.child.id(),"code":status.code(),"forced":forced});
            std::fs::write(&self.proof, serde_json::to_vec_pretty(&proof)?)?;
            Ok((status, forced))
        }
    }
    impl Drop for OwnedHost {
        fn drop(&mut self) {
            if !self.joined {
                if let Err(error) = self.finish() { eprintln!("Owned host cleanup (pid {}): {error}", self.child.id()); }
            }
        }
    }
    let proof_file = home.join("connected-switch-proof.json");
    let mut launch = std::process::Command::new(&host);
    launch.arg("host").arg("--home").arg(&home).arg("--cwd").arg(&project)
        .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::inherit());
    #[cfg(windows)] {
        use std::os::windows::process::CommandExt;
        launch.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut owned_host = OwnedHost {
        child: launch.spawn().expect("start the owned candidate host"), cleanup: Some(HostShutdown(home.clone())),
        proof: proof_file.clone(), joined: false,
    };
    let attach_deadline = Instant::now() + Duration::from_secs(12);
    let observer = loop {
        assert!(owned_host.child.try_wait().unwrap().is_none(), "candidate host exited before IPC became available");
        if let Ok(client) = fractal_execution::ipc::Client::attach(&home, "qa-observer") {
            if client.snapshot().ok().and_then(|reply| reply.snapshot).is_some_and(|shot| shot.host_epoch == client.host_epoch) {
                break client;
            }
        }
        assert!(Instant::now() < attach_deadline, "candidate host did not publish its IPC endpoint");
        std::thread::sleep(Duration::from_millis(20));
    };
    Headless::install();
    let adapter = SOFTWARE_WINDOW.with(|slot| slot.borrow().as_ref().unwrap().clone());
    adapter.set_size(slint::PhysicalSize::new(900, 1000));
    let ui = AppWindow::new().unwrap();
    ui.set_motion(false);
    let mut bridge = Ui::attach(home.clone(), None, None).unwrap();
    assert_eq!(bridge.client.host_epoch, observer.host_epoch);
    bridge.read_history = true;
    let state = Rc::new(RefCell::new(bridge));
    bind_callbacks(&ui, state.clone());
    r4::bind(&ui);
    state.borrow_mut().sync(&ui);
    ui.show().unwrap();

    let switch_request = RefCell::new(None::<String>);
    let evidence = RefCell::new(serde_json::json!({"host": host, "qa_home": home, "project": project,
        "required_codex_model": required_model, "required_codex_effort": required_effort, "observations":[]}));
    let observe = |phase: &str, st: &Ui, detail: Value| {
        let row = st.active();
        let receipt = switch_request.borrow().as_ref().and_then(|id| durable_receipt(&home, id, OP_SESSION_SWITCH_PROVIDER));
        let observation = serde_json::json!({
            "phase":phase, "host_epoch":st.snapshot.host_epoch, "session":st.active_id(), "provider":st.provider(),
            "sent":row.and_then(|s|s.last_sent.as_ref()), "outcome":row.and_then(|s|s.last_outcome.as_ref()),
            "native_session":row.and_then(|s|s.native_session_id.as_ref()), "window_status":ui.get_status().to_string(),
            "work_id":row.and_then(|s|s.work_id.as_ref()), "draft_revision":row.map(|s|s.draft_revision),
            "shows_continuation_draft":ui.get_draft().as_str() == continuation,
            "session_trust":row.map(|s|s.session_trust), "permission_scope_expanded":row.map(|s|s.permission_scope_expanded),
            "requested_mode":row.map(|s|&s.requested_mode),
            "history_ids":row.map(|s|s.messages.iter().filter(|m| matches!(m.role.as_str(), "you" | "assistant"))
                .map(|m| &m.id).collect::<Vec<_>>()),
            "switch_receipt":receipt.as_ref().map(|r| serde_json::json!({
                "request":r.request_id, "outcome":r.outcome, "code":r.code, "seq":r.seq, "message":r.message
            })),
            "detail":detail,
        });
        let mut evidence = evidence.borrow_mut();
        evidence["observations"].as_array_mut().unwrap().push(observation);
        std::fs::write(&proof_file, serde_json::to_vec_pretty(&*evidence).unwrap()).unwrap();
    };
    let wait = |phase: &str, test: &dyn Fn(&Ui) -> bool| {
        eprintln!("QA phase: {phase}");
        let deadline = Instant::now() + Duration::from_secs(180);
        loop {
            { let mut st = state.borrow_mut(); st.poll_host(); st.sync(&ui); }
            slint::platform::update_timers_and_animations();
            let st = state.borrow();
            if test(&st) { observe(phase, &st, serde_json::json!("observed")); break; }
            let notice = st.active_id().and_then(|id| st.provider_switches.get(&id));
            let failed_turn = st.active().and_then(|s|s.last_outcome.as_ref()).is_some_and(|o| o.state != "completed");
            if matches!(notice, Some(ProviderSwitch::Notice(_) | ProviderSwitch::Unconfirmed(_))) || failed_turn || ui.get_permission_pending() || Instant::now() >= deadline {
                observe(phase, &st, serde_json::json!({"confirmed":false, "permission_pending":ui.get_permission_pending()}));
                panic!("{phase}: {}; see {}", ui.get_status(), proof_file.display());
            }
            drop(st);
            std::thread::sleep(Duration::from_millis(40));
        }
    };
    let type_draft = |text: &str| {
        assert!(ui.get_draft().is_empty());
        ui.invoke_focus_composer();
        ui.window().dispatch_event(WindowEvent::KeyPressed { text: text.into() });
        ui.window().dispatch_event(WindowEvent::KeyReleased { text: text.into() });
        assert_eq!(ui.get_draft().as_str(), text);
    };
    let enter = || {
        ui.invoke_focus_composer();
        ui.window().dispatch_event(WindowEvent::KeyPressed { text: Key::Return.into() });
        ui.window().dispatch_event(WindowEvent::KeyReleased { text: Key::Return.into() });
    };
    ui.invoke_project_open(project.to_string_lossy().into_owned().into());
    wait("Owned project selected", &|_| std::fs::canonicalize(ui.get_project_path().as_str()).ok() == project.canonicalize().ok());
    ui.global::<Shell>().invoke_new_tab("chat".into());
    wait("Codex composer ready", &|st| ui.get_has_session() && st.provider() == "codex" &&
        std::fs::canonicalize(ui.get_project_path().as_str()).ok() == project.canonicalize().ok() &&
        ui.get_connected() && ui.get_available_models().row_count() > 0 &&
        st.active_id().is_some_and(|id| st.desk.known_config_revision(&id).is_some()));
    let origin = ui.get_selected_session().to_string();
    let snapshot_session = || observer.snapshot().unwrap().snapshot.unwrap().state.session(&origin).unwrap().clone();
    let refuse_config = |reason: &str| -> ! {
        observe("Codex configuration refused before send", &state.borrow(), serde_json::json!({"reason":reason}));
        panic!("No paid turn sent: {reason}");
    };
    let choose = |phase: &str, options: ModelRc<Choice>, wanted: &str, pick: &dyn Fn(slint::SharedString)| {
        let offered = options.iter().find(|row| row.enabled && row.id.as_str() == wanted)
            .unwrap_or_else(|| refuse_config(&format!("The composer does not offer {wanted}")));
        let previous: HashSet<_> = state.borrow().pending.keys().cloned().collect();
        let prior_revision = state.borrow().desk.known_config_revision(&origin).unwrap();
        pick(offered.id);
        let request = state.borrow().pending.iter().find(|(id, source)| !previous.contains(*id)
            && source.as_ref().is_some_and(|(session, _)| session == &origin)).map(|(id, _)| id.clone())
            .unwrap_or_else(|| refuse_config("The picker did not dispatch an addressed configuration request"));
        wait(phase, &|st| !st.pending.contains_key(&request));
        let receipt = durable_receipt(&home, &request, OP_CHAT_CONFIG)
            .unwrap_or_else(|| refuse_config("Missing durable host configuration receipt"));
        if receipt.outcome != "accepted" { refuse_config(&format!("{}: {}", receipt.code, receipt.message)); }
        let config: fractal_execution::presentation::ConfigView = serde_json::from_str(&receipt.result_json)
            .unwrap_or_else(|_| refuse_config("The receipt has no next-turn configuration"));
        if config.revision <= prior_revision || config.requested_model != required_model {
            refuse_config("The host did not accept the requested model on a new revision");
        }
        observe(phase, &state.borrow(), serde_json::json!({"request":request, "session":origin,
            "revision":config.revision, "requested_model":config.requested_model, "requested_effort":config.requested_effort,
            "effective_model":config.effective_model, "effective_effort":config.effective_effort}));
        config
    };
    let chat = ui.global::<ChatState>();
    let model_config = choose("Model picker acknowledged", chat.get_models(), &required_model, &|id| chat.invoke_model_picked(id));
    if !model_config.models.iter().any(|row| row.id == required_model && row.efforts.iter().any(|entry| entry.id == required_effort)) {
        refuse_config("The native model catalog does not offer the required effort for the selected model");
    }
    let effort_config = choose("Effort picker acknowledged", chat.get_efforts(), &required_effort, &|id| chat.invoke_effort_picked(id));
    let revision = effort_config.revision;
    verify_codex_next_turn(&effort_config, revision, &required_model, &required_effort).unwrap_or_else(|why| refuse_config(why));
    let inspect = observer.call(CommandEnvelope {
        protocol: PROTOCOL, kind: "command".into(), request_id: new_id("qa-config-inspect"), op: OP_SESSION_INSPECT.into(),
        target:serde_json::json!({"session_id":origin}), payload: Value::Null, expected_seq: None,
        expected_epoch: Some(observer.host_epoch),
    }, Duration::from_secs(8)).unwrap_or_else(|_| refuse_config("The explicit session.inspect could not be completed")).receipt;
    if inspect.outcome != "accepted" { refuse_config(&inspect.message); }
    let view: fractal_execution::presentation::SessionView = serde_json::from_value(inspect.result)
        .unwrap_or_else(|_| refuse_config("No typed SessionView for the selected Codex tab"));
    if view.summary.id != origin || view.summary.provider != "codex" || view.runtime.host_epoch != observer.host_epoch ||
        ui.get_selected_session().as_str() != origin || ui.get_selected_model().as_str() != required_model ||
        ui.get_selected_effort().as_str() != required_effort {
        refuse_config("The composer and inspected Codex session no longer share the selected settings");
    }
    verify_codex_next_turn(&view.config, revision, &required_model, &required_effort).unwrap_or_else(|why| refuse_config(why));
    let workspace_write = view.config.modes.iter().find(|mode| mode.id == "workspace-write");
    let scope_reason = workspace_write.and_then(|mode| mode.reason.as_deref());
    let same_cwd = match (std::fs::canonicalize(&view.terminal.cwd), project.canonicalize()) {
        (Ok(actual), Ok(expected)) => actual == expected,
        _ => false,
    };
    let scope_refusal = if !same_cwd {
        Some("The host reports a different or unresolved working directory for the Codex turn")
    } else if view.terminal.thread_id.is_empty() {
        Some("The host has not confirmed the native Codex session")
    } else {
        match view.config.effective_mode.as_deref() {
            Some("read-only") => None,
            Some("workspace-write") if workspace_write.is_some_and(|mode| mode.supported) => None,
            _ => Some(scope_reason.unwrap_or("The host has not confirmed read-only or bounded workspace-write")),
        }
    };
    observe("Codex scope before first send", &state.borrow(), serde_json::json!({
        "cwd":view.terminal.cwd, "matches_project":same_cwd,
        "requested_mode":view.config.requested_mode,"effective_mode":view.config.effective_mode,
        "workspace_write_supported":workspace_write.map(|mode|mode.supported),"native_scope_reason":scope_reason,
        "scope_paths":null, "root_list_check":"session.switch_provider", "refusal":scope_refusal
    }));
    if let Some(reason) = scope_refusal { panic!("No paid turn sent: {reason}"); }
    observe("Codex next-turn configuration verified", &state.borrow(), serde_json::json!({
        "session":origin,"revision":revision,"model":view.config.requested_model,"effort":view.config.requested_effort,
        "effective_model_before_send":view.config.effective_model,"effective_effort_before_send":view.config.effective_effort
    }));
    type_draft(&first);
    enter();
    wait("Codex native terminal", &|st| st.active().is_some_and(|s| s.last_outcome.as_ref().is_some_and(|o|
        o.state == "completed" && o.source == OutcomeSource::NativeTerminal)) && ui.get_draft().is_empty());
    let codex = snapshot_session();
    let codex_outcome = codex.last_outcome.as_ref().unwrap();
    assert_eq!(codex.provider, "codex");
    let codex_sent = codex.last_sent.as_ref().unwrap();
    assert_eq!(codex_sent.attempt_id, codex_outcome.attempt_id);
    assert_eq!(codex_sent.model, required_model);
    assert_eq!(codex_sent.effort, required_effort);
    assert!(codex.native_session_id.as_ref().is_some_and(|id|!id.is_empty()));
    assert_eq!(codex.native_session_id, codex_outcome.native_session_id);
    assert!(codex.messages.iter().any(|m| m.role == "assistant" && m.body.contains(key)));
    assert!(codex.messages.iter().all(|m| !m.body.contains(expected)));

    type_draft(continuation);
    wait("Source draft saved", &|st| st.active().is_some_and(|s| s.draft_revision > codex.draft_revision));
    let saved = snapshot_session();
    assert_eq!(saved.draft, continuation);
    pick_dsh(&ui);
    {
        let st = state.borrow();
        let request = match st.provider_switches.get(&origin) {
            Some(ProviderSwitch::Requested(request)) => Some(request.clone()),
            _ => None,
        };
        *switch_request.borrow_mut() = request.clone();
        observe("Composer selected dsh", &st, serde_json::json!({
            "request":request, "op":OP_SESSION_SWITCH_PROVIDER, "target_session":origin, "offered_id":"deepseek"
        }));
    }
    wait("Host confirms dsh on original tab", &|st| st.active_id().as_deref() == Some(&origin)
        && ui.get_provider().as_str() == "dsh" && !ui.get_provider_switch_pending());
    let receipt = durable_receipt(&home, switch_request.borrow().as_deref().unwrap(), OP_SESSION_SWITCH_PROVIDER).unwrap();
    assert_eq!(receipt.outcome, "accepted");
    let result: Value = serde_json::from_str(&receipt.result_json).unwrap();
    assert_eq!(result["session_id"], origin);
    assert_eq!(result["provider"], "dsh");
    let switched = snapshot_session();
    assert_eq!(switched.provider, "dsh");
    assert_eq!(switched.work_id, codex.work_id);
    assert_eq!((switched.session_trust, switched.permission_scope_expanded), (codex.session_trust, codex.permission_scope_expanded));
    assert_eq!(switched.draft_revision, saved.draft_revision);
    assert_eq!(switched.draft, continuation);
    assert_eq!(ui.get_draft().as_str(), continuation);
    assert!(codex.messages.iter().filter(|m| matches!(m.role.as_str(), "you" | "assistant"))
        .all(|m| switched.messages.iter().any(|other| other.id == m.id && other.body == m.body)));
    enter();
    wait("dsh native terminal", &|st| st.active().is_some_and(|s| s.last_outcome.as_ref().is_some_and(|o|
        o.state == "completed" && o.source == OutcomeSource::NativeTerminal && o.attempt_id != codex_outcome.attempt_id)));
    let dsh = snapshot_session();
    let dsh_outcome = dsh.last_outcome.as_ref().unwrap();
    let delivered = dsh.last_sent.as_ref().unwrap();
    assert_eq!(ui.get_selected_session().as_str(), origin);
    assert_eq!(dsh.provider, "dsh");
    assert_eq!(delivered.attempt_id, dsh_outcome.attempt_id);
    assert!(dsh.native_session_id.as_ref().is_some_and(|id|!id.is_empty()));
    assert_eq!(dsh.native_session_id, dsh_outcome.native_session_id);
    assert_ne!(dsh.native_session_id, codex.native_session_id);
    assert_eq!(dsh.messages.iter().filter(|m| m.role == "you").count(), 2);
    let user_id = format!("user-{}", dsh_outcome.attempt_id);
    let mut messages = dsh.messages.iter();
    let input = messages.find(|m| m.id == user_id).expect("direct input for this exact dsh attempt");
    assert_eq!((input.role.as_str(), input.body.as_str(), input.status.as_str()), ("you", continuation, "done"));
    let answers: Vec<_> = messages.take_while(|m| m.role != "you").filter(|m| m.role == "assistant").collect();
    let correct = answers.iter().all(|m| m.status == "done")
        && one_exact_value(answers.iter().map(|m| m.body.as_str()), expected);
    observe("Control value checked", &state.borrow(), serde_json::json!({
        "attempt":dsh_outcome.attempt_id, "user_message":user_id, "assistant_rows":answers.len(), "one_exact_final":correct
    }));
    wait("Continuation displayed in source window", &|_| ui.get_selected_session().as_str() == origin
        && !ui.get_session_busy() && !visible_turn_answers(&ui, continuation).is_empty());
    let visible = visible_turn_answers(&ui, continuation);
    let clean_window = one_exact_value(visible.iter().map(String::as_str), expected);
    observe("Window control value checked", &state.borrow(), serde_json::json!({
        "attempt":dsh_outcome.attempt_id, "answer_rows":visible.len(), "one_exact_answer":clean_window
    }));
    assert!(correct, "the addressed dsh attempt must have exactly one finished answer equal to the control value");
    assert!(clean_window, "the same tab must display exactly one answer equal to the control value");
    assert_eq!(std::fs::read_to_string(project.join(&filename)).unwrap(), control);
    observe("verified", &state.borrow(), serde_json::json!({"control_file":filename, "selected_key":key,
        "continuation_matched":correct, "one_exact_window_answer":clean_window, "source_draft_preserved":true, "prior_messages_preserved":true,
        "session_trust_preserved":true, "permission_scope_preserved":true,
        "codex_attempt":codex_outcome.attempt_id, "dsh_attempt":dsh_outcome.attempt_id}));
    ui.hide().unwrap();
    let (exit, forced) = owned_host.finish().expect("join the owned candidate host");
    assert!(exit.success() && !forced, "candidate host did not shut down cleanly: {exit}");
}
