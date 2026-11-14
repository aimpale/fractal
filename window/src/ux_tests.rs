//! Renderer/projection regressions that do not start native processes.

use super::*;
use std::cell::RefCell;
use std::rc::Rc;

struct ViewerFixture { ui: Ui, server: Option<fractal_execution::ipc::ServerHandle>, home: PathBuf }

impl ViewerFixture {
    fn new() -> Self {
        let home = std::env::temp_dir().join(new_id("fractal-viewer-regression"));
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
            process_label:String::new(), process_text:String::new(), notices:Vec::new(), history_truncated:false };
        let mut ui = Ui::from_snapshot(home.clone(), Viewer::start(client).unwrap(), snapshot.clone(), None);
        ui.apply_snapshot(snapshot);
        Self { ui, server:Some(server), home }
    }
    fn respond(&mut self, op: &'static str, mut snapshot: Snapshot) -> std::thread::JoinHandle<()> {
        let server = self.server.take().unwrap();
        std::thread::spawn(move || {
            loop {
                let event = server.incoming.recv_timeout(Duration::from_secs(3)).unwrap();
                if let fractal_execution::ipc::ServerIncoming::Command { command, reply } = event {
                    let wanted = command.op == op;
                    snapshot.seq += 1;
                    reply.send(fractal_execution::protocol::WireReply { protocol:PROTOCOL, kind:"reply".into(),
                        receipt:fractal_execution::CommandReceipt::accepted(&command.request_id, &command.op, snapshot.seq, "owned fixture accepted"),
                        snapshot_seq:snapshot.seq, snapshot:Some(snapshot.clone()) }).unwrap();
                    if wanted { break; }
                }
            }
            server.stop();
        })
    }
}
impl Drop for ViewerFixture {
    fn drop(&mut self) {
        if let Some(server) = &self.server { server.stop(); }
        let _ = std::fs::remove_dir_all(&self.home);
    }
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
    while f.ui.active_id().as_deref() != Some(destination.as_str()) && Instant::now() < deadline {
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
    let src = include_str!("../ui/app.slint");
    assert!(src.contains("enabled: root.navigation-open"));
    assert!(src.contains("root.session-busy"));
    assert!(src.contains("menu == \"attach\"") || src.contains("menu = root.menu == \"attach\""));
    assert!(!src.contains("enabled: !root.busy"));
    let feed = include_str!("../ui/event-feed.slint");
    assert!(feed.contains("following"));
}

#[test]
fn appwindow_callbacks_keep_the_other_session_and_the_stop_target() {
    let _platform = Headless::install();
    let ui = AppWindow::new().expect("headless AppWindow");
    let mut fixture = ViewerFixture::new();
    let origin = fixture.ui.active_id().unwrap();
    let destination = fixture.ui.state.new_session("grok").unwrap();
    fixture.ui.state.active_session = Some(origin.clone());
    fixture.ui.snapshot.state = fixture.ui.state.clone();
    let mut selected = fixture.ui.snapshot.clone();
    selected.state.active_session = Some(destination.clone());
    let server = fixture.server.take().unwrap();
    let home = fixture.home.clone();
    std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            let Ok(event) = server.incoming.recv_timeout(Duration::from_millis(30)) else { continue; };
            let fractal_execution::ipc::ServerIncoming::Command { command, reply } = event else { continue };
            let mut shot = selected.clone();
            shot.seq = shot.seq.saturating_add(1);
            let _ = reply.send(fractal_execution::protocol::WireReply {
                protocol: PROTOCOL, kind: "reply".into(),
                receipt: fractal_execution::CommandReceipt::accepted(&command.request_id, &command.op, shot.seq, "headless accepted"),
                snapshot_seq: shot.seq, snapshot: Some(shot),
            });
        }
        server.stop();
    });
    let log: Rc<RefCell<Vec<(String, String)>>> = Rc::new(RefCell::new(Vec::new()));
    let state = Rc::new(RefCell::new(fixture.ui));
    {
        let state = state.clone();
        let log = log.clone();
        ui.on_draft_changed(move |text| {
            log.borrow_mut().push(("draft".into(), text.to_string()));
            state.borrow_mut().draft_changed(text.to_string());
        });
    }
    {
        let state = state.clone();
        let log = log.clone();
        ui.on_submit(move |text| {
            log.borrow_mut().push(("submit".into(), text.to_string()));
            state.borrow_mut().submit(text.to_string());
        });
    }
    {
        let state = state.clone();
        ui.on_session_picked(move |id| { state.borrow_mut().select_session(id.as_str()); });
    }
    {
        let state = state.clone();
        let log = log.clone();
        ui.on_stop(move || {
            let target = state.borrow().active_id().unwrap_or_default();
            log.borrow_mut().push(("stop".into(), target));
            state.borrow_mut().stop();
        });
    }
    {
        let state = state.clone();
        ui.on_model_picked(move |id| {
            let mut st = state.borrow_mut();
            let effort = st.active().map(|session| session.effort.clone()).unwrap_or_default();
            st.set_config(id.to_string(), effort);
        });
    }
    ui.invoke_draft_changed("ход A".into());
    ui.invoke_submit("ход A".into());
    ui.invoke_draft_changed("новый A".into());
    state.borrow_mut().state.session_mut(&origin).unwrap().in_flight = Some("attempt-A".into());
    ui.invoke_stop();
    let stop_target = log.borrow().iter().find(|(kind, _)| kind == "stop").map(|(_, value)| value.clone()).unwrap_or_default();
    let pending = state.borrow().desk.sends.keys().next().cloned();
    if let Some(request_id) = pending {
        let edit = state.borrow().desk.sends.get(&request_id).map(|capture| capture.edit_id.to_string()).unwrap_or_default();
        let late = desk::HostReply {
            request_id, op: "chat.send".into(), outcome: "accepted".into(), code: "ok".into(), message: String::new(),
            result: serde_json::json!({"attempt_id": "attempt-A", "config_revision": 0, "draft_ack": {"session_id": origin, "draft_revision": 2, "client_edit_id": edit, "cleared": true}}),
        };
        state.borrow_mut().desk.observe_send(&late);
    }
    ui.invoke_session_picked(destination.clone().into());
    let deadline = Instant::now() + Duration::from_secs(2);
    while state.borrow().active_id().as_deref() != Some(destination.as_str()) && Instant::now() < deadline {
        state.borrow_mut().poll_host();
        std::thread::sleep(Duration::from_millis(10));
    }
    ui.invoke_draft_changed("ход B".into());
    ui.invoke_model_picked("другая-модель".into());
    let controller = state.borrow();
    assert_eq!(stop_target, origin, "Stop снят с вкладки A до перехода");
    assert_eq!(controller.desk.composer(&origin).unwrap_or(""), "новый A");
    assert_eq!(controller.desk.composer(&destination).unwrap_or(""), "ход B");
    assert_eq!(controller.desk.config.get(&destination).map(|face| face.requested_model.as_str()), Some("другая-модель"));
    assert!(!controller.desk.stop_pending(&destination));
    assert_eq!(controller.active_id().as_deref(), Some(destination.as_str()));
    drop(controller);
    assert_eq!(state.borrow().desk.composer(&origin).unwrap_or(""), "новый A");
    assert_eq!(state.borrow().desk.composer(&destination).unwrap_or(""), "ход B");
    assert!(log.borrow().iter().any(|(kind, text)| kind == "submit" && text == "ход A"));
    drop(ui);
    let _ = home;
}

struct Headless {
    window: Rc<slint::platform::software_renderer::MinimalSoftwareWindow>,
    start: std::time::Instant,
}

impl Headless {
    fn install() -> &'static std::sync::Once {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            let window = slint::platform::software_renderer::MinimalSoftwareWindow::new(Default::default());
            let platform = Headless { window: window.clone(), start: std::time::Instant::now() };
            slint::platform::set_platform(Box::new(platform)).expect("slint platform");
            window.set_size(slint::PhysicalSize::new(900, 740));
        });
        &ONCE
    }
}

impl slint::platform::Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
        Ok(self.window.clone())
    }
    fn duration_since_start(&self) -> std::time::Duration { self.start.elapsed() }
}

fn provider_mapping_is_opaque_and_stable() {
    assert_eq!(provider_index("codex"), 0);
    assert_eq!(provider_index("grok"), 1);
    assert_eq!(provider_index("dsh"), 2);
    assert_eq!(provider_index("unknown"), 0);
}
