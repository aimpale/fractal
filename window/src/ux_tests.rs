//! Renderer/projection regressions that do not start native processes.

use super::*;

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
                    assert!(command.op == op || command.op == "snapshot");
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
fn provider_mapping_is_opaque_and_stable() {
    assert_eq!(provider_index("codex"), 0);
    assert_eq!(provider_index("grok"), 1);
    assert_eq!(provider_index("dsh"), 2);
    assert_eq!(provider_index("unknown"), 0);
}
