//! Host authority regressions. All native effects end at a held mock channel.
//! No model, live profile or user database is opened by this fixture.

#[path = "host_auth_cause_tests.rs"]
mod auth_cause;

use super::*;
use crate::handoff::{E1Revision, E1RuleText};
use crate::model::MODE_CHAT;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};

#[cfg(windows)]
fn hosted_projection_fixture() -> (Fixture, String, ClientContext) {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.host.attached_clients.insert("projection-owner".into(), 73);
    let cwd = f.host.home.to_string_lossy().into_owned();
    let live = f.host.live.get_mut(&session).unwrap();
    live.gui_owner_client_id = "projection-owner".into();
    live.gui_owner_generation = 73;
    live.input_lease = "terminal".into();
    live.hosted = Some(HostedTerminal {
        terminal_id: "terminal-projection".into(),
        terminal: ManagedTerminal::start(PtySpec {
            program: "powershell.exe".into(),
            args: vec!["-NoProfile".into(), "-NonInteractive".into(), "-Command".into(),
                "$e=[char]27; [Console]::Write($e+'[31mHOSTVT'+$e+'[0m'); Start-Sleep -Seconds 30".into()],
            cwd, env: vec![], cols: 80, rows: 24,
        }).unwrap(),
        renderer_token: "projection-token".into(),
        renderer_owner: Some(("projection-owner".into(), 73)),
        revision: 1, initial_input: Some(b"/".to_vec()), initial_sent: false, alive: true,
    });
    let owner = ClientContext { client_id: "projection-owner".into(), generation: 73, owner_client_id: None, owner_generation: None };
    (f, session, owner)
}

#[cfg(windows)]
#[test]
fn hosted_projection_keeps_real_vt_cells_and_resizes_same_owned_process() {
    let (mut f, session, owner) = hosted_projection_fixture();
    let deadline = Instant::now() + Duration::from_secs(12);
    let before = loop {
        let reply = f.host.handle_command_with_client(f.command("vt-observe", OP_TERMINAL_SNAPSHOT,
            serde_json::json!({"session_id":session}), serde_json::json!({"terminal_id":"terminal-projection"})), Some(owner.clone()));
        assert_eq!(reply.receipt.outcome, "accepted", "{}", reply.receipt.message);
        if reply.receipt.result["text"].as_str().unwrap().contains("HOSTVT") { break reply.receipt.result; }
        assert!(Instant::now() < deadline, "real ConPTY output did not arrive");
        std::thread::sleep(Duration::from_millis(40));
    };
    assert_eq!(before["cols"], 80);
    assert_eq!(before["rows"], 24);
    assert_eq!(before["cells"].as_array().unwrap().len(), 80 * 24);
    assert!(serde_json::to_vec(&before).unwrap().len() < crate::protocol::MAX_FRAME_BYTES / 2,
        "ordinary styled viewport exceeds the terminal response budget");
    assert!(before["cells"].as_array().unwrap().iter().any(|cell|
        cell["text"] == "H" && cell["fg"] != serde_json::json!({"kind":"named","index":7})
        && cell["fg"] != serde_json::json!({"kind":"named","index":0})));
    let resize_command = f.command("vt-resize", OP_TERMINAL_RESIZE, serde_json::json!({"session_id":session}),
        serde_json::json!({"terminal_id":"terminal-projection","renderer_token":"projection-token","cols":100,"rows":30}));
    let resize = f.host.handle_command_with_client(resize_command, Some(owner.clone()));
    assert_eq!(resize.receipt.outcome, "accepted", "{}", resize.receipt.message);
    assert_eq!(resize.receipt.result["cols"], 100);
    let after = f.host.handle_command_with_client(f.command("vt-after", OP_TERMINAL_SNAPSHOT,
        serde_json::json!({"session_id":session}), serde_json::json!({"terminal_id":"terminal-projection"})), Some(owner));
    assert_eq!(after.receipt.result["cols"], 100);
    assert_eq!(after.receipt.result["rows"], 30);
    assert_eq!(after.receipt.result["cells"].as_array().unwrap().len(), 3000);
    assert_eq!(before["pid"], after.receipt.result["pid"]);
    assert_eq!(before["terminal_id"], after.receipt.result["terminal_id"]);
    assert!(after.receipt.result["cursor"]["line"].as_u64().unwrap() < 30);
    assert!(after.receipt.result["cursor"]["column"].as_u64().unwrap() < 100);
    let live = f.host.live.get(&session).unwrap();
    assert_eq!(live.input_lease, "terminal");
    assert_eq!(live.hosted.as_ref().unwrap().renderer_token, "projection-token");
    assert!(!live.hosted.as_ref().unwrap().initial_sent);
    assert_eq!(live.hosted.as_ref().unwrap().initial_input.as_deref(), Some(b"/".as_slice()));
    f.no_effect();
}

#[cfg(windows)]
#[test]
fn hosted_resize_rejects_foreign_renderer_bad_size_lease_and_binding_before_effect() {
    let (mut f, session, owner) = hosted_projection_fixture();
    let base = serde_json::json!({"terminal_id":"terminal-projection","renderer_token":"projection-token","cols":100,"rows":30});
    for (field, value) in [
        ("renderer_token", serde_json::json!("wrong")), ("terminal_id", serde_json::json!("other-terminal")),
        ("cols", serde_json::json!(0)), ("rows", serde_json::json!(0)),
        ("cols", serde_json::json!(-1)), ("cols", serde_json::json!(1.5)),
        ("cols", serde_json::json!(513)), ("rows", serde_json::json!(257)),
        ("cols", serde_json::json!(65535)),
    ] {
        let mut payload = base.clone(); payload[field] = value;
        let command = f.command(&format!("deny-{field}-{}", payload[field]), OP_TERMINAL_RESIZE, serde_json::json!({"session_id":session}), payload);
        let reply = f.host.handle_command_with_client(command, Some(owner.clone()));
        assert_eq!(reply.receipt.outcome, "rejected", "unexpected acceptance for {field}");
    }
    f.host.attached_clients.insert("other-window".into(), 74);
    let foreign = ClientContext { client_id:"other-window".into(), generation:74, owner_client_id:None, owner_generation:None };
    for (name, context) in [("foreign",Some(foreign.clone())),("no-client",None)] {
        let reply = f.host.handle_command_with_client(f.command(name, OP_TERMINAL_RESIZE, serde_json::json!({"session_id":session}), base.clone()),context);
        assert_eq!(reply.receipt.code,"stale_client");
    }
    f.host.live.get_mut(&session).unwrap().input_lease="gui".into();
    let denied = f.host.handle_command_with_client(f.command("resize-gui-lease",OP_TERMINAL_RESIZE,serde_json::json!({"session_id":session}),base.clone()),Some(owner.clone()));
    assert_eq!(denied.receipt.code,"lease_held");
    f.host.live.get_mut(&session).unwrap().input_lease="terminal".into();
    f.host.live.get_mut(&session).unwrap().binding_native="replaced-thread".into();
    let denied = f.host.handle_command_with_client(f.command("resize-wrong-thread",OP_TERMINAL_RESIZE,serde_json::json!({"session_id":session}),base.clone()),Some(owner.clone()));
    assert_eq!(denied.receipt.code,"stale_revision");
    f.host.live.get_mut(&session).unwrap().binding_native="thread-a".into();
    let original_context=f.host.state.session(&session).unwrap().context_generation;
    f.host.state.session_mut(&session).unwrap().context_generation=original_context.saturating_add(1);
    let denied=f.host.handle_command_with_client(f.command("resize-wrong-context",OP_TERMINAL_RESIZE,serde_json::json!({"session_id":session}),base.clone()),Some(owner.clone()));
    assert_eq!(denied.receipt.code,"stale_revision");
    f.host.state.session_mut(&session).unwrap().context_generation=original_context;
    let denied=f.host.handle_command_with_client(f.command("resize-too-many-cells",OP_TERMINAL_RESIZE,serde_json::json!({"session_id":session}),
        serde_json::json!({"terminal_id":"terminal-projection","renderer_token":"projection-token","cols":512,"rows":256})),Some(owner.clone()));
    assert_eq!(denied.receipt.code,"invalid_argument");
    let snapshot=f.host.live.get_mut(&session).unwrap().hosted.as_mut().unwrap().terminal.snapshot();
    assert_eq!((snapshot.cols,snapshot.rows),(80,24),"denied resize changed real VT dimensions");
    let command=f.command("resize-replay",OP_TERMINAL_RESIZE,serde_json::json!({"session_id":session}),base);
    let ok=f.host.handle_command_with_client(command.clone(),Some(owner));
    assert_eq!(ok.receipt.outcome,"accepted");
    let replay=f.host.handle_command_with_client(command,Some(foreign));
    assert_eq!(replay.receipt.code,"stale_client","durable replay bypassed renderer ownership");
    f.host.live.get_mut(&session).unwrap().e1_fence.set_closing();
    let denied=f.host.handle_command_with_client(f.command("resize-closing",OP_TERMINAL_RESIZE,serde_json::json!({"session_id":session}),
        serde_json::json!({"terminal_id":"terminal-projection","renderer_token":"projection-token","cols":110,"rows":40})),
        Some(ClientContext{client_id:"projection-owner".into(),generation:73,owner_client_id:None,owner_generation:None}));
    assert_eq!(denied.receipt.code,"lease_held");
    f.no_effect();
}

#[cfg(windows)]
#[test]
fn hosted_projection_preserves_cursor_selection_styles_and_redacts_cell_content() {
    use crate::managed_terminal::{PtyCell,PtyColor,PtyCursor,PtySelection,PtySnapshot};
    let snapshot=PtySnapshot {
        text:"private-cell".into(), cursor_visible:true,finished:false,pid:Some(123),cols:1,rows:1,
        cells:vec![PtyCell{text:"private-cell".into(),fg:PtyColor::Rgb{r:1,g:2,b:3},bg:PtyColor::Indexed{index:4},flags:32,underline_color:Some(PtyColor::Named{index:6})}],
        cursor:PtyCursor{line:0,column:0,visible:true,shape:"block".into()},
        selection:Some(PtySelection{start_line:0,start_column:0,end_line:0,end_column:0,is_block:true}),
    };
    let projected=hosted_snapshot_json(snapshot.clone(),"owned-terminal",9,None).unwrap();
    assert_eq!(serde_json::from_value::<PtySnapshot>(projected.clone()).unwrap(),snapshot);
    let mut receipt=CommandReceipt::accepted("redact",OP_TERMINAL_ATTACH,1,"attached");
    receipt.result=serde_json::json!({"terminal_id":"owned-terminal","renderer_token":"private-token","snapshot":projected});
    let durable=sanitized_terminal_receipt(OP_TERMINAL_ATTACH,&receipt);
    let encoded=serde_json::to_string(&durable.result).unwrap();
    assert!(!encoded.contains("private-cell"));
    assert!(!encoded.contains("private-token"));
    assert_eq!(durable.result["snapshot"]["cols"],1);
}

#[cfg(windows)]
#[test]
fn terminal_snapshot_observer_retains_read_access_without_renderer_ownership() {
    let (mut f,session,_) = hosted_projection_fixture();
    {
        let live=f.host.live.get_mut(&session).unwrap();
        live.gui_owner_client_id.clear();
        live.gui_owner_generation=0;
        live.hosted.as_mut().unwrap().renderer_owner=None;
    }
    f.host.attached_clients.insert("metadata-observer".into(),91);
    let observer=ClientContext{client_id:"metadata-observer".into(),generation:91,owner_client_id:None,owner_generation:None};
    let read=f.host.handle_command_with_client(f.command("observer-read",OP_TERMINAL_SNAPSHOT,serde_json::json!({"session_id":session}),
        serde_json::json!({"terminal_id":"terminal-projection"})),Some(observer.clone()));
    assert_eq!(read.receipt.outcome,"accepted");
    let live=f.host.live.get(&session).unwrap();
    assert!(live.gui_owner_client_id.is_empty());
    assert!(live.hosted.as_ref().unwrap().renderer_owner.is_none());
    let resize=f.host.handle_command_with_client(f.command("observer-resize",OP_TERMINAL_RESIZE,serde_json::json!({"session_id":session}),
        serde_json::json!({"terminal_id":"terminal-projection","renderer_token":"projection-token","cols":100,"rows":30})),Some(observer));
    assert_eq!(resize.receipt.code,"stale_client");
    assert!(f.host.live.get(&session).unwrap().hosted.as_ref().unwrap().renderer_owner.is_none());
}

#[cfg(windows)]
#[test]
fn terminal_packed_negotiation_rejects_oversized_legacy_without_rotating_capability() {
    let (mut f,session,owner)=hosted_projection_fixture();
    let resize=f.host.handle_command_with_client(f.command("large-resize",OP_TERMINAL_RESIZE,serde_json::json!({"session_id":session}),
        serde_json::json!({"terminal_id":"terminal-projection","renderer_token":"projection-token","cols":240,"rows":80})),Some(owner.clone()));
    assert_eq!(resize.receipt.outcome,"accepted");
    let old_token=f.host.live.get(&session).unwrap().hosted.as_ref().unwrap().renderer_token.clone();
    for op in [OP_TERMINAL_SNAPSHOT,OP_TERMINAL_ATTACH] {
        let legacy=f.host.handle_command_with_client(f.command(&format!("large-legacy-{op}"),op,serde_json::json!({"session_id":session}),
            serde_json::json!({"terminal_id":"terminal-projection"})),Some(owner.clone()));
        assert_eq!(legacy.receipt.code,"compact_required");
        assert_eq!(legacy.receipt.outcome,"rejected");
        assert_eq!(f.host.live.get(&session).unwrap().hosted.as_ref().unwrap().renderer_token,old_token);
        assert!(legacy.receipt.result.get("cells").is_none(),"legacy rejection presented an empty grid");
    }
    let invalid=f.host.handle_command_with_client(f.command("large-unknown-encoding",OP_TERMINAL_ATTACH,serde_json::json!({"session_id":session}),
        serde_json::json!({"terminal_id":"terminal-projection","cell_encoding":"unknown-v2"})),Some(owner.clone()));
    assert_eq!(invalid.receipt.code,"invalid_argument");
    assert_eq!(f.host.live.get(&session).unwrap().hosted.as_ref().unwrap().renderer_token,old_token);
    let query=f.command("repeated-complete-frame",OP_TERMINAL_SNAPSHOT,serde_json::json!({"session_id":session}),
        serde_json::json!({"terminal_id":"terminal-projection","cell_encoding":"packed-v1"}));
    let first=f.host.handle_command_with_client(query.clone(),Some(owner.clone()));
    let second=f.host.handle_command_with_client(query,Some(owner.clone()));
    for reply in [&first,&second] {
        assert_eq!(reply.receipt.outcome,"accepted");
        let restored=crate::terminal_wire::expand_snapshot(reply.receipt.result.clone()).unwrap();
        let restored:crate::managed_terminal::PtySnapshot=serde_json::from_value(restored).unwrap();
        assert_eq!(restored.cells.len(),240*80);
        assert!(restored.cursor.line<80 && restored.cursor.column<240);
    }
    assert!(second.receipt.result["revision"].as_u64().unwrap()>first.receipt.result["revision"].as_u64().unwrap());
    assert_eq!(f.host.live.get(&session).unwrap().hosted.as_ref().unwrap().renderer_token,old_token);
    assert!(f.host.journal.lookup("repeated-complete-frame").is_none());
    let command=f.command("large-packed-attach",OP_TERMINAL_ATTACH,serde_json::json!({"session_id":session}),
        serde_json::json!({"terminal_id":"terminal-projection","cell_encoding":"packed-v1"}));
    let attach=f.host.handle_command_with_client(command.clone(),Some(owner.clone()));
    assert_eq!(attach.receipt.outcome,"accepted");
    assert!(crate::terminal_wire::expand_snapshot(attach.receipt.result["snapshot"].clone()).is_ok());
    let token=attach.receipt.result["renderer_token"].clone();
    let replay=f.host.handle_command_with_client(command,Some(owner));
    assert_eq!(replay.receipt.outcome,"accepted");
    assert_eq!(replay.receipt.result["renderer_token"],token);
    let stored=f.host.journal.lookup("large-packed-attach").unwrap();
    assert!(!stored.result_json.contains("cell_data"));
    assert!(!stored.result_json.contains("renderer_token"));
    f.no_effect();
}

struct Fixture {
    host: Host,
    native: Receiver<NativeCommand>,
    spawned: Arc<std::sync::Mutex<Vec<Receiver<NativeCommand>>>>,
    bridge_commands: Receiver<BridgeCommand>,
    _bridge_events: Sender<BridgeEvent>,
    _dir: tempfile::TempDir,
}

/// Explicit measurement, never part of the routine suite. Uses only owned
/// synthetic ConPTY processes and the actual host response serialization.
#[cfg(windows)]
#[test]
#[ignore = "run explicitly to measure full terminal snapshot/IPC budgets"]
fn measure_terminal_snapshot_wire_sizes() {
    let mut measurements=Vec::new();
    for (cols,rows) in [(120u16,36u16),(160,50),(240,80)] {
        for dense in [false,true] {
            let (mut f,session,_owner)=hosted_projection_fixture();
            let style=if dense {
                "if(($c%16) -eq 0){$n=($r+[int]($c/16))%32; [void]$b.Append($e+'[0;1;4;38;2;'+($n*7)+';'+($n*3)+';'+($n*5)+';48;5;'+($n+16)+'m')}"
            } else { "" };
            let script=format!("$e=[char]27;$cols={cols};$rows={rows};$b=[Text.StringBuilder]::new();for($r=0;$r -lt $rows;$r++){{[void]$b.Append($e+'['+($r+1)+';1H');for($c=0;$c -lt $cols;$c++){{{style};[void]$b.Append([char](65+(($r+$c)%26)))}}}};[void]$b.Append($e+'[0m'+$e+'[1;1HPROBE_DONE');[Console]::Write($b.ToString());Start-Sleep -Seconds 30");
            let terminal=ManagedTerminal::start(PtySpec{program:"powershell.exe".into(),args:vec!["-NoProfile".into(),"-NonInteractive".into(),"-Command".into(),script],cwd:f.host.home.to_string_lossy().into_owned(),env:vec![],cols,rows}).unwrap();
            f.host.live.get_mut(&session).unwrap().hosted.as_mut().unwrap().terminal=terminal;
            let deadline=Instant::now()+Duration::from_secs(15);
            let snapshot=loop {
                let snapshot=f.host.live.get_mut(&session).unwrap().hosted.as_mut().unwrap().terminal.snapshot();
                if snapshot.text.contains("PROBE_DONE"){break snapshot;}
                assert!(Instant::now()<deadline,"real VT probe did not finish: {cols}x{rows} dense={dense}");
                std::thread::sleep(Duration::from_millis(30));
            };
            assert_eq!(snapshot.cells.len(),cols as usize*rows as usize);
            // Measure legacy and packed from the exact same current VT frame,
            // even when legacy is now too large for production admission.
            let mut legacy=serde_json::to_value(&snapshot).unwrap();
            legacy["terminal_id"]="terminal-projection".into();legacy["revision"]=123.into();
            let packed=hosted_snapshot_json(snapshot.clone(),"terminal-projection",123,Some(crate::terminal_wire::PACKED_V1)).unwrap();
            let restored=crate::terminal_wire::expand_snapshot(packed.clone()).unwrap();
            assert_eq!(serde_json::from_value::<crate::managed_terminal::PtySnapshot>(restored.clone()).unwrap(),snapshot,
                "complete VT roundtrip changed text/styles/cursor/selection at {cols}x{rows} dense={dense}");
            let mut receipt=CommandReceipt::accepted("size-probe",OP_TERMINAL_SNAPSHOT,f.host.seq,"hosted terminal snapshot");
            receipt.result=legacy.clone();
            let app_snapshot=crate::protocol::bound_snapshot(f.host.snapshot(Some(f.host.seq))).unwrap();
            let main_snapshot_bytes=serde_json::to_vec(&app_snapshot).unwrap().len();
            let reply=f.host.reply(receipt,Some(app_snapshot));
            let full_ipc_bytes=serde_json::to_vec(&reply).unwrap().len()+1;
            let mut packed_reply=reply.clone();packed_reply.receipt.result=packed.clone();
            fit_terminal_reply(&mut packed_reply);
            let packed_ipc_bytes=serde_json::to_vec(&packed_reply).unwrap().len()+1;
            assert!(packed_ipc_bytes-1<=crate::protocol::MAX_FRAME_BYTES);
            let mut busy_reply=packed_reply.clone();
            busy_reply.snapshot.as_mut().unwrap().notices=vec!["x".repeat(500*1024)];
            fit_terminal_reply(&mut busy_reply);
            assert_eq!(busy_reply.receipt.outcome,"accepted");
            assert_eq!(busy_reply.receipt.result,packed);
            assert!(serde_json::to_vec(&busy_reply).unwrap().len()<=crate::protocol::MAX_FRAME_BYTES,
                "large ordinary app state broke the complete terminal response");
            let mut styles=std::collections::BTreeSet::new();
            for cell in &snapshot.cells {styles.insert(serde_json::to_string(&(cell.fg.clone(),cell.bg.clone(),cell.flags,cell.underline_color.clone())).unwrap());}
            measurements.push(serde_json::json!({"cols":cols,"rows":rows,"mode":if dense{"dense_highlight"}else{"ordinary"},"snapshot_bytes":serde_json::to_vec(&legacy).unwrap().len(),"ipc_bytes_with_newline":full_ipc_bytes,"main_snapshot_bytes":main_snapshot_bytes,"text_bytes":snapshot.text.len(),"cells":snapshot.cells.len(),"distinct_styles":styles.len(),"ipc_limit":crate::protocol::MAX_FRAME_BYTES,"exceeds_ipc_limit":full_ipc_bytes-1>crate::protocol::MAX_FRAME_BYTES,"packed_snapshot_bytes":serde_json::to_vec(&packed).unwrap().len(),"packed_ipc_bytes_with_newline":packed_ipc_bytes,"restored_complete_snapshot_equal":true,"source_text_sha256":sha256(&snapshot.text),"restored_text_sha256":sha256(restored["text"].as_str().unwrap()),"source_cells_sha256":sha256(&serde_json::to_string(&snapshot.cells).unwrap()),"restored_cells_sha256":sha256(&serde_json::to_string(&serde_json::from_value::<crate::managed_terminal::PtySnapshot>(restored.clone()).unwrap().cells).unwrap()),"restored_cursor":restored["cursor"],"restored_selection":restored["selection"],"busy_main_snapshot_was_omitted":busy_reply.snapshot.is_none()}));
            if let Some(path)=std::env::var_os("FRACTAL_TERMINAL_SIZE_REPORT") {std::fs::write(path,serde_json::to_string_pretty(&measurements).unwrap()).unwrap();}
        }
    }
    let report=serde_json::to_string_pretty(&measurements).unwrap();
    println!("{report}");
    if let Some(path)=std::env::var_os("FRACTAL_TERMINAL_SIZE_REPORT") {std::fs::write(path,report).unwrap();}
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = ipc::canonical_home(&dir.path().join("authority")).unwrap();
        let project = dir.path().join("project-a");
        std::fs::create_dir(&project).unwrap();
        let project = std::fs::canonicalize(project).unwrap();
        let lease = store::claim_home(&home).unwrap();
        let mut state = AppState::default_for(&project);
        let session = state.new_session("codex").unwrap();
        state.host_epoch_last = 7;
        state.clean_shutdown = false;
        store::save(&home, &state).unwrap();
        let journal = crate::journal::Journal::open(&home, false).unwrap();
        let (bridge_tx, bridge_commands) = mpsc::channel();
        let (bridge_events, bridge_rx) = mpsc::channel();
        let server = ipc::start_server(&home, 7).unwrap();
        let observer = work::Observer::start(&home).unwrap();
        let diagnostics = crate::health::Health::new(&home);
        let e1_memory_epoch = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let e1_gate = Arc::new(std::sync::Mutex::new(()));
        let (backend, native) = Backend::test_channel();
        let mut live = LiveSession::new(&home, e1_memory_epoch.clone(), e1_gate.clone());
        live.backend = Some(backend);
        live.backend_started = true;
        live.connected = true;
        live.connection_epoch = 11;
        live.owned_active=Some(1);live.owned_baseline=Some(1);
        live.binding_provider = "codex".into();
        live.binding_policy = "unspecified".into();
        live.binding_cwd = state.project_of_session(&session).unwrap().path.clone();
        let mut lives = HashMap::new();
        lives.insert(session, live);
        let spawned=Arc::new(std::sync::Mutex::new(Vec::new()));
        let factory_receivers=spawned.clone();
        let factory=Arc::new(move |_:PathBuf,_:crate::queue::Sender<NativeEvent>| {
            let (backend,commands)=Backend::test_channel();
            factory_receivers.lock().unwrap().push(commands);
            backend
        });
        Self {
            host: Host {
                backend_factory: factory,
                home,
                memory_owner: String::new(),
                _lease: lease,
                epoch: 7,
                seq: 0,
                state,
                journal,
                diagnostics,
                live: lives,
                warm: HashMap::new(),
                bridge: Bridge { tx: bridge_tx, rx: bridge_rx },
                observer,
                pending_inspect: None,
                admitting_project: None,
                server,
                notices: VecDeque::new(),
                status_line: String::new(),
                process_label: String::new(),
                process_text: String::new(),
                dirty: false,
                last_save: Instant::now(),
                last_work_poll: Instant::now(),
                work_stop: None,
                work_session: None,
                shutdown: false,
                no_clients_since: None,
                closing_since: None,
                recovery_grace: Duration::from_secs(1),
                client: None,
                e1_memory_epoch,
                e1_gate,
                ephemeral_terminal: HashMap::new(),
                bridge_generation: 0,
                provider_auth: HashMap::new(),
                attached_clients: HashMap::new(),
            },
            native,
            spawned,
            bridge_commands,
            _bridge_events: bridge_events,
            _dir: dir,
        }
    }

    fn session(&self) -> String {
        self.host.state.active_session.clone().unwrap()
    }

    fn attached_primary(&mut self) -> String {
        let id = self.session();
        let root = PathBuf::from(&self.host.state.project_of_session(&id).unwrap().path);
        let session = self.host.state.session_mut(&id).unwrap();
        session.native_session_id = Some("thread-a".into());
        session.model = "fixture-model".into();
        session.effort = "low".into();
        let live = self.host.live.get_mut(&id).unwrap();
        live.binding_native = "thread-a".into();
        live.effective_model = "fixture-model".into();
        live.effective_effort = "low".into();
        live.scope_confirmed = true;
        live.scope_kind = ScopeKind::ReadOnly { root };
        id
    }

    fn pending_addressed_return(&mut self) -> (String, String) {
        let id = self.attached_primary();
        let project = self.host.state.project_of_session(&id).unwrap().clone();
        let work_id = "addressed-work".to_string();
        self.host.state.works.push(WorkRecord {
            work_id: work_id.clone(), revision: 1, session_id: id.clone(), project_id: project.id,
            project_root: project.path, mode: MODE_ADDRESSED_RETURN_V1.into(),
            primary_provider: "codex".into(), worker_provider: "dsh".into(), producer: "host".into(),
            native_thread_id: "thread-a".into(), native_connection_id: format!("logical:{id}"),
            return_kind: "existing_thread".into(), goal: "bounded delegated task".into(),
            criteria: "preserve task conditions".into(), delivery_state: "pending".into(),
            result_id: "res-1".into(), notification_id: "ntf-1".into(), attempt_id: "child-attempt".into(),
            stage: "return_deferred".into(), can_stop: true, can_revoke: true,
            ..Default::default()
        });
        self.host.work_session = Some(id.clone());
        (id, work_id)
    }

    fn command(&self, id: &str, op: &str, target: serde_json::Value, payload: serde_json::Value) -> CommandEnvelope {
        CommandEnvelope {
            protocol: PROTOCOL,
            kind: "command".into(),
            request_id: id.into(),
            op: op.into(),
            target,
            payload,
            expected_seq: None,
            expected_epoch: Some(self.host.epoch),
        }
    }

    fn no_effect(&self) {
        assert!(matches!(self.native.try_recv(), Err(TryRecvError::Empty)), "native effect escaped the authority fence");
        assert!(matches!(self.bridge_commands.try_recv(), Err(TryRecvError::Empty)), "control effect escaped the authority fence");
    }

    fn two_works(&mut self) -> (String, String, Arc<AtomicBool>) {
        let old_session = self.session();
        let project_id = self.host.state.active_project.clone().unwrap();
        let old = self.host.state.session_mut(&old_session).unwrap();
        old.mode = MODE_CODEX_DSH_PRIVATE_V1.into();
        old.work_id = Some("work-a".into());
        let current_session = self.host.state.new_session("codex").unwrap();
        let current = self.host.state.session_mut(&current_session).unwrap();
        current.mode = MODE_CODEX_DSH_PRIVATE_V1.into();
        current.work_id = Some("work-b".into());
        current.in_flight = Some("work-work-b".into());
        self.host.state.works.push(WorkRecord {
            work_id: "work-a".into(),
            revision: 1,
            session_id: old_session.clone(),
            project_id: project_id.clone(),
            mode: MODE_CODEX_DSH_PRIVATE_V1.into(),
            attempt_id: "attempt-a".into(),
            terminal_at_ms: Some(1),
            stage: "continuation_terminal".into(),
            ..Default::default()
        });
        self.host.state.works.push(WorkRecord {
            work_id: "work-b".into(),
            revision: 1,
            session_id: current_session.clone(),
            project_id,
            mode: MODE_CODEX_DSH_PRIVATE_V1.into(),
            attempt_id: "attempt-b".into(),
            stage: "worker_running".into(),
            can_stop: true,
            ..Default::default()
        });
        let stop = Arc::new(AtomicBool::new(false));
        self.host.work_stop = Some(stop.clone());
        self.host.work_session = Some(current_session.clone());
        (old_session, current_session, stop)
    }
}

/// Deterministic local E1 memory fixture. It is deliberately not a memory
/// engine: it only proves the published host boundary (typed operations,
/// prepare в†’ admit в†’ write order, visible commit and replay/conflict) without a
/// model, network, user database or real native process.
#[derive(Default)]
struct E1FixtureState {
    prepares: Vec<E1Context>,
    admits: Vec<E1Context>,
    rules: Vec<E1RuleCommand>,
    receipts: HashMap<String, E1RuleReceipt>,
    payloads: HashMap<String, String>,
    current: Option<(E1Revision, E1RuleText)>,
    candidates: Vec<fractal_mem::E1RuleCandidate>,
    candidates_truncated: bool,
    memory_seq: u64,
    deliveries: Vec<(E1Context, fractal_mem::E1DeliveryConfirm)>,
    mark: Option<fractal_mem::E1WithdrawalMark>,
    mark_calls: usize,
    marks_selected: Vec<(E1Context, fractal_mem::E1WithdrawalMark)>,
    marks_staged: Vec<(E1Context, fractal_mem::E1WithdrawalMark)>,
    marks_released: Vec<(E1Context, fractal_mem::E1WithdrawalMark)>,
    marks_confirmed: Vec<(E1Context, fractal_mem::E1WithdrawalMark)>,
    fail_delivery: bool,
}

struct E1FixtureMemory {
    state: Arc<std::sync::Mutex<E1FixtureState>>,
}

fn memory_revision(revision: &E1Revision) -> fractal_mem::E1Revision {
    fractal_mem::E1Revision {
        source_id: revision.source_id.clone(),
        memory_id: revision.memory_id.clone(),
        revision: revision.revision,
    }
}

impl E1Memory for E1FixtureMemory {
    fn e1_rule(&mut self, command: &E1RuleCommand) -> Result<E1RuleReceipt, String> {
        let canonical = serde_json::to_string(&command.change).map_err(|error| error.to_string())?;
        let mut state = self.state.lock().unwrap();
        state.rules.push(command.clone());
        if let Some(previous) = state.receipts.get(&command.event_id) {
            if state.payloads.get(&command.event_id) == Some(&canonical) {
                return Ok(previous.clone());
            }
            return Err("conflict: the same event ID was reused with another payload".into());
        }
        let receipt = match &command.change {
            E1RuleChange::Confirm { rule } => {
                rule.validate()?;
                state.memory_seq += 1;
                let revision = E1Revision {
                    source_id: command.context.owner_id.clone(),
                    memory_id: format!("mem-{}", state.memory_seq),
                    revision: 1,
                };
                state.current = Some((revision.clone(), rule.clone()));
                E1RuleReceipt {
                    event_id: command.event_id.clone(),
                    revision,
                    status: "committed".into(),
                    previous: None,
                }
            }
            E1RuleChange::Correct { target, instruction } => {
                let Some((current, mut text)) = state.current.clone() else {
                    return Err("conflict: corrected rule is not current".into());
                };
                if current.memory_id != target.memory_id || current.revision != target.revision {
                    return Err("conflict: corrected revision is not current".into());
                }
                text.instruction = instruction.clone();
                text.validate()?;
                let revision = E1Revision { revision: target.revision + 1, ..target.clone() };
                state.current = Some((revision.clone(), text));
                E1RuleReceipt {
                    event_id: command.event_id.clone(),
                    revision,
                    status: "committed".into(),
                    previous: Some(target.clone()),
                }
            }
            E1RuleChange::Withdraw { target } => {
                let Some((current, _)) = state.current.clone() else {
                    return Err("conflict: withdrawn rule is not current".into());
                };
                if current.memory_id != target.memory_id || current.revision != target.revision {
                    return Err("conflict: withdrawn revision is not current".into());
                }
                let condition = state.current.as_ref().map(|(_, rule)| rule.condition.clone()).unwrap_or_default();
                state.mark = Some(fractal_mem::E1WithdrawalMark {
                    event_id: command.event_id.clone(),
                    retired: memory_revision(target),
                    withdrawn: memory_revision(target),
                    condition,
                    text: "Прежнее требование к заголовку внутрикомандных сводок отозвано. Форму ответа определяй по текущей задаче.".into(),
                });
                state.current = None;
                E1RuleReceipt {
                    event_id: command.event_id.clone(),
                    revision: target.clone(),
                    status: "withdrawn".into(),
                    previous: Some(target.clone()),
                }
            }
        };
        state.receipts.insert(command.event_id.clone(), receipt.clone());
        state.payloads.insert(command.event_id.clone(), canonical);
        Ok(receipt)
    }

    fn e1_prepare(&mut self, context: &E1Context) -> Option<E1Packet> {
        let mut state = self.state.lock().unwrap();
        state.prepares.push(context.clone());
        let (revision, text) = state.current.clone()?;
        Some(E1Packet {
            packet_id: format!("pkt-{}", revision.revision),
            owner_id: context.owner_id.clone(),
            visibility: context.scope.clone(),
            revisions: vec![revision],
            text: text.render(),
        })
    }

    fn e1_admit(&mut self, context: &E1Context, packet: &E1Packet) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        state.admits.push(context.clone());
        let Some((current, _)) = state.current.clone() else {
            return Err("rule is no longer current".into());
        };
        let Some(revision) = packet.revisions.first() else {
            return Err("packet has no revision".into());
        };
        if current != *revision {
            return Err("packet revision is no longer current".into());
        }
        if packet.owner_id != context.owner_id {
            return Err("packet owner does not match the turn owner".into());
        }
        if packet.visibility != context.scope {
            return Err("packet visibility does not match the turn scope".into());
        }
        if context.native.as_ref().map(|native| native.thread_id.is_empty()).unwrap_or(true) {
            return Err("native thread is not confirmed".into());
        }
        packet.validate()
    }
}

impl E1WithdrawalHooks for E1FixtureMemory {
    fn e1_confirm_delivery(
        &mut self,
        context: &E1Context,
        confirm: &fractal_mem::E1DeliveryConfirm,
    ) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        if state.fail_delivery {
            state.fail_delivery = false;
            return Err("test delivery confirmation failure".into());
        }
        state.deliveries.push((context.clone(), confirm.clone()));
        Ok(())
    }

    fn e1_withdrawal_mark(
        &mut self,
        context: &E1Context,
        repeat_basis: Option<&str>,
    ) -> Result<Option<fractal_mem::E1WithdrawalMark>, String> {
        let mut state = self.state.lock().unwrap();
        state.mark_calls += 1;
        let Some(mark) = state.mark.clone() else { return Ok(None); };
        if !state.deliveries.iter().any(|(_, confirm)| confirm.revisions.contains(&mark.retired)) {
            return Ok(None);
        }
        if repeat_basis.is_some() && state.marks_confirmed.iter().any(|(_, confirmed)| confirmed == &mark) {
            return Ok(Some(mark));
        }
        if repeat_basis.is_none() && state.marks_confirmed.iter().any(|(_, confirmed)| confirmed == &mark) {
            return Ok(None);
        }
        state.marks_selected.push((context.clone(), mark.clone()));
        Ok(Some(mark))
    }

    fn e1_stage_mark(
        &mut self,
        context: &E1Context,
        mark: &fractal_mem::E1WithdrawalMark,
    ) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        if state.mark.as_ref() != Some(mark) {
            return Err("withdrawal mark is not due".into());
        }
        state.marks_staged.push((context.clone(), mark.clone()));
        Ok(())
    }

    fn e1_release_unwritten_mark(
        &mut self,
        context: &E1Context,
        mark: &fractal_mem::E1WithdrawalMark,
    ) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        state.marks_released.push((context.clone(), mark.clone()));
        Ok(())
    }

    fn e1_confirm_mark(
        &mut self,
        context: &E1Context,
        mark: &fractal_mem::E1WithdrawalMark,
    ) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        if state.mark.as_ref() != Some(mark) {
            return Err("withdrawal mark is not due".into());
        }
        if !state.marks_staged.iter().any(|(_, staged)| staged == mark) {
            return Err("withdrawal mark was not staged".into());
        }
        state.marks_confirmed.push((context.clone(), mark.clone()));
        state.mark = None;
        Ok(())
    }
}

impl Fixture {
    fn install_e1_memory(&mut self, session: &str) -> Arc<std::sync::Mutex<E1FixtureState>> {
        let state = Arc::new(std::sync::Mutex::new(E1FixtureState::default()));
        let live = self.host.live.get_mut(session).unwrap();
        live.e1_fixture = Some(Box::new(E1FixtureMemory { state: state.clone() }));
        live.e1_withdrawal_fixture = Some(Box::new(E1FixtureMemory { state: state.clone() }));
        live.e1_candidate_fixture = Some(Box::new(E1FixtureMemory { state: state.clone() }));
        state
    }

    fn ready_codex(&mut self, session: &str) {
        let live = self.host.live.get_mut(session).unwrap();
        live.connected = true;
        if !live.catalog.models.iter().any(|model| model.id == "fixture-model") {
            live.catalog.models.push(crate::model::ModelChoice {
                id: "fixture-model".into(),
                label: "Fixture".into(),
                detail: String::new(),
                efforts: vec![crate::model::Choice {
                    id: "low".into(), label: "low".into(), detail: String::new(),
                }],
                default_effort: "low".into(),
            });
        }
        live.effective_model = "fixture-model".into();
        live.effective_effort = "low".into();
    }

    fn finish_turn(&mut self, session: &str) {
        let attempt = self
            .host
            .state
            .session(session)
            .unwrap()
            .in_flight
            .clone()
            .expect("turn in flight");
        self.host.apply_native(
            session,
            NativeEvent::TurnStarted {
                turn_id: format!("native-{attempt}"),
                attempt_id: attempt.clone(),
            },
        );
        self.host.apply_native(
            session,
            NativeEvent::NativeTerminal {
                attempt_id: attempt.clone(),
                status: "completed".into(),
                native_turn_id: Some(format!("native-{attempt}")),
            },
        );
    }

    fn next_prompt(&mut self) -> String {
        match self.native.try_recv().expect("native prompt") {
            NativeCommand::Prompt { text, .. } => text,
            NativeCommand::PromptInput { text, memo: Some(memo), mark: Some(mark), .. } =>
                format!("{}\n\n{}\n\n{}", memo.text, mark.text, text),
            NativeCommand::PromptInput { text, memo: Some(memo), mark: None, .. } => format!("{}\n\n{}", memo.text, text),
            NativeCommand::PromptInput { text, memo: None, mark: Some(mark), .. } => format!("{}\n\n{}", mark.text, text),
            NativeCommand::PromptInput { text, memo: None, mark: None, .. } => text,
            NativeCommand::PromptWithMemo { text, memo, mark: Some(mark), .. } =>
                format!("{}\n\n{}\n\n{}", memo.text, mark.text, text),
            NativeCommand::PromptWithMemo { text, memo, mark: None, .. } => format!("{}\n\n{}", memo.text, text),
            NativeCommand::PromptWithMark { text, mark, .. } => format!("{}\n\n{}", mark.text, text),
            other => panic!("expected prompt, got {other:?}"),
        }
    }

    fn rule_request(&self, id: &str, session: &str, payload: serde_json::Value) -> CommandEnvelope {
        self.command(
            id,
            OP_MEMORY_RULE,
            serde_json::json!({ "session_id": session }),
            payload,
        )
    }
}

fn confirm_rule(instruction: &str) -> serde_json::Value {
    serde_json::json!({
        "user_text": "Подтверждаю правило",
        "change": {
            "kind": "confirm",
            "rule": {
                "instruction": instruction,
                "condition": "во внутрикомандной сводке",
                "exceptions": [
                    "для учебного разбора оставляй шаги",
                    "для писем клиенту сохраняй тон черновика"
                ]
            }
        }
    })
}

static OBSERVE_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

impl E1CandidateHooks for E1FixtureMemory {
    fn e1_rule_candidates(
        &mut self,
        _context: &E1Context,
        content: Option<&str>,
    ) -> Result<fractal_mem::E1RuleCandidates, String> {
        let state = self.state.lock().unwrap();
        if state.candidates_truncated {
            return Ok(fractal_mem::E1RuleCandidates {
                complete: false,
                rules: Vec::new(),
                withdraw_match: fractal_mem::E1WithdrawMatch::Truncated,
            });
        }
        let rules = state.candidates.clone();
        let withdraw_match = match content.filter(|text| !text.trim().is_empty()) {
            None => fractal_mem::E1WithdrawMatch::None,
            Some(content) => {
                let matching: Vec<_> = rules.iter()
                    .filter(|rule| rule.instruction.contains(content) || rule.condition.contains(content))
                    .map(|rule| rule.revision.clone())
                    .collect();
                match matching.as_slice() {
                    [] => fractal_mem::E1WithdrawMatch::None,
                    [revision] => fractal_mem::E1WithdrawMatch::Unique(revision.clone()),
                    _ => fractal_mem::E1WithdrawMatch::Ambiguous,
                }
            }
        };
        Ok(fractal_mem::E1RuleCandidates { complete: true, rules, withdraw_match })
    }
}

struct ObserveEnvGuard(Option<std::ffi::OsString>);

impl Drop for ObserveEnvGuard {
    fn drop(&mut self) {
        unsafe {
            match self.0.take() {
                Some(value) => std::env::set_var(crate::handoff::E1_OBSERVE_ENV, value),
                None => std::env::remove_var(crate::handoff::E1_OBSERVE_ENV),
            }
        }
    }
}

const R1: &str = "Сначала строка «Итог», затем короткие пункты.";
const R2: &str = "Сначала строка «Риски», затем короткие пункты.";

#[test]
fn e1_last_sent_keeps_exact_send_facts_separate_from_selection_and_effective() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    let reply = f.host.handle_command(f.command(
        "sent-facts",
        OP_CHAT_SEND,
        serde_json::json!({ "session_id": session }),
        send_payload("синтетический ход"),
    ));
    assert_eq!(reply.receipt.outcome, "accepted", "{}", reply.receipt.message);
    let attempt = f.host.state.session(&session).unwrap().in_flight.clone().unwrap();
    let _ = f.next_prompt();

    let sent = f.host.state.session(&session).unwrap().last_sent.clone().expect("queued send facts");
    assert_eq!(sent.attempt_id, attempt);
    assert_eq!(sent.stage, "queued");
    assert_eq!(sent.model, "fixture-model");
    assert_eq!(sent.effort, "low");
    assert_eq!(sent.native_thread_id, "thread-a");
    assert_eq!(sent.connection_id, format!("{session}/11"));
    assert!(PathBuf::from(&sent.cwd).is_absolute(), "exact cwd is persisted");
    assert!(sent.native_turn_id.is_empty());

    f.host.apply_native(&session, NativeEvent::Status("Ход отправлен".into()));
    assert_eq!(f.host.state.session(&session).unwrap().last_sent.as_ref().unwrap().stage, "written");

    let native_turn = format!("native-{attempt}");
    f.host.apply_native(&session, NativeEvent::TurnStarted {
        turn_id: native_turn.clone(),
        attempt_id: attempt.clone(),
    });
    let accepted = f.host.state.session(&session).unwrap().last_sent.clone().unwrap();
    assert_eq!(accepted.stage, "accepted");
    assert_eq!(accepted.native_turn_id, native_turn);

    f.host.apply_native(&session, NativeEvent::NativeTerminal {
        attempt_id: attempt,
        status: "completed".into(),
        native_turn_id: Some(native_turn),
    });
    assert_eq!(f.host.state.session(&session).unwrap().last_sent.as_ref().unwrap().stage, "terminal");
}

#[test]
fn e1_native_turn_response_confirms_delivery_then_one_withdrawal_mark() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    let state = f.install_e1_memory(&session);
    assert_eq!(
        f.host.handle_command(f.rule_request("e1-mark-confirm", &session, confirm_rule(R1))).receipt.outcome,
        "accepted"
    );
    assert_eq!(
        f.host.handle_command(f.command(
            "e1-mark-first-send",
            OP_CHAT_SEND,
            serde_json::json!({ "session_id": session }),
            send_payload("первая задача"),
        )).receipt.outcome,
        "accepted"
    );
    let first_attempt = f.host.state.session(&session).unwrap().in_flight.clone().unwrap();
    let first_prompt = f.next_prompt();
    assert!(first_prompt.contains("Условие: во внутрикомандной сводке"), "{first_prompt}");
    f.host.apply_native(&session, NativeEvent::TurnStarted {
        turn_id: "native-first".into(),
        attempt_id: first_attempt.clone(),
    });
    assert!(state.lock().unwrap().deliveries.is_empty(), "generic TurnStarted is not an exact ACK");
    let delivery = f.host.live.get(&session).unwrap().e1_delivery.clone().expect("admitted delivery");
    let memo = crate::handoff::E1Admission::from_packet(
        &delivery.attempt_id,
        "test-origin",
        &delivery.packet,
        7,
        1,
        1,
        0,
    );
    f.host.apply_native(&session, NativeEvent::TurnAccepted {
        turn_id: "native-first".into(),
        attempt_id: first_attempt.clone(),
        components: Some(crate::backend::TurnComponents {
            memo: Some(memo),
            mark: None,
            thread_id: "thread-a".into(),
            input_sha256: "test-input-sha".into(),
            input_bytes: 42,
        }),
    });
    {
        let guard = state.lock().unwrap();
        assert_eq!(guard.deliveries.len(), 1, "matched turn/start response is the delivery fact");
        assert_eq!(guard.deliveries[0].1.turn_id, "native-first");
        assert_eq!(guard.deliveries[0].0.turn.session_id, session);
        assert_eq!(guard.deliveries[0].0.turn.attempt_id, first_attempt);
        assert_eq!(guard.deliveries[0].0.native.as_ref().unwrap().thread_id, "thread-a");
        assert_eq!(guard.deliveries[0].0.native.as_ref().unwrap().turn_id.as_deref(), Some("native-first"));
    }
    f.host.apply_native(&session, NativeEvent::NativeTerminal {
        attempt_id: first_attempt,
        status: "completed".into(),
        native_turn_id: Some("native-first".into()),
    });

    let target = state.lock().unwrap().current.as_ref().unwrap().0.clone();
    let withdrawn = f.host.handle_command(f.rule_request(
        "e1-mark-withdraw",
        &session,
        serde_json::json!({
            "user_text": "Отзываю правило",
            "change": {"kind": "withdraw", "target": target},
        }),
    ));
    assert_eq!(withdrawn.receipt.outcome, "accepted", "{}", withdrawn.receipt.message);

    let next = f.host.handle_command(f.command(
        "e1-mark-next-send",
        OP_CHAT_SEND,
        serde_json::json!({ "session_id": session }),
        send_payload("следующая обычная задача"),
    ));
    assert_eq!(next.receipt.outcome, "accepted", "{}", next.receipt.message);
    let attempt = f.host.state.session(&session).unwrap().in_flight.clone().unwrap();
    let prompt = f.next_prompt();
    assert!(prompt.contains("Прежнее требование к заголовку внутрикомандных сводок отозвано."), "{prompt}");
    assert!(prompt.ends_with("следующая обычная задача"), "{prompt}");
    assert_eq!(state.lock().unwrap().marks_staged.len(), 1, "mark is staged before the actor write");
    let visible = f.host.state.session(&session).unwrap().messages.iter()
        .find(|message| message.id == format!("user-{attempt}")).unwrap().body.clone();
    assert_eq!(visible, "следующая обычная задача", "the visible user reply remains original");
    f.host.apply_native(&session, NativeEvent::TurnStarted {
        turn_id: "native-mark".into(),
        attempt_id: attempt.clone(),
    });
    assert!(state.lock().unwrap().marks_confirmed.is_empty(), "generic TurnStarted does not confirm the mark");
    let actual_mark = state.lock().unwrap().mark.clone().expect("staged mark");
    f.host.apply_native(&session, NativeEvent::TurnAccepted {
        turn_id: "native-mark".into(),
        attempt_id: attempt,
        components: Some(crate::backend::TurnComponents {
            memo: None,
            mark: Some(actual_mark),
            thread_id: "thread-a".into(),
            input_sha256: "test-input-sha".into(),
            input_bytes: 42,
        }),
    });
    let guard = state.lock().unwrap();
    assert_eq!(guard.marks_confirmed.len(), 1, "the matched turn/start response confirms the mark");
    assert!(guard.mark.is_none(), "confirmed mark is not issued again");
    assert_eq!(guard.marks_confirmed[0].1.retired, memory_revision(&target));
}

#[test]
fn e1_ack_without_actual_memo_does_not_confirm_the_admitted_packet() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    let state = f.install_e1_memory(&session);
    assert_eq!(
        f.host.handle_command(f.rule_request("e1-fence-confirm", &session, confirm_rule(R1))).receipt.outcome,
        "accepted"
    );
    assert_eq!(
        f.host.handle_command(f.command("e1-fence-send", OP_CHAT_SEND, serde_json::json!({"session_id":session}), send_payload("задача с памяткой"))).receipt.outcome,
        "accepted"
    );
    let attempt = f.host.state.session(&session).unwrap().in_flight.clone().unwrap();
    let _ = f.next_prompt();
    f.host.apply_native(&session, NativeEvent::TurnStarted { turn_id:"native-fence".into(), attempt_id:attempt.clone() });
    f.host.apply_native(&session, NativeEvent::TurnAccepted {
        turn_id:"native-fence".into(), attempt_id:attempt,
        components: Some(crate::backend::TurnComponents {
            memo: None, mark: None, thread_id:"thread-a".into(), input_sha256:"actual-without-memo".into(), input_bytes:10,
        }),
    });
    assert!(state.lock().unwrap().deliveries.is_empty(), "absent actual memo is not delivery");
    assert!(f.host.live.get(&session).unwrap().e1_delivery.is_none(), "pending delivery is cleared after exact ACK");
}

#[test]
fn e1_unknown_mark_outcome_does_not_reissue_the_same_mark() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    let state = f.install_e1_memory(&session);
    assert_eq!(
        f.host.handle_command(f.rule_request("e1-unknown-confirm", &session, confirm_rule(R1))).receipt.outcome,
        "accepted"
    );
    assert_eq!(
        f.host.handle_command(f.command("e1-unknown-first", OP_CHAT_SEND, serde_json::json!({"session_id":session}), send_payload("первая задача"))).receipt.outcome,
        "accepted"
    );
    let first = f.host.state.session(&session).unwrap().in_flight.clone().unwrap();
    let _ = f.next_prompt();
    f.host.apply_native(&session, NativeEvent::TurnStarted { turn_id:"native-first".into(), attempt_id:first.clone() });
    let delivery = f.host.live.get(&session).unwrap().e1_delivery.clone().expect("admitted delivery");
    let memo = crate::handoff::E1Admission::from_packet(
        &delivery.attempt_id, "test-origin", &delivery.packet, 7, 1, 1, 0,
    );
    f.host.apply_native(&session, NativeEvent::TurnAccepted {
        turn_id:"native-first".into(), attempt_id:first.clone(),
        components: Some(crate::backend::TurnComponents { memo:Some(memo), mark:None, thread_id:"thread-a".into(), input_sha256:"test-input-sha".into(), input_bytes:42 }),
    });
    f.host.apply_native(&session, NativeEvent::NativeTerminal { attempt_id:first, status:"completed".into(), native_turn_id:Some("native-first".into()) });
    let target = state.lock().unwrap().current.as_ref().unwrap().0.clone();
    let calls_before = state.lock().unwrap().mark_calls;
    assert_eq!(
        f.host.handle_command(f.rule_request("e1-unknown-withdraw", &session, serde_json::json!({
            "user_text":"Отзываю", "change":{"kind":"withdraw","target":target}
        }))).receipt.outcome,
        "accepted"
    );
    assert_eq!(
        f.host.handle_command(f.command("e1-unknown-mark", OP_CHAT_SEND, serde_json::json!({"session_id":session}), send_payload("задача с отметкой"))).receipt.outcome,
        "accepted"
    );
    let marked_attempt = f.host.state.session(&session).unwrap().in_flight.clone().unwrap();
    let marked_prompt = f.next_prompt();
    assert!(marked_prompt.contains("Прежнее требование к заголовку внутрикомандных сводок отозвано."), "{marked_prompt}");
    f.host.apply_native(&session, NativeEvent::TurnAccepted {
        turn_id: "native-mark-unknown".into(), attempt_id: marked_attempt.clone(), components: None,
    });
    assert!(f.host.live.get(&session).unwrap().e1_mark.is_some(), "None components is unknown, not omission");
    assert!(state.lock().unwrap().marks_released.is_empty(), "unknown ACK must not release the staged mark");
    f.host.apply_native(&session, NativeEvent::NativeTerminal { attempt_id:marked_attempt, status:"unknown".into(), native_turn_id:None });
    let calls = state.lock().unwrap().mark_calls;
    assert_eq!(calls, calls_before + 1);
    assert_eq!(
        f.host.handle_command(f.command("e1-unknown-next", OP_CHAT_SEND, serde_json::json!({"session_id":session}), send_payload("следующая задача"))).receipt.outcome,
        "accepted"
    );
    let next_prompt = f.next_prompt();
    assert!(!next_prompt.contains("Прежнее требование к заголовку внутрикомандных сводок отозвано."), "{next_prompt}");
    assert_eq!(state.lock().unwrap().mark_calls, calls, "unknown outcome must not select the same mark again");
    assert!(state.lock().unwrap().mark.is_some(), "unconfirmed mark remains a fact/boundary, not a reissue");
}

#[test]
fn e1_mark_confirmation_survives_delivery_confirmation_error() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    let state = f.install_e1_memory(&session);
    assert_eq!(
        f.host.handle_command(f.rule_request("e1-independence-confirm", &session, confirm_rule(R1))).receipt.outcome,
        "accepted"
    );
    assert_eq!(
        f.host.handle_command(f.command("e1-independence-first", OP_CHAT_SEND, serde_json::json!({"session_id":session}), send_payload("первая задача"))).receipt.outcome,
        "accepted"
    );
    let first = f.host.state.session(&session).unwrap().in_flight.clone().unwrap();
    let _ = f.next_prompt();
    f.host.apply_native(&session, NativeEvent::TurnStarted { turn_id:"native-first".into(), attempt_id:first.clone() });
    let delivery = f.host.live.get(&session).unwrap().e1_delivery.clone().expect("admitted delivery");
    let memo = crate::handoff::E1Admission::from_packet(
        &delivery.attempt_id, "test-origin", &delivery.packet, 7, 1, 1, 0,
    );
    f.host.apply_native(&session, NativeEvent::TurnAccepted {
        turn_id:"native-first".into(), attempt_id:first.clone(),
        components: Some(crate::backend::TurnComponents { memo:Some(memo), mark:None, thread_id:"thread-a".into(), input_sha256:"first".into(), input_bytes:10 }),
    });
    f.host.apply_native(&session, NativeEvent::NativeTerminal { attempt_id:first, status:"completed".into(), native_turn_id:Some("native-first".into()) });
    let retired = state.lock().unwrap().current.as_ref().unwrap().0.clone();
    let mark = fractal_mem::E1WithdrawalMark {
        event_id: "independence/withdraw".into(),
        retired: memory_revision(&retired),
        withdrawn: memory_revision(&retired),
        condition: "independent".into(),
        text: "withdrawal mark".into(),
    };
    {
        let mut guard = state.lock().unwrap();
        guard.current = Some((
            E1Revision { source_id: "local:test".into(), memory_id: "mem-2".into(), revision: 1 },
            E1RuleText {
                instruction: "independent rule".into(),
                condition: "independent".into(),
                exceptions: Vec::new(),
            },
        ));
        guard.mark = Some(mark.clone());
        guard.fail_delivery = true;
    }
    assert_eq!(
        f.host.handle_command(f.command("e1-independence-next", OP_CHAT_SEND, serde_json::json!({"session_id":session}), send_payload("следующая задача"))).receipt.outcome,
        "accepted"
    );
    let attempt = f.host.state.session(&session).unwrap().in_flight.clone().unwrap();
    let prompt = f.next_prompt();
    assert!(prompt.contains("independent rule"), "{prompt}");
    assert!(prompt.contains("withdrawal mark"), "{prompt}");
    let delivery = f.host.live.get(&session).unwrap().e1_delivery.clone().expect("admitted delivery");
    let memo = crate::handoff::E1Admission::from_packet(
        &delivery.attempt_id, "test-origin", &delivery.packet, 7, 1, 1, 0,
    );
    f.host.apply_native(&session, NativeEvent::TurnStarted { turn_id:"native-next".into(), attempt_id:attempt.clone() });
    f.host.apply_native(&session, NativeEvent::TurnAccepted {
        turn_id:"native-next".into(), attempt_id:attempt,
        components: Some(crate::backend::TurnComponents { memo:Some(memo), mark:Some(mark), thread_id:"thread-a".into(), input_sha256:"next".into(), input_bytes:20 }),
    });
    let guard = state.lock().unwrap();
    assert!(guard.deliveries.iter().all(|(_, confirm)| confirm.turn_id != "native-next"), "delivery confirmation failed");
    assert_eq!(guard.marks_confirmed.len(), 1, "independent confirmed mark survives memo failure");
    drop(guard);
    assert!(f.host.live.get(&session).unwrap().e1_mark.is_none(), "confirmed mark is cleared");
}

#[test]
fn e1_actual_mark_from_another_thread_is_not_confirmed() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    let state = f.install_e1_memory(&session);
    let revision = fractal_mem::E1Revision {
        source_id: "local:test".into(),
        memory_id: "mem-1".into(),
        revision: 1,
    };
    let mark = fractal_mem::E1WithdrawalMark {
        event_id: "origin/withdraw".into(),
        retired: revision.clone(),
        withdrawn: revision,
        condition: "condition".into(),
        text: "mark text".into(),
    };
    let context = E1Context {
        turn: E1TurnIdentity {
            session_id: session.clone(),
            attempt_id: "attempt-1".into(),
            origin_id: "origin".into(),
            owner_epoch: f.host.epoch,
            client_generation: 1,
            context_generation: 0,
        },
        owner_id: "local:test".into(),
        cwd: f.host.home.clone(),
        scope: E1Scope::NoProject,
        native: Some(E1NativeBinding {
            adapter: "codex".into(),
            connection_id: "connection".into(),
            thread_id: "thread-a".into(),
            turn_id: None,
        }),
    };
    f.host.live.get_mut(&session).unwrap().e1_mark = Some(E1Mark {
        attempt_id: "attempt-1".into(),
        context,
        mark: mark.clone(),
    });
    let components = crate::backend::TurnComponents {
        memo: None,
        mark: Some(mark),
        thread_id: "thread-b".into(),
        input_sha256: "other-thread".into(),
        input_bytes: 10,
    };
    f.host.confirm_e1_native_acceptance(&session, "attempt-1", "native-other", Some(&components));
    assert!(f.host.live.get(&session).unwrap().e1_mark.is_some(), "wrong-thread mark remains pending");
    assert!(state.lock().unwrap().marks_confirmed.is_empty(), "wrong-thread mark is not confirmed");
}

#[test]
fn e1_missing_thread_unwritten_releases_the_staged_mark() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    let state = f.install_e1_memory(&session);
    let revision = fractal_mem::E1Revision {
        source_id: "local:test".into(),
        memory_id: "mem-1".into(),
        revision: 1,
    };
    let mark = fractal_mem::E1WithdrawalMark {
        event_id: "origin/withdraw".into(),
        retired: revision.clone(),
        withdrawn: revision,
        condition: "condition".into(),
        text: "mark text".into(),
    };
    let context = E1Context {
        turn: E1TurnIdentity {
            session_id: session.clone(),
            attempt_id: "attempt-1".into(),
            origin_id: "origin".into(),
            owner_epoch: f.host.epoch,
            client_generation: 1,
            context_generation: 0,
        },
        owner_id: "local:test".into(),
        cwd: f.host.home.clone(),
        scope: E1Scope::NoProject,
        native: Some(E1NativeBinding {
            adapter: "codex".into(),
            connection_id: "connection".into(),
            thread_id: "thread-a".into(),
            turn_id: None,
        }),
    };
    f.host.live.get_mut(&session).unwrap().e1_mark = Some(E1Mark {
        attempt_id: "attempt-1".into(),
        context,
        mark: mark.clone(),
    });
    f.host.apply_native(&session, NativeEvent::TurnUnwritten {
        attempt_id: "attempt-1".into(),
        reason: "no native thread before turn/start".into(),
        memo_packet_id: None,
        mark_event_id: Some(mark.event_id),
    });
    assert_eq!(state.lock().unwrap().marks_released.len(), 1);
    assert!(f.host.live.get(&session).unwrap().e1_mark.is_none());
}

#[test]
fn e1_ack_without_actual_mark_releases_the_staged_mark() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    let state = f.install_e1_memory(&session);
    assert_eq!(
        f.host.handle_command(f.rule_request("e1-release-confirm", &session, confirm_rule(R1))).receipt.outcome,
        "accepted"
    );
    assert_eq!(
        f.host.handle_command(f.command("e1-release-first", OP_CHAT_SEND, serde_json::json!({"session_id":session}), send_payload("первая задача"))).receipt.outcome,
        "accepted"
    );
    let first = f.host.state.session(&session).unwrap().in_flight.clone().unwrap();
    let _ = f.next_prompt();
    f.host.apply_native(&session, NativeEvent::TurnStarted { turn_id:"native-first".into(), attempt_id:first.clone() });
    let delivery = f.host.live.get(&session).unwrap().e1_delivery.clone().expect("admitted delivery");
    let memo = crate::handoff::E1Admission::from_packet(
        &delivery.attempt_id, "test-origin", &delivery.packet, 7, 1, 1, 0,
    );
    f.host.apply_native(&session, NativeEvent::TurnAccepted {
        turn_id:"native-first".into(), attempt_id:first.clone(),
        components: Some(crate::backend::TurnComponents { memo:Some(memo), mark:None, thread_id:"thread-a".into(), input_sha256:"first".into(), input_bytes:10 }),
    });
    f.host.apply_native(&session, NativeEvent::NativeTerminal { attempt_id:first, status:"completed".into(), native_turn_id:Some("native-first".into()) });
    let target = state.lock().unwrap().current.as_ref().unwrap().0.clone();
    assert_eq!(
        f.host.handle_command(f.rule_request("e1-release-withdraw", &session, serde_json::json!({
            "user_text":"Отзываю", "change":{"kind":"withdraw","target":target}
        }))).receipt.outcome,
        "accepted"
    );
    assert_eq!(
        f.host.handle_command(f.command("e1-release-mark", OP_CHAT_SEND, serde_json::json!({"session_id":session}), send_payload("задача с отметкой"))).receipt.outcome,
        "accepted"
    );
    let attempt = f.host.state.session(&session).unwrap().in_flight.clone().unwrap();
    let _ = f.next_prompt();
    f.host.apply_native(&session, NativeEvent::TurnStarted { turn_id:"native-mark".into(), attempt_id:attempt.clone() });
    f.host.apply_native(&session, NativeEvent::TurnAccepted {
        turn_id:"native-mark".into(), attempt_id:attempt,
        components: Some(crate::backend::TurnComponents { memo:None, mark:None, thread_id:"thread-a".into(), input_sha256:"without-mark".into(), input_bytes:12 }),
    });
    let guard = state.lock().unwrap();
    assert_eq!(guard.marks_released.len(), 1, "definite omission releases the staged mark");
    assert!(guard.marks_confirmed.is_empty());
    assert!(f.host.live.get(&session).unwrap().e1_mark.is_none());
}

#[test]
fn provider_status_is_read_only_and_distinguishes_live_from_cached_auth() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    let (identity_exe, identity_profile) = crate::backend::provider_status_identity("codex");
    let live = f.host.live.get_mut(&session).unwrap();
    live.native_epoch = 11;
    live.binding_executable = identity_exe;
    live.binding_profile = identity_profile;
    f.host.apply_native(&session, NativeEvent::ProviderAccount {
        provider: "codex".into(),
        auth: "ok".into(),
        reason: None,
        source: "native-account-read".into(),
        observed_at: 1234,
        connection_epoch: 11,
    });
    let reply = f.host.handle_command(f.command(
        "provider-live",
        OP_PROVIDER_STATUS,
        serde_json::Value::Null,
        serde_json::Value::Null,
    ));
    assert_eq!(reply.receipt.outcome, "accepted");
    f.no_effect();
    let statuses: Vec<ProviderStatus> = serde_json::from_value(reply.receipt.result.clone()).unwrap();
    assert_eq!(statuses.len(), 3);
    let codex = statuses.iter().find(|status| status.id == "codex").unwrap();
    assert_eq!(codex.label, "Codex");
    assert_eq!(codex.auth, "ok");
    assert!(codex.live);
    assert_eq!(codex.source, "native-account-read");
    assert_eq!(codex.observed_at, Some(1234));
    assert!(codex.executable.as_deref().is_some_and(|path| !path.is_empty()));
    assert!(statuses.iter().all(|status| matches!(status.auth.as_str(), "ok" | "login_required" | "unknown")));
    let wire = reply.receipt.result.to_string();
    assert!(!wire.contains("email") && !wire.contains("accessToken") && !wire.contains("secret"));

    f.host.live.get_mut(&session).unwrap().native_epoch = 12;
    let cached = f.host.handle_command(f.command(
        "provider-cached",
        OP_PROVIDER_STATUS,
        serde_json::Value::Null,
        serde_json::Value::Null,
    ));
    let statuses: Vec<ProviderStatus> = serde_json::from_value(cached.receipt.result).unwrap();
    let codex = statuses.iter().find(|status| status.id == "codex").unwrap();
    assert_eq!(codex.auth, "ok");
    assert!(!codex.live);
    assert_eq!(codex.source, "native-account-cache");

    // A re-created actor starts its local epoch at 1 again. That must not make
    // an observation from the previous actor live before its own account/read.
    f.host.live.get_mut(&session).unwrap().native_epoch = 1;
    f.host.apply_native(&session, NativeEvent::ProviderAccount {
        provider: "codex".into(),
        auth: "ok".into(),
        reason: None,
        source: "native-account-read".into(),
        observed_at: 2000,
        connection_epoch: 1,
    });
    f.host.drop_backend(&session);
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.connected = true;
        live.native_epoch = 1;
        live.binding_executable = crate::backend::provider_status_identity("codex").0;
        live.binding_profile = crate::backend::provider_status_identity("codex").1;
        let (backend, _commands) = Backend::test_channel();
        live.backend = Some(backend);
    }
    let before = f.host.handle_command(f.command(
        "provider-recreated-before-account",
        OP_PROVIDER_STATUS,
        serde_json::Value::Null,
        serde_json::Value::Null,
    ));
    let statuses: Vec<ProviderStatus> = serde_json::from_value(before.receipt.result).unwrap();
    let codex = statuses.iter().find(|status| status.id == "codex").unwrap();
    assert_eq!(codex.auth, "ok", "last-known cache remains readable");
    assert!(!codex.live, "old epoch 1 must not become live in a re-created actor");
    assert_eq!(codex.source, "native-account-cache");

    f.host.apply_native(&session, NativeEvent::ProviderAccount {
        provider: "codex".into(),
        auth: "login_required".into(),
        reason: Some("native account read: OpenAI login required".into()),
        source: "native-account-read".into(),
        observed_at: 3000,
        connection_epoch: 1,
    });
    let after = f.host.handle_command(f.command(
        "provider-recreated-after-account",
        OP_PROVIDER_STATUS,
        serde_json::Value::Null,
        serde_json::Value::Null,
    ));
    let statuses: Vec<ProviderStatus> = serde_json::from_value(after.receipt.result).unwrap();
    let codex = statuses.iter().find(|status| status.id == "codex").unwrap();
    assert_eq!(codex.auth, "login_required");
    assert!(codex.live, "exact account/read of the new actor is live");
    assert_eq!(codex.source, "native-account-read");
    assert_eq!(codex.observed_at, Some(3000));
}

#[test]
fn native_bridge_endpoint_and_input_generation_are_host_owned() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.socket_endpoint = "unix://C:/fixture/upstream.sock".into();
        live.bridge_endpoint = "unix://C:/fixture/bridge.sock".into();
    }
    assert!(f.host.apply_native_bridge_event(&session, NativeBridgeEvent::Attached {
        connection_seq: 7,
        session_id: session.clone(),
    }));
    {
        let live = f.host.live.get(&session).unwrap();
        assert!(live.bridge_active);
        assert_eq!(live.bridge_peer_generation, 1);
        assert_eq!(live.input_generation, 1);
    }
    let terminal = f.host.handle_command(f.command(
        "bridge-terminal",
        OP_TERMINAL_LEASE,
        serde_json::json!({"session_id": session}),
        serde_json::json!({
            "owner": "terminal",
            "endpoint": "unix://C:/fixture/bridge.sock",
            "thread_id": "thread-a",
        }),
    ));
    assert_eq!(terminal.receipt.outcome, "accepted", "{}", terminal.receipt.message);
    assert_eq!(terminal.receipt.result["endpoint"], "unix://C:/fixture/bridge.sock");
    assert_eq!(terminal.receipt.result["input_generation"], 2);
    let back = f.host.handle_command(f.command(
        "bridge-back",
        OP_TERMINAL_LEASE,
        serde_json::json!({"session_id": session}),
        serde_json::json!({
            "owner": "gui",
            "endpoint": "unix://C:/fixture/bridge.sock",
        }),
    ));
    assert_eq!(back.receipt.result["input_generation"], 3);
    let view = f.host.handle_command(f.command(
        "bridge-view",
        OP_SESSION_INSPECT,
        serde_json::json!({"session_id": session}),
        serde_json::Value::Null,
    ));
    assert_eq!(view.receipt.result["terminal"]["input_generation"], 3);
    assert_eq!(view.receipt.result["terminal"]["peer_generation"], 1);
    assert_eq!(view.receipt.result["terminal"]["connection_seq"], 7);
    assert_eq!(view.receipt.result["terminal"]["lease"], "gui");
    assert_eq!(view.receipt.result["terminal"]["peer_connected"], true);
    assert!(view.receipt.result["terminal"]["lease_token"].as_str().unwrap().ends_with(":3"));
    f.host.apply_native_bridge_event(&session, NativeBridgeEvent::Closed {
        connection_seq: 7,
        session_id: session.clone(),
        reason: "test close".into(),
    });
    assert!(!f.host.live.get(&session).unwrap().bridge_active);
}

#[cfg(windows)]
#[test]
fn hosted_spec_sets_term_and_uses_remote_before_materialized_resume() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    {
        let state = f.host.state.session_mut(&session).unwrap();
        state.native_session_id = None;
        state.native_binding_provisional = true;
    }
    f.host.live.get_mut(&session).unwrap().socket_endpoint = "unix://C:/fixture/native.sock".into();
    let spec = f.host.hosted_spec(&session, f.host.state.session(&session).unwrap()).unwrap();
    assert!(spec.env.iter().any(|(key, value)| key == "TERM" && value == "xterm-256color"));
    assert_eq!(spec.args.first().map(String::as_str), Some("--remote"));
    let state = f.host.state.session_mut(&session).unwrap();
    state.native_session_id = Some("thread-materialized".into());
    state.native_binding_provisional = false;
    let spec = f.host.hosted_spec(&session, f.host.state.session(&session).unwrap()).unwrap();
    assert_eq!(spec.args.first().map(String::as_str), Some("resume"));
    assert!(spec.args.iter().any(|arg| arg == "thread-materialized"));
}

#[test]
fn new_host_epoch_does_not_report_stale_terminal_alive_as_running() {
    let mut state = AppState::default_for(Path::new(r"C:\fixture"));
    let session = state.new_session("codex").unwrap();
    {
        let record = state.session_mut(&session).unwrap();
        record.terminal_id = "terminal-persisted".into();
        record.terminal_alive = true;
        record.terminal_background = true;
    }
    reconcile_durable_terminal_liveness(&mut state);
    let record = state.session(&session).unwrap();
    assert_eq!(record.terminal_id, "terminal-persisted");
    assert!(!record.terminal_alive);
    assert!(record.terminal_background, "historical background intent is preserved");
}

#[test]
fn gui_writer_observation_repairs_exact_thread_before_ack() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    let attempt = "attempt-gui-ledger";
    f.host.state.session_mut(&session).unwrap().in_flight = Some(attempt.into());
    f.host.apply_native(&session, NativeEvent::SessionReady { native_id: "thread-new".into() });
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.turn.attempt_id = Some(attempt.into());
        live.turn.pending_attempt = Some(attempt.into());
        live.binding_native = "thread-new".into();
        live.turn.ctx = Some(TurnContext {
            schema: "fractal.turn.v1",
            at_ms: now_ms(),
            project_id: "p".into(),
            project_path: f.host.home.to_string_lossy().into_owned(),
            session_id: session.clone(),
            provider: "codex".into(),
            native_session_id: Some("thread-old".into()),
            model: "m".into(),
            effort: "low".into(),
            attempt_id: attempt.into(),
            user_text: "task".into(),
            sent_text: "task".into(),
            capabilities: serde_json::Value::Null,
        });
    }
    let components = TurnComponents { memo: None, mark: None, thread_id: "thread-new".into(), input_sha256: String::new(), input_bytes: 0 };
    f.host.apply_native(&session, NativeEvent::WriterObserved {
        stage: "written".into(),
        attempt_id: attempt.into(),
        thread_id: "thread-new".into(),
        components: Some(components.clone()),
    });
    let written = f.host.state.session(&session).unwrap().last_sent.clone().unwrap();
    assert_eq!(written.stage, "written");
    assert_eq!(written.native_thread_id, "thread-new");
    f.host.apply_native(&session, NativeEvent::TurnStarted {
        turn_id: "turn-new".into(),
        attempt_id: attempt.into(),
    });
    f.host.apply_native(&session, NativeEvent::TurnAccepted {
        turn_id: "turn-new".into(),
        attempt_id: attempt.into(),
        components: Some(components),
    });
    let accepted = f.host.state.session(&session).unwrap().last_sent.clone().unwrap();
    assert_eq!(accepted.stage, "accepted");
    assert_eq!(accepted.native_thread_id, "thread-new");
    assert_eq!(accepted.native_turn_id, "turn-new");
    f.host.apply_native(&session, NativeEvent::NativeTerminal {
        attempt_id: attempt.into(),
        status: "completed".into(),
        native_turn_id: Some("turn-new".into()),
    });
    let outcome = f.host.state.session(&session).unwrap().last_outcome.clone().unwrap();
    assert_eq!(outcome.attempt_id, attempt);
    assert_eq!(outcome.native_session_id.as_deref(), Some("thread-new"));
    assert_eq!(outcome.native_turn_id.as_deref(), Some("turn-new"));
}

#[test]
fn uncertain_gui_write_keeps_actual_new_thread_in_unknown_outcome() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    let attempt = "attempt-uncertain";
    f.host.state.session_mut(&session).unwrap().in_flight = Some(attempt.into());
    f.host.apply_native(&session, NativeEvent::SessionReady { native_id: "thread-new".into() });
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.turn.attempt_id = Some(attempt.into());
        live.turn.pending_attempt = Some(attempt.into());
        let mut ctx = live.turn.ctx.clone().unwrap_or_else(|| TurnContext {
            schema: "fractal.turn.v1",
            at_ms: now_ms(),
            project_id: "p".into(),
            project_path: f.host.home.to_string_lossy().into_owned(),
            session_id: session.clone(),
            provider: "codex".into(),
            native_session_id: Some("thread-old".into()),
            model: "m".into(),
            effort: "low".into(),
            attempt_id: attempt.into(),
            user_text: "task".into(),
            sent_text: "task".into(),
            capabilities: serde_json::Value::Null,
        });
        ctx.attempt_id = attempt.into();
        ctx.native_session_id = Some("thread-old".into());
        live.turn.ctx = Some(ctx);
    }
    let components = TurnComponents { memo: None, mark: None, thread_id: "thread-new".into(), input_sha256: String::new(), input_bytes: 0 };
    f.host.apply_native(&session, NativeEvent::WriterObserved {
        stage: "possibly-submitted".into(),
        attempt_id: attempt.into(),
        thread_id: "thread-new".into(),
        components: Some(components),
    });
    let written = f.host.state.session(&session).unwrap().last_sent.clone().unwrap();
    assert_eq!(written.stage, "possibly-submitted");
    assert_eq!(written.native_thread_id, "thread-new");
    f.host.apply_native(&session, NativeEvent::TurnDone {
        attempt_id: attempt.into(),
        status: "unknown".into(),
        detail: "turn/start possibly sent; no retry".into(),
    });
    let outcome = f.host.state.session(&session).unwrap().last_outcome.clone().unwrap();
    assert_eq!(outcome.attempt_id, attempt);
    assert_eq!(outcome.state, "unknown");
    assert_eq!(outcome.native_session_id.as_deref(), Some("thread-new"));
}

#[test]
fn exact_writer_thread_survives_reprepare_for_same_attempt() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    let attempt = "attempt-reprepared";
    f.host.state.session_mut(&session).unwrap().in_flight = Some(attempt.into());
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.turn.attempt_id = Some(attempt.into());
        live.turn.pending_attempt = Some(attempt.into());
        live.binding_native = "thread-new".into();
        live.turn.ctx = Some(TurnContext {
            schema: "fractal.turn.v1",
            at_ms: now_ms(),
            project_id: "p".into(),
            project_path: f.host.home.to_string_lossy().into_owned(),
            session_id: session.clone(),
            provider: "codex".into(),
            native_session_id: Some("thread-old".into()),
            model: "m".into(),
            effort: "low".into(),
            attempt_id: attempt.into(),
            user_text: "task".into(),
            sent_text: "task".into(),
            capabilities: serde_json::Value::Null,
        });
    }
    let components = TurnComponents { memo: None, mark: None, thread_id: "thread-new".into(), input_sha256: String::new(), input_bytes: 0 };
    f.host.apply_native_bridge_event(&session, NativeBridgeEvent::Written {
        request_key: 1,
        method: "turn/start".into(),
        attempt_id: attempt.into(),
        origin_id: "origin".into(),
        native_request_id: serde_json::json!(1),
        thread_id: "thread-new".into(),
        input_sha256: "sha".into(),
        input_bytes: 4,
        frame_sha256: "frame".into(),
        frame_bytes: 5,
        components: components.clone(),
        memo_omitted: None,
    });
    f.host.apply_native_bridge_event(&session, NativeBridgeEvent::ExactAccepted {
        request_key: 1,
        method: "turn/start".into(),
        attempt_id: attempt.into(),
        origin_id: "origin".into(),
        native_request_id: serde_json::json!(1),
        thread_id: "thread-new".into(),
        turn_id: "turn-new".into(),
        components,
        input_sha256: "sha".into(),
        input_bytes: 4,
        frame_sha256: "frame".into(),
        frame_bytes: 5,
    });
    let sent = f.host.state.session(&session).unwrap().last_sent.as_ref().unwrap();
    assert_eq!(sent.attempt_id, attempt);
    assert_eq!(sent.native_thread_id, "thread-new");
    assert_eq!(sent.native_turn_id, "turn-new");
}

#[test]
fn attached_peer_preserves_authorised_terminal_lease() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.input_lease = "terminal".into();
        live.input_generation = 7;
        live.binding_native = "thread-a".into();
    }
    f.host.apply_native_bridge_event(&session, NativeBridgeEvent::Attached {
        connection_seq: 3,
        session_id: session.clone(),
    });
    let live = f.host.live.get(&session).unwrap();
    assert_eq!(live.input_lease, "terminal");
    assert_eq!(live.input_generation, 7);
    assert!(live.bridge_active);
}

#[test]
fn tui_lease_blocks_gui_handback_and_stop_until_settled() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    let endpoint = "unix://C:/fixture/s.sock";
    f.host.live.get_mut(&session).unwrap().socket_endpoint = endpoint.into();
    let terminal = f.host.handle_command(f.command(
        "tui-take", OP_TERMINAL_LEASE, serde_json::json!({"session_id":session}),
        serde_json::json!({"owner":"terminal","endpoint":endpoint,"thread_id":"thread-a"}),
    ));
    assert_eq!(terminal.receipt.outcome, "accepted", "{}", terminal.receipt.message);
    let token = terminal.receipt.result["lease_token"].as_str().unwrap().to_string();
    let approval = f.host.handle_command(f.command(
        "tui-approval", OP_CHAT_PERMISSION, serde_json::json!({"session_id":session}),
        serde_json::json!({"permission_id":"p","option_id":"allow"}),
    ));
    assert_eq!(approval.receipt.code, "lease_held");
    f.host.live.get_mut(&session).unwrap().turn.attempt_id = Some("exact".into());
    f.host.state.session_mut(&session).unwrap().in_flight = Some("exact".into());
    let back = f.host.handle_command(f.command(
        "tui-back-busy", OP_TERMINAL_LEASE, serde_json::json!({"session_id":session}),
        serde_json::json!({"owner":"gui","endpoint":endpoint}),
    ));
    assert_eq!(back.receipt.code, "busy");
    let stop = f.host.handle_command(f.command(
        "tui-stop", OP_CHAT_STOP, serde_json::json!({"session_id":session}),
        serde_json::json!({"attempt_id":"exact"}),
    ));
    assert_eq!(stop.receipt.code, "lease_held");
    f.host.live.get_mut(&session).unwrap().turn.attempt_id = None;
    f.host.state.session_mut(&session).unwrap().in_flight = None;
    let stale = f.host.handle_command(f.command(
        "tui-back-stale", OP_TERMINAL_LEASE, serde_json::json!({"session_id":session}),
        serde_json::json!({"owner":"gui","endpoint":endpoint,"lease_token":"stale"}),
    ));
    assert_eq!(stale.receipt.code, "stale_token");
    let back = f.host.handle_command(f.command(
        "tui-back", OP_TERMINAL_LEASE, serde_json::json!({"session_id":session}),
        serde_json::json!({"owner":"gui","endpoint":endpoint,"lease_token":token}),
    ));
    assert_eq!(back.receipt.outcome, "accepted", "{}", back.receipt.message);
    assert!(back.receipt.result["input_generation"].as_u64().unwrap() > 0);
}

#[test]
fn unknown_gui_outcome_keeps_exact_attempt_busy() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    f.host.state.session_mut(&session).unwrap().in_flight = Some("exact".into());
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.turn.attempt_id = Some("exact".into());
        live.turn.pending_attempt = Some("exact".into());
    }
    f.host.finish_direct_turn_observed(
        &session,
        "unknown".into(),
        "transport closed".into(),
        crate::model::OutcomeSource::TransportFailure,
        None,
    );
    let live = f.host.live.get(&session).unwrap();
    assert_eq!(live.turn.attempt_id.as_deref(), Some("exact"));
    assert!(live.cleanup_pending);
    assert_eq!(f.host.state.session(&session).unwrap().in_flight.as_deref(), Some("exact"));
}

#[test]
fn unknown_bridge_outcome_keeps_exact_attempt_busy() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    f.host.state.session_mut(&session).unwrap().in_flight = Some("exact".into());
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.turn.attempt_id = Some("exact".into());
        live.turn.pending_attempt = Some("exact".into());
    }
    f.host.finish_bridge_attempt(&session, Some("exact"), "possibly-submitted", "transport closed");
    let live = f.host.live.get(&session).unwrap();
    assert_eq!(live.turn.attempt_id.as_deref(), Some("exact"));
    assert!(live.cleanup_pending);
    assert_eq!(f.host.state.session(&session).unwrap().in_flight.as_deref(), Some("exact"));
}

#[test]
fn provisional_thread_is_not_resumed_blindly() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.backend = None;
        live.backend_started = false;
        live.connected = false;
    }
    {
        let state = f.host.state.session_mut(&session).unwrap();
        state.native_session_id = Some("thread-provisional".into());
        state.native_binding_provisional = true;
    }
    f.host.ensure_backend(&session).unwrap();
    let receiver = f.spawned.lock().unwrap().pop().expect("spawned backend");
    let command = receiver.try_recv().expect("connect command");
    assert!(matches!(command, crate::backend::Command::Connect { resume: None, .. }));
    f.host.drop_backend(&session);
    {
        let state = f.host.state.session_mut(&session).unwrap();
        state.native_binding_provisional = false;
        state.native_session_id = Some("thread-known".into());
    }
    f.host.ensure_backend(&session).unwrap();
    let receiver = f.spawned.lock().unwrap().pop().expect("spawned backend");
    let command = receiver.try_recv().expect("connect command");
    assert!(matches!(command, crate::backend::Command::Connect { resume: Some(thread), .. } if thread == "thread-known"));
}

#[test]
fn idle_actor_release_keeps_the_selected_catalog() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.catalog.current_model = "fixture-model".into();
        live.effective_model = "fixture-model".into();
        live.effective_effort = "low".into();
        live.idle_since = Some(Instant::now() - Duration::from_secs(46));
    }
    f.host.expire_idle_actors(Instant::now());
    let live = f.host.live.get(&session).unwrap();
    assert!(live.backend.is_none());
    assert_eq!(live.catalog.current_model, "fixture-model");
    assert_eq!(live.effective_model, "fixture-model");
    assert_eq!(live.effective_effort, "low");
}

#[test]
fn clear_thread_changed_preserves_old_attempt_and_history() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    {
        let state = f.host.state.session_mut(&session).unwrap();
        state.native_session_id = Some("thread-a".into());
        state.native_binding_provisional = false;
        state.in_flight = Some("old-attempt".into());
        state.messages.push(crate::model::ChatMessage::new("you", "Р’Р«", "old history"));
        state.context_generation = 4;
    }
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.turn.attempt_id = Some("old-attempt".into());
        live.binding_native = "thread-a".into();
    }
    f.host.apply_native_bridge_event(&session, NativeBridgeEvent::ThreadChanged {
        previous_thread_id: "thread-a".into(),
        thread_id: "thread-b".into(),
        source: "notification".into(),
    });
    let state = f.host.state.session(&session).unwrap();
    assert_eq!(state.native_session_id.as_deref(), Some("thread-b"));
    assert_eq!(state.in_flight.as_deref(), Some("old-attempt"));
    assert!(state.messages.iter().any(|message| message.body == "old history"));
    assert!(state.context_generation > 4);
    assert_eq!(f.host.live.get(&session).unwrap().turn.attempt_id.as_deref(), Some("old-attempt"));
}

#[test]
fn last_client_closing_addresses_the_exact_attempt() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    f.host.live.get_mut(&session).unwrap().turn.attempt_id = Some("exact".into());
    f.host.begin_closing("last client");
    assert!(f.host.closing_since.is_some());
    let command = f.native.try_recv().expect("closing command");
    assert!(matches!(command, crate::backend::Command::Cancel { attempt_id } if attempt_id == "exact"));
}

#[cfg(windows)]
#[test]
fn explicit_background_survives_window_close_and_terminate_finishes_it() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.host.attached_clients.insert("client-1".into(), 41);
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.gui_owner_client_id = "client-1".into();
        live.gui_owner_generation = 41;
        live.input_lease = "terminal".into();
        live.input_generation = 11;
        live.hosted = Some(HostedTerminal {
            terminal_id: "terminal-bg".into(),
            terminal: ManagedTerminal::start(PtySpec {
                program: "cmd.exe".into(),
                args: vec!["/c".into(), "timeout /t 30 /nobreak > nul".into()],
                cwd: f.host.home.to_string_lossy().into_owned(),
                env: vec![],
                cols: 80,
                rows: 24,
            }).unwrap(),
            renderer_token: "token-bg".into(),
            renderer_owner: Some(("client-1".into(), 41)),
            revision: 1,
            initial_input: None,
            initial_sent: true,
            alive: true,
        });
    }
    let owner = ClientContext { client_id: "client-1".into(), generation: 41, owner_client_id: None, owner_generation: None };
    let background = f.host.handle_command_with_client(f.command(
        "background-exact", OP_TERMINAL_BACKGROUND,
        serde_json::json!({"session_id":session}), serde_json::json!({"terminal_id":"terminal-bg","renderer_token":"token-bg"}),
    ), Some(owner.clone()));
    assert_eq!(background.receipt.outcome, "accepted", "{}", background.receipt.message);
    assert_eq!(background.receipt.result["background"], true);
    assert!(f.host.state.session(&session).unwrap().terminal_background);
    let stored = f.host.journal.lookup("background-exact").expect("background metadata receipt");
    assert!(!stored.result_json.contains("token-bg"), "renderer token persisted in journal");
    assert!(!stored.result_json.contains("\"text\""), "VT text persisted in journal");
    let close = f.host.handle_command_with_client(f.command(
        "window-close-bg", OP_WINDOW_CLOSE, serde_json::Value::Null, serde_json::Value::Null,
    ), Some(owner.clone()));
    assert_eq!(close.receipt.outcome, "accepted", "{}", close.receipt.message);
    assert!(close.receipt.result["closed_terminal_ids"].as_array().unwrap().is_empty());
    assert_eq!(close.receipt.result["background_terminal_ids"][0], "terminal-bg");
    assert!(f.host.live.get(&session).unwrap().hosted_retained());
    let terminate = f.host.handle_command_with_client(f.command(
        "terminate-bg", OP_TERMINAL_TERMINATE,
        serde_json::json!({"session_id":session}), serde_json::json!({"terminal_id":"terminal-bg","renderer_token":"token-bg"}),
    ), Some(owner));
    assert_eq!(terminate.receipt.outcome, "accepted", "{}", terminate.receipt.message);
    assert!(!f.host.live.get(&session).unwrap().hosted_retained());
    assert!(!f.host.state.session(&session).unwrap().terminal_alive);
}

#[cfg(windows)]
#[test]
fn crash_grace_reattaches_same_pty_then_expires_orphan() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.host.attached_clients.insert("client-1".into(), 43);
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.gui_owner_client_id = "client-1".into();
        live.gui_owner_generation = 43;
        live.input_lease = "terminal".into();
        live.hosted = Some(HostedTerminal {
            terminal_id: "terminal-crash".into(),
            terminal: ManagedTerminal::start(PtySpec {
                program: "cmd.exe".into(),
                args: vec!["/c".into(), "timeout /t 30 /nobreak > nul".into()],
                cwd: f.host.home.to_string_lossy().into_owned(),
                env: vec![],
                cols: 80,
                rows: 24,
            }).unwrap(),
            renderer_token: "token-crash".into(),
            renderer_owner: Some(("client-1".into(), 43)),
            revision: 1,
            initial_input: None,
            initial_sent: true,
            alive: true,
        });
    }
    f.host.note_client_gone("client-1");
    assert!(f.host.live.get(&session).unwrap().hosted_recovery_deadline.is_some());
    f.host.attached_clients.insert("client-2".into(), 44);
    let attach = f.host.handle_command_with_client(f.command(
        "crash-reattach", OP_TERMINAL_ATTACH,
        serde_json::json!({"session_id":session}), serde_json::json!({"terminal_id":"terminal-crash"}),
    ), Some(ClientContext { client_id: "client-2".into(), generation: 44, owner_client_id: None, owner_generation: None }));
    assert_eq!(attach.receipt.outcome, "accepted", "{}", attach.receipt.message);
    assert!(f.host.live.get(&session).unwrap().hosted_recovery_deadline.is_none());
    f.host.note_client_gone("client-2");
    f.host.live.get_mut(&session).unwrap().hosted_recovery_deadline = Some(Instant::now() - Duration::from_secs(1));
    f.host.poll_hosted();
    assert!(!f.host.live.get(&session).unwrap().hosted_retained());
}

#[cfg(windows)]
#[test]
fn closed_close_handback_survives_idle_tick_and_is_idempotent() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    let (backend, commands) = crate::backend::Backend::test_channel();
    f.host.attached_clients.insert("client-1".into(), 46);
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.gui_owner_client_id = "client-1".into();
        live.gui_owner_generation = 46;
        live.input_lease = "terminal".into();
        live.input_generation = 3;
        live.bridge_endpoint = "unix:///fixture-return".into();
        live.binding_native = "thread-B".into();
        live.bridge_active = true;
        live.idle_since = Some(Instant::now() - Duration::from_secs(46));
        live.backend = Some(backend);
        live.hosted = Some(HostedTerminal {
            terminal_id: "terminal-return".into(),
            terminal: ManagedTerminal::start(PtySpec {
                program: "cmd.exe".into(),
                args: vec!["/c".into(), "timeout /t 30 /nobreak > nul".into()],
                cwd: f.host.home.to_string_lossy().into_owned(),
                env: vec![],
                cols: 80,
                rows: 24,
            }).unwrap(),
            renderer_token: "token-return".into(),
            renderer_owner: Some(("client-1".into(), 46)),
            revision: 1,
            initial_input: None,
            initial_sent: true,
            alive: true,
        });
    }
    f.host.state.session_mut(&session).unwrap().native_session_id = Some("thread-B".into());
    let client = ClientContext { client_id: "client-1".into(), generation: 46, owner_client_id: None, owner_generation: None };
    let close = |f: &mut Fixture, id: &str, token: &str| f.host.handle_command_with_client(f.command(
        id, OP_TERMINAL_CLOSE,
        serde_json::json!({"session_id":session}),
        serde_json::json!({"terminal_id":"terminal-return","renderer_token":token}),
    ), Some(client.clone()));
    let wrong = close(&mut f, "close-wrong", "wrong");
    assert_eq!(wrong.receipt.code, "stale_client");
    assert!(f.host.live.get(&session).unwrap().hosted_retained(), "rejected token stopped the PTY");
    let first = close(&mut f, "close-first", "token-return");
    assert_eq!(first.receipt.outcome, "accepted", "{}", first.receipt.message);
    let generation = first.receipt.result["input_generation"].as_u64().unwrap();
    assert_eq!(first.receipt.result["endpoint"], "unix:///fixture-return");
    assert_eq!(first.receipt.result["thread_id"], "thread-B");
    assert!(f.host.live.get(&session).unwrap().backend.is_some());
    f.host.live.get_mut(&session).unwrap().bridge_active = false;
    f.host.expire_idle_actors(Instant::now());
    assert!(f.host.live.get(&session).unwrap().backend.is_some(), "idle tick during handback dropped backend");
    assert_eq!(f.host.live.get(&session).unwrap().terminal_endpoint(), "unix:///fixture-return");
    assert_eq!(f.host.live.get(&session).unwrap().binding_native, "thread-B");
    assert_eq!(f.host.state.session(&session).unwrap().native_session_id.as_deref(), Some("thread-B"));
    let repeated = close(&mut f, "close-repeat", "token-return");
    assert_eq!(repeated.receipt.outcome, "accepted", "{}", repeated.receipt.message);
    assert_eq!(repeated.receipt.result["input_generation"], generation);
    assert_eq!(repeated.receipt.result["endpoint"], "unix:///fixture-return");
    assert_eq!(repeated.receipt.result["thread_id"], "thread-B");
    assert!(commands.try_recv().is_err(), "close handback sent a native command");
    let lease = f.host.handle_command_with_client(f.command(
        "new-terminal-lease", OP_TERMINAL_LEASE,
        serde_json::json!({"session_id":session}),
        serde_json::json!({"owner":"terminal","endpoint":"unix:///fixture-return","thread_id":"thread-B"}),
    ), Some(client.clone()));
    assert_eq!(lease.receipt.outcome, "accepted", "{}", lease.receipt.message);
    let new_generation = lease.receipt.result["input_generation"].as_u64().unwrap();
    assert_ne!(new_generation, generation);
    let stale_handback = close(&mut f, "close-stale-after-lease", "token-return");
    assert_eq!(stale_handback.receipt.code, "stale_revision");
    let live = f.host.live.get(&session).unwrap();
    assert_eq!(live.input_lease, "terminal");
    assert_eq!(live.input_generation, new_generation);
    f.host.live.get_mut(&session).unwrap().idle_since = Some(Instant::now() - Duration::from_secs(46));
    f.host.expire_idle_actors(Instant::now());
    assert!(f.host.live.get(&session).unwrap().backend.is_none(), "bounded idle cleanup did not release closed actor");
}

#[cfg(windows)]
#[test]
fn thread_changed_return_handoff_keeps_b_and_next_send_addresses_b() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    f.host.attached_clients.insert("client-1".into(), 47);
    f.host.apply_native_bridge_event(&session, NativeBridgeEvent::ThreadChanged {
        previous_thread_id: "thread-a".into(),
        thread_id: "thread-B".into(),
        source: "notification".into(),
    });
    assert_eq!(f.host.state.session(&session).unwrap().native_session_id.as_deref(), Some("thread-B"));
    let (backend, commands) = crate::backend::Backend::test_channel();
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.gui_owner_client_id = "client-1".into();
        live.gui_owner_generation = 47;
        live.input_lease = "terminal".into();
        live.input_generation = 3;
        live.binding_native = "thread-B".into();
        live.bridge_endpoint = "unix:///fixture-return-B".into();
        live.bridge_active = true;
        live.idle_since = Some(Instant::now() - Duration::from_secs(46));
        live.backend = Some(backend);
        live.hosted = Some(HostedTerminal {
            terminal_id: "terminal-return-B".into(),
            terminal: ManagedTerminal::start(PtySpec {
                program: "cmd.exe".into(),
                args: vec!["/c".into(), "timeout /t 30 /nobreak > nul".into()],
                cwd: f.host.home.to_string_lossy().into_owned(),
                env: vec![],
                cols: 80,
                rows: 24,
            }).unwrap(),
            renderer_token: "token-return-B".into(),
            renderer_owner: Some(("client-1".into(), 47)),
            revision: 1,
            initial_input: None,
            initial_sent: true,
            alive: true,
        });
    }
    let client = ClientContext { client_id: "client-1".into(), generation: 47, owner_client_id: None, owner_generation: None };
    let close = f.host.handle_command_with_client(f.command(
        "return-B-close", OP_TERMINAL_CLOSE,
        serde_json::json!({"session_id":session}),
        serde_json::json!({"terminal_id":"terminal-return-B","renderer_token":"token-return-B"}),
    ), Some(client.clone()));
    assert_eq!(close.receipt.outcome, "accepted", "{}", close.receipt.message);
    assert_eq!(close.receipt.result["thread_id"], "thread-B");
    assert_eq!(close.receipt.result["endpoint"], "unix:///fixture-return-B");
    let generation = close.receipt.result["input_generation"].as_u64().unwrap();
    f.host.live.get_mut(&session).unwrap().bridge_active = false;
    f.host.expire_idle_actors(Instant::now());
    let live = f.host.live.get(&session).unwrap();
    assert!(live.backend.is_some(), "handback dropped backend");
    assert_eq!(live.binding_native, "thread-B");
    assert_eq!(live.terminal_endpoint(), "unix:///fixture-return-B");
    let lease = f.host.handle_command_with_client(f.command(
        "return-B-lease", OP_TERMINAL_LEASE,
        serde_json::json!({"session_id":session}),
        serde_json::json!({"owner":"gui","endpoint":"unix:///fixture-return-B","thread_id":"thread-B"}),
    ), Some(client.clone()));
    assert_eq!(lease.receipt.outcome, "accepted", "{}", lease.receipt.message);
    assert_eq!(lease.receipt.result["input_generation"], generation);
    let view = f.host.handle_command_with_client(f.command(
        "return-B-view", OP_SESSION_INSPECT,
        serde_json::json!({"session_id":session}), serde_json::Value::Null,
    ), Some(client.clone()));
    assert_eq!(view.receipt.result["terminal"]["endpoint"], "unix:///fixture-return-B");
    assert_eq!(view.receipt.result["terminal"]["thread_id"], "thread-B");
    assert_eq!(view.receipt.result["terminal"]["input_generation"], generation);
    assert!(commands.try_recv().is_err(), "close handback sent a native command");
    let send = f.host.handle_command_with_client(f.command(
        "return-B-send", OP_CHAT_SEND,
        serde_json::json!({"session_id":session}), send_payload("ordinary B"),
    ), Some(client));
    assert_eq!(send.receipt.outcome, "accepted", "{}", send.receipt.message);
    assert_eq!(f.host.state.session(&session).unwrap().last_sent.as_ref().unwrap().native_thread_id, "thread-B");
}

#[cfg(windows)]
#[test]
fn rejected_terminate_authority_never_sends_native_cancel() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    let (backend, commands) = crate::backend::Backend::test_channel();
    f.host.attached_clients.insert("client-1".into(), 45);
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.gui_owner_client_id = "client-1".into();
        live.gui_owner_generation = 45;
        live.turn.attempt_id = Some("attempt-guard".into());
        live.backend = Some(backend);
        live.hosted = Some(HostedTerminal {
            terminal_id: "terminal-guard".into(),
            terminal: ManagedTerminal::start(PtySpec {
                program: "cmd.exe".into(),
                args: vec!["/c".into(), "timeout /t 30 /nobreak > nul".into()],
                cwd: f.host.home.to_string_lossy().into_owned(),
                env: vec![],
                cols: 80,
                rows: 24,
            }).unwrap(),
            renderer_token: "token-guard".into(),
            renderer_owner: Some(("client-1".into(), 45)),
            revision: 1,
            initial_input: None,
            initial_sent: true,
            alive: true,
        });
    }
    let client = ClientContext { client_id: "client-1".into(), generation: 45, owner_client_id: None, owner_generation: None };
    let wrong_token = f.host.handle_command_with_client(f.command(
        "terminate-wrong-token", OP_TERMINAL_TERMINATE,
        serde_json::json!({"session_id":session}),
        serde_json::json!({"terminal_id":"terminal-guard","renderer_token":"wrong"}),
    ), Some(client.clone()));
    assert_eq!(wrong_token.receipt.code, "stale_client");
    assert!(commands.try_recv().is_err(), "rejected token enqueued a native command");
    assert!(f.host.live.get(&session).unwrap().hosted_retained());
    let wrong_id = f.host.handle_command_with_client(f.command(
        "terminate-wrong-id", OP_TERMINAL_TERMINATE,
        serde_json::json!({"session_id":session}),
        serde_json::json!({"terminal_id":"other","renderer_token":"token-guard"}),
    ), Some(client.clone()));
    assert_eq!(wrong_id.receipt.code, "not_found");
    assert!(commands.try_recv().is_err(), "rejected terminal ID enqueued a native command");
    assert!(f.host.live.get(&session).unwrap().hosted_retained());
    let valid = f.host.handle_command_with_client(f.command(
        "terminate-valid", OP_TERMINAL_TERMINATE,
        serde_json::json!({"session_id":session}),
        serde_json::json!({"terminal_id":"terminal-guard","renderer_token":"token-guard"}),
    ), Some(client));
    assert_eq!(valid.receipt.outcome, "accepted", "{}", valid.receipt.message);
    assert!(matches!(commands.try_recv(), Ok(NativeCommand::Cancel { attempt_id }) if attempt_id == "attempt-guard"));
    assert!(!f.host.live.get(&session).unwrap().hosted_retained());
}

#[cfg(windows)]
#[test]
fn window_close_finishes_owned_non_background_terminal() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.host.attached_clients.insert("client-1".into(), 42);
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.gui_owner_client_id = "client-1".into();
        live.gui_owner_generation = 42;
        live.input_lease = "terminal".into();
        live.turn.attempt_id = Some("attempt-close".into());
        live.permissions.push_back(crate::backend::PermissionRequest {
            id: "perm-close".into(), title: "Allow".into(), detail: "fixture".into(), options: vec![],
        });
        live.hosted = Some(HostedTerminal {
            terminal_id: "terminal-close".into(),
            terminal: ManagedTerminal::start(PtySpec {
                program: "cmd.exe".into(),
                args: vec!["/c".into(), "timeout /t 30 /nobreak > nul".into()],
                cwd: f.host.home.to_string_lossy().into_owned(),
                env: vec![],
                cols: 80,
                rows: 24,
            }).unwrap(),
            renderer_token: "token-close".into(),
            renderer_owner: Some(("client-1".into(), 42)),
            revision: 1,
            initial_input: None,
            initial_sent: true,
            alive: true,
        });
    }
    let close = f.host.handle_command_with_client(f.command(
        "window-close", OP_WINDOW_CLOSE, serde_json::Value::Null, serde_json::Value::Null,
    ), Some(ClientContext { client_id: "client-1".into(), generation: 42, owner_client_id: None, owner_generation: None }));
    assert_eq!(close.receipt.outcome, "accepted", "{}", close.receipt.message);
    assert_eq!(close.receipt.result["closed_terminal_ids"][0], "terminal-close");
    assert_eq!(close.receipt.result["settlements"][0]["native_settlement"], "unknown_pending");
    assert_eq!(close.receipt.result["settlements"][0]["native_terminal"], false);
    assert_eq!(f.host.live.get(&session).unwrap().permissions.len(), 1, "pending approval was not auto-answered");
    assert!(!f.host.live.get(&session).unwrap().hosted_retained());
}

#[cfg(windows)]
#[test]
fn hosted_natural_exit_is_polled_and_close_is_idempotent() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.host.state.session_mut(&session).unwrap().native_session_id = Some("thread-hosted".into());
    f.host.attached_clients.insert("client-1".into(), 31);
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.binding_native = "thread-hosted".into();
        live.gui_owner_client_id = "client-1".into();
        live.gui_owner_generation = 31;
        live.input_lease = "terminal".into();
        live.input_generation = 5;
        live.socket_endpoint = "unix://C:/fixture/native.sock".into();
        live.hosted = Some(HostedTerminal {
            terminal_id: "terminal-exit".into(),
            terminal: ManagedTerminal::start(PtySpec {
                program: "cmd.exe".into(),
                args: vec!["/c".into(), "exit 0".into()],
                cwd: f.host.home.to_string_lossy().into_owned(),
                env: vec![],
                cols: 80,
                rows: 24,
            }).unwrap(),
            renderer_token: "token-exit".into(),
            renderer_owner: Some(("client-1".into(), 31)),
            revision: 1,
            initial_input: None,
            initial_sent: true,
            alive: true,
        });
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while f.host.live.get(&session).unwrap().hosted.as_ref().unwrap().alive {
        assert!(Instant::now() < deadline, "natural exit was not polled");
        f.host.poll_hosted();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(f.host.live.get(&session).unwrap().input_lease, "gui");
    let owner = ClientContext { client_id: "client-1".into(), generation: 31, owner_client_id: None, owner_generation: None };
    let close = f.host.handle_command_with_client(f.command(
        "natural-close", OP_TERMINAL_CLOSE,
        serde_json::json!({"session_id":session}), serde_json::json!({"terminal_id":"terminal-exit","renderer_token":"token-exit"}),
    ), Some(owner));
    assert_eq!(close.receipt.outcome, "accepted", "{}", close.receipt.message);
    assert_eq!(close.receipt.result["closed"], true);
    assert_eq!(close.receipt.result["owner"], "gui");
    assert!(!close.receipt.result["endpoint"].as_str().unwrap().is_empty());
}

#[cfg(windows)]
#[test]
fn hosted_write_requires_current_terminal_lease_and_binding() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.host.attached_clients.insert("client-1".into(), 33);
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.gui_owner_client_id = "client-1".into();
        live.gui_owner_generation = 33;
        live.input_lease = "gui".into();
        live.binding_native = "thread-a".into();
        live.hosted = Some(HostedTerminal {
            terminal_id: "terminal-write".into(),
            terminal: ManagedTerminal::start(PtySpec {
                program: "cmd.exe".into(),
                args: vec!["/c".into(), "timeout /t 30 /nobreak > nul".into()],
                cwd: f.host.home.to_string_lossy().into_owned(),
                env: vec![],
                cols: 80,
                rows: 24,
            }).unwrap(),
            renderer_token: "token-write".into(),
            renderer_owner: Some(("client-1".into(), 33)),
            revision: 1,
            initial_input: None,
            initial_sent: true,
            alive: true,
        });
    }
    let owner = ClientContext { client_id: "client-1".into(), generation: 33, owner_client_id: None, owner_generation: None };
    let denied = f.host.handle_command_with_client(f.command(
        "write-gui-lease", OP_TERMINAL_WRITE,
        serde_json::json!({"session_id":session}), serde_json::json!({"terminal_id":"terminal-write","renderer_token":"token-write","data":"x"}),
    ), Some(owner.clone()));
    assert_eq!(denied.receipt.code, "lease_held");
    f.host.live.get_mut(&session).unwrap().input_lease = "terminal".into();
    let accepted = f.host.handle_command_with_client(f.command(
        "write-terminal-lease", OP_TERMINAL_WRITE,
        serde_json::json!({"session_id":session}), serde_json::json!({"terminal_id":"terminal-write","renderer_token":"token-write","data":"x"}),
    ), Some(owner));
    assert_eq!(accepted.receipt.outcome, "accepted", "{}", accepted.receipt.message);
    let _ = f.host.handle_command_with_client(f.command(
        "write-close", OP_TERMINAL_CLOSE,
        serde_json::json!({"session_id":session}), serde_json::json!({"terminal_id":"terminal-write","renderer_token":"token-write"}),
    ), Some(ClientContext { client_id: "client-1".into(), generation: 33, owner_client_id: None, owner_generation: None }));
}

#[test]
fn independently_authorized_work_retains_host_past_idle_grace() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.host.client = None;
    f.host.attached_clients.clear();
    f.host.no_clients_since = Some(Instant::now() - Duration::from_secs(31 * 60));
    f.host.work_session = Some(session);
    f.host.update_idle_grace();
    assert!(f.host.closing_since.is_none(), "independent work must retain host");
    assert!(!f.host.shutdown);
}

#[cfg(windows)]
#[test]
fn hosted_natural_exit_without_gui_releases_retainer_for_closing() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.host.client = None;
    f.host.attached_clients.clear();
    f.host.state.session_mut(&session).unwrap().native_session_id = Some("thread-hosted".into());
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.input_lease = "terminal".into();
        live.binding_native = "thread-hosted".into();
        live.socket_endpoint = "unix://C:/fixture/native.sock".into();
        live.hosted = Some(HostedTerminal {
            terminal_id: "terminal-no-gui".into(),
            terminal: ManagedTerminal::start(PtySpec {
                program: "cmd.exe".into(),
                args: vec!["/c".into(), "exit 0".into()],
                cwd: f.host.home.to_string_lossy().into_owned(),
                env: vec![],
                cols: 80,
                rows: 24,
            }).unwrap(),
            renderer_token: "token-no-gui".into(),
            renderer_owner: None,
            revision: 1,
            initial_input: None,
            initial_sent: true,
            alive: true,
        });
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while f.host.live.get(&session).unwrap().hosted.as_ref().unwrap().alive {
        assert!(Instant::now() < deadline, "natural exit was not polled");
        f.host.poll_hosted();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!f.host.live.get(&session).unwrap().hosted_retained());
    f.host.no_clients_since = Some(Instant::now() - Duration::from_secs(31 * 60));
    f.host.update_idle_grace();
    assert!(f.host.closing_since.is_some(), "natural exit without GUI did not release cleanup");
}

#[cfg(windows)]
#[test]
fn duplicate_attach_request_reuses_renderer_token_without_mutation() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.host.attached_clients.insert("client-1".into(), 35);
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.gui_owner_client_id = "client-1".into();
        live.gui_owner_generation = 35;
        live.input_lease = "terminal".into();
        live.input_generation = 9;
        live.hosted = Some(HostedTerminal {
            terminal_id: "terminal-duplicate".into(),
            terminal: ManagedTerminal::start(PtySpec {
                program: "cmd.exe".into(),
                args: vec!["/c".into(), "timeout /t 30 /nobreak > nul".into()],
                cwd: f.host.home.to_string_lossy().into_owned(),
                env: vec![],
                cols: 80,
                rows: 24,
            }).unwrap(),
            renderer_token: "token-initial".into(),
            renderer_owner: None,
            revision: 1,
            initial_input: None,
            initial_sent: true,
            alive: true,
        });
    }
    let owner = ClientContext { client_id: "client-1".into(), generation: 35, owner_client_id: None, owner_generation: None };
    let command = f.command(
        "duplicate-attach", OP_TERMINAL_ATTACH,
        serde_json::json!({"session_id":session}), serde_json::json!({"terminal_id":"terminal-duplicate"}),
    );
    let first = f.host.handle_command_with_client(command.clone(), Some(owner.clone()));
    assert_eq!(first.receipt.outcome, "accepted", "{}", first.receipt.message);
    let token = first.receipt.result["renderer_token"].as_str().unwrap().to_string();
    let revision = f.host.live.get(&session).unwrap().hosted.as_ref().unwrap().revision;
    let second = f.host.handle_command_with_client(command, Some(owner));
    assert_eq!(second.receipt.outcome, "accepted");
    assert_eq!(second.receipt.result["renderer_token"], token);
    assert_eq!(f.host.live.get(&session).unwrap().hosted.as_ref().unwrap().revision, revision);
}

#[cfg(windows)]
#[test]
fn old_open_replay_after_close_does_not_spawn_or_replay_initial_input() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.host.attached_clients.insert("client-1".into(), 36);
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.gui_owner_client_id = "client-1".into();
        live.gui_owner_generation = 36;
        live.input_lease = "terminal".into();
        live.input_generation = 10;
        live.socket_endpoint = "unix://C:/fixture/native.sock".into();
        live.hosted = Some(HostedTerminal {
            terminal_id: "terminal-open-old".into(),
            terminal: ManagedTerminal::start(PtySpec {
                program: "cmd.exe".into(),
                args: vec!["/c".into(), "timeout /t 30 /nobreak > nul".into()],
                cwd: f.host.home.to_string_lossy().into_owned(),
                env: vec![],
                cols: 80,
                rows: 24,
            }).unwrap(),
            renderer_token: "token-open-old".into(),
            renderer_owner: Some(("client-1".into(), 36)),
            revision: 1,
            initial_input: None,
            initial_sent: true,
            alive: true,
        });
    }
    let owner = ClientContext { client_id: "client-1".into(), generation: 36, owner_client_id: None, owner_generation: None };
    let open = f.command(
        "old-open", OP_TERMINAL_OPEN,
        serde_json::json!({"session_id":session}), serde_json::json!({"initial_input":"/"}),
    );
    let first = f.host.handle_command_with_client(open.clone(), Some(owner.clone()));
    assert_eq!(first.receipt.outcome, "accepted", "{}", first.receipt.message);
    let close = f.host.handle_command_with_client(f.command(
        "close-old-open", OP_TERMINAL_CLOSE,
        serde_json::json!({"session_id":session}), serde_json::json!({"terminal_id":"terminal-open-old","renderer_token":"token-open-old"}),
    ), Some(owner.clone()));
    assert_eq!(close.receipt.outcome, "accepted");
    f.host.live.get_mut(&session).unwrap().input_lease = "terminal".into();
    let replay = f.host.handle_command_with_client(open, Some(owner));
    assert_eq!(replay.receipt.code, "stale_replay");
    let hosted = f.host.live.get(&session).unwrap().hosted.as_ref().unwrap();
    assert!(!hosted.alive);
    assert_eq!(hosted.terminal_id, "terminal-open-old");
    assert_eq!(hosted.renderer_token, "token-open-old");
    assert!(hosted.initial_input.is_none());
}

#[cfg(windows)]
#[test]
fn existing_hosted_terminal_attaches_while_pending_native_question() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.host.attached_clients.insert("client-1".into(), 34);
    f.host.state.session_mut(&session).unwrap().in_flight = Some("attempt-pending".into());
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.gui_owner_client_id = "client-1".into();
        live.gui_owner_generation = 34;
        live.input_lease = "terminal".into();
        live.permissions.push_back(crate::backend::PermissionRequest {
            id: "pending-question".into(),
            title: "Trust".into(),
            detail: "native pending".into(),
            options: vec![],
        });
        live.hosted = Some(HostedTerminal {
            terminal_id: "terminal-pending".into(),
            terminal: ManagedTerminal::start(PtySpec {
                program: "cmd.exe".into(),
                args: vec!["/c".into(), "timeout /t 30 /nobreak > nul".into()],
                cwd: f.host.home.to_string_lossy().into_owned(),
                env: vec![],
                cols: 80,
                rows: 24,
            }).unwrap(),
            renderer_token: "token-pending".into(),
            renderer_owner: None,
            revision: 1,
            initial_input: None,
            initial_sent: true,
            alive: true,
        });
    }
    let attach = f.host.handle_command_with_client(f.command(
        "attach-pending", OP_TERMINAL_ATTACH,
        serde_json::json!({"session_id":session}), serde_json::json!({"terminal_id":"terminal-pending"}),
    ), Some(ClientContext { client_id: "client-1".into(), generation: 34, owner_client_id: None, owner_generation: None }));
    assert_eq!(attach.receipt.outcome, "accepted", "{}", attach.receipt.message);
    let close = f.host.handle_command_with_client(f.command(
        "close-pending", OP_TERMINAL_CLOSE,
        serde_json::json!({"session_id":session}), serde_json::json!({"terminal_id":"terminal-pending","renderer_token":attach.receipt.result["renderer_token"]}),
    ), Some(ClientContext { client_id: "client-1".into(), generation: 34, owner_client_id: None, owner_generation: None }));
    assert_eq!(close.receipt.code, "busy");
}

#[cfg(windows)]
#[test]
fn terminal_snapshot_is_ephemeral_and_attach_redacts_token_in_journal() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.host.attached_clients.insert("client-1".into(), 32);
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.gui_owner_client_id = "client-1".into();
        live.gui_owner_generation = 32;
        live.input_lease = "terminal".into();
        live.hosted = Some(HostedTerminal {
            terminal_id: "terminal-ephemeral".into(),
            terminal: ManagedTerminal::start(PtySpec {
                program: "cmd.exe".into(),
                args: vec!["/c".into(), "timeout /t 30 /nobreak > nul".into()],
                cwd: f.host.home.to_string_lossy().into_owned(),
                env: vec![],
                cols: 80,
                rows: 24,
            }).unwrap(),
            renderer_token: "token-secret".into(),
            renderer_owner: Some(("client-1".into(), 32)),
            revision: 1,
            initial_input: Some(b"/".to_vec()),
            initial_sent: false,
            alive: true,
        });
    }
    let owner = ClientContext { client_id: "client-1".into(), generation: 32, owner_client_id: None, owner_generation: None };
    let snapshot = f.host.handle_command_with_client(f.command(
        "ephemeral-snapshot", OP_TERMINAL_SNAPSHOT,
        serde_json::json!({"session_id":session}), serde_json::json!({"terminal_id":"terminal-ephemeral"}),
    ), Some(owner.clone()));
    assert_eq!(snapshot.receipt.outcome, "accepted");
    assert_eq!(snapshot.receipt.result["cols"], 80);
    assert_eq!(snapshot.receipt.result["rows"], 24);
    assert_eq!(snapshot.receipt.result["cells"].as_array().unwrap().len(), 80 * 24);
    assert!(snapshot.receipt.result["cursor"].is_object());
    assert!(snapshot.receipt.result.get("selection").is_some());
    assert!(f.host.journal.lookup("ephemeral-snapshot").is_none(), "snapshot entered durable journal");
    let hosted = f.host.live.get(&session).unwrap().hosted.as_ref().unwrap();
    assert!(!hosted.initial_sent);
    assert_eq!(hosted.initial_input.as_deref(), Some(b"/".as_slice()));
    let attach = f.host.handle_command_with_client(f.command(
        "ephemeral-attach", OP_TERMINAL_ATTACH,
        serde_json::json!({"session_id":session}), serde_json::json!({"terminal_id":"terminal-ephemeral"}),
    ), Some(owner));
    assert_eq!(attach.receipt.outcome, "accepted");
    let stored = f.host.journal.lookup("ephemeral-attach").expect("attach metadata receipt");
    assert!(!stored.result_json.contains("token-secret"));
    assert!(!stored.result_json.contains("renderer_token"));
    let stored_result: serde_json::Value = serde_json::from_str(&stored.result_json).unwrap();
    assert!(stored_result["snapshot"].get("cells").is_none(), "durable receipt retained native screen cells");
    let _ = f.host.handle_command_with_client(f.command(
        "ephemeral-close", OP_TERMINAL_CLOSE,
        serde_json::json!({"session_id":session}), serde_json::json!({"terminal_id":"terminal-ephemeral","renderer_token":attach.receipt.result["renderer_token"]}),
    ), Some(ClientContext { client_id: "client-1".into(), generation: 32, owner_client_id: None, owner_generation: None }));
}

#[cfg(windows)]
#[test]
fn hosted_terminal_reattach_keeps_same_terminal_and_fences_other_renderer() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.host.attached_clients.insert("client-1".into(), 21);
    f.host.attached_clients.insert("client-2".into(), 22);
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.gui_owner_client_id = "client-1".into();
        live.gui_owner_generation = 21;
        live.input_lease = "terminal".into();
        live.input_generation = 3;
        live.hosted = Some(HostedTerminal {
            terminal_id: "terminal-1".into(),
            terminal: ManagedTerminal::start(PtySpec {
                program: "cmd.exe".into(),
                args: vec!["/c".into(), "timeout /t 30 /nobreak > nul".into()],
                cwd: f.host.home.to_string_lossy().into_owned(),
                env: vec![],
                cols: 80,
                rows: 24,
            }).unwrap(),
            renderer_token: "token-1".into(),
            renderer_owner: Some(("client-1".into(), 21)),
            revision: 1,
            initial_input: None,
            initial_sent: true,
            alive: true,
        });
    }
    let owner = ClientContext { client_id: "client-1".into(), generation: 21, owner_client_id: None, owner_generation: None };
    let view = f.host.handle_command_with_client(f.command("hosted-view", OP_SESSION_INSPECT, serde_json::json!({"session_id":session}), serde_json::Value::Null), Some(owner.clone()));
    assert_eq!(view.receipt.result["terminal"]["managed_terminal_id"], "terminal-1");
    assert_eq!(view.receipt.result["terminal"]["hosted_alive"], true);
    assert_eq!(view.receipt.result["terminal"]["renderer_available"], true);
    let attach = f.host.handle_command_with_client(f.command(
        "hosted-attach", OP_TERMINAL_ATTACH,
        serde_json::json!({"session_id":session}), serde_json::json!({"terminal_id":"terminal-1"}),
    ), Some(owner));
    assert_eq!(attach.receipt.outcome, "accepted", "{}", attach.receipt.message);
    assert_eq!(attach.receipt.result["terminal_id"], "terminal-1");
    assert_ne!(attach.receipt.result["renderer_token"], "token-1");
    let pid_before = attach.receipt.result["snapshot"]["pid"].clone();
    let other = ClientContext { client_id: "client-2".into(), generation: 22, owner_client_id: None, owner_generation: None };
    let denied = f.host.handle_command_with_client(f.command(
        "hosted-other", OP_TERMINAL_ATTACH,
        serde_json::json!({"session_id":session}), serde_json::json!({"terminal_id":"terminal-1"}),
    ), Some(other));
    assert_eq!(denied.receipt.code, "stale_client");
    f.host.note_client_gone("client-1");
    f.host.attached_clients.insert("client-2".into(), 22);
    let reattach = f.host.handle_command_with_client(f.command(
        "hosted-reattach", OP_TERMINAL_ATTACH,
        serde_json::json!({"session_id":session}), serde_json::json!({"terminal_id":"terminal-1"}),
    ), Some(ClientContext { client_id: "client-2".into(), generation: 22, owner_client_id: None, owner_generation: None }));
    assert_eq!(reattach.receipt.outcome, "accepted", "{}", reattach.receipt.message);
    assert_eq!(reattach.receipt.result["terminal_id"], "terminal-1");
    assert_eq!(reattach.receipt.result["snapshot"]["pid"], pid_before);
    let token = reattach.receipt.result["renderer_token"].as_str().unwrap().to_string();
    let close = f.host.handle_command_with_client(f.command(
        "hosted-close", OP_TERMINAL_CLOSE,
        serde_json::json!({"session_id":session}), serde_json::json!({"terminal_id":"terminal-1","renderer_token":token}),
    ), Some(ClientContext { client_id: "client-2".into(), generation: 22, owner_client_id: None, owner_generation: None }));
    assert_eq!(close.receipt.outcome, "accepted", "{}", close.receipt.message);
    let after = f.host.handle_command_with_client(f.command("hosted-after", OP_SESSION_INSPECT, serde_json::json!({"session_id":session}), serde_json::Value::Null), Some(ClientContext { client_id: "client-2".into(), generation: 22, owner_client_id: None, owner_generation: None }));
    assert_eq!(after.receipt.result["terminal"]["hosted_alive"], false);
    assert_eq!(after.receipt.result["terminal"]["lease"], "gui");
}

#[test]
fn linked_control_lane_stops_exact_owner_attempt_and_rejects_outsider() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    f.host.attached_clients.insert("client-ordinary".into(), 11);
    f.host.attached_clients.insert("client-control".into(), 12);
    f.host.attached_clients.insert("client-outsider".into(), 13);
    let ordinary = ClientContext {
        client_id: "client-ordinary".into(),
        generation: 11,
        owner_client_id: None,
        owner_generation: None,
    };
    let send = f.host.handle_command_with_client(
        f.command("owner-send", OP_CHAT_SEND, serde_json::json!({"session_id":session}), send_payload("owner task")),
        Some(ordinary),
    );
    assert_eq!(send.receipt.outcome, "accepted", "{}", send.receipt.message);
    let attempt = send.receipt.result["attempt_id"].as_str().unwrap().to_string();
    assert!(matches!(f.native.try_recv().unwrap(), NativeCommand::PromptInput { .. }));
    let control = ClientContext {
        client_id: "client-control".into(),
        generation: 12,
        owner_client_id: Some("client-ordinary".into()),
        owner_generation: Some(11),
    };
    let stop = f.host.handle_command_with_client(
        f.command("owner-stop", OP_CHAT_STOP, serde_json::json!({"session_id":session}), serde_json::json!({"attempt_id":attempt})),
        Some(control),
    );
    assert_eq!(stop.receipt.outcome, "accepted", "{}", stop.receipt.code);
    let stop_effect = f.native.try_recv().unwrap();
    assert!(matches!(&stop_effect, NativeCommand::Cancel { attempt_id } if attempt_id == &attempt), "unexpected Stop effect: {stop_effect:?}");
    assert_eq!(f.host.live.get(&session).unwrap().input_lease, "gui");
    let outsider = ClientContext {
        client_id: "client-outsider".into(),
        generation: 13,
        owner_client_id: Some("client-outsider".into()),
        owner_generation: Some(13),
    };
    let denied = f.host.handle_command_with_client(
        f.command("outside-stop", OP_CHAT_STOP, serde_json::json!({"session_id":session}), serde_json::json!({"attempt_id":"turn-other"})),
        Some(outsider),
    );
    assert_eq!(denied.receipt.code, "stale_client");
    let stale = ClientContext {
        client_id: "client-control".into(),
        generation: 12,
        owner_client_id: Some("client-ordinary".into()),
        owner_generation: Some(10),
    };
    let denied = f.host.handle_command_with_client(
        f.command("stale-stop", OP_CHAT_STOP, serde_json::json!({"session_id":session}), serde_json::json!({"attempt_id":"turn-other"})),
        Some(stale),
    );
    assert_eq!(denied.receipt.code, "stale_client");
}

#[test]
fn steer_acceptance_keeps_the_existing_attempt_and_turn_identity() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    {
        let state = f.host.state.session_mut(&session).unwrap();
        state.in_flight = Some("attempt-live".into());
        state.native_session_id = Some("thread-a".into());
        state.last_sent = Some(crate::model::SentTurn {
            attempt_id: "attempt-live".into(),
            native_thread_id: "thread-a".into(),
            native_turn_id: "turn-old".into(),
            ..Default::default()
        });
    }
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.turn.attempt_id = Some("attempt-live".into());
    }
    f.host.apply_native_bridge_event(&session, NativeBridgeEvent::SteerAccepted {
        request_key: 1,
        attempt_id: "attempt-live".into(),
        origin_id: "origin-steer".into(),
        native_request_id: serde_json::json!(1),
        thread_id: "thread-a".into(),
        turn_id: "turn-same".into(),
        input_sha256: "sha".into(),
        input_bytes: 3,
        frame_sha256: "frame".into(),
        frame_bytes: 4,
    });
    let state = f.host.state.session(&session).unwrap();
    assert_eq!(state.in_flight.as_deref(), Some("attempt-live"));
    let sent = state.last_sent.as_ref().unwrap();
    assert_eq!(sent.attempt_id, "attempt-live");
    assert_eq!(sent.native_turn_id, "turn-same");
    assert_eq!(sent.native_thread_id, "thread-a");
    assert_eq!(f.host.live.get(&session).unwrap().turn.attempt_id.as_deref(), Some("attempt-live"));
}

#[test]
fn hide_display_policy_clears_streamed_and_persisted_body() {
    let mut f = Fixture::new();
    let session = f.session();
    f.host.apply_native(&session, NativeEvent::AssistantDisplay {
        id: "answer-1".into(),
        mode: "show".into(),
        raw: Some("{\"mode\":\"show\"}".into()),
    });
    f.host.apply_native(&session, NativeEvent::AssistantStart { id: "answer-1".into() });
    f.host.apply_native(&session, NativeEvent::AssistantDelta { id: "answer-1".into(), delta: "visible".into() });
    f.host.apply_native(&session, NativeEvent::AssistantDisplay {
        id: "answer-1".into(),
        mode: "hide".into(),
        raw: Some("{\"mode\":\"hide\"}".into()),
    });
    f.host.apply_native(&session, NativeEvent::AssistantDone { id: "answer-1".into(), text: "must not return".into() });
    let message = f.host.state.session(&session).unwrap().messages.iter().find(|message| message.id == "answer-1").unwrap();
    assert_eq!(message.display_mode, "hide");
    assert_eq!(message.display_raw.as_deref(), Some("{\"mode\":\"hide\"}"));
    assert!(message.body.is_empty(), "hidden body returned: {:?}", message.body);
    assert!(f.host.live.get(&session).unwrap().turn.assistant.is_empty());
}

#[test]
fn unknown_display_policy_hides_original_and_keeps_raw() {
    let mut f = Fixture::new();
    let session = f.session();
    f.host.apply_native(&session, NativeEvent::AssistantDisplay {
        id: "answer-unknown".into(),
        mode: "unknown".into(),
        raw: Some("{\"mode\":\"future\"}".into()),
    });
    f.host.apply_native(&session, NativeEvent::AssistantStart { id: "answer-unknown".into() });
    f.host.apply_native(&session, NativeEvent::AssistantDelta { id: "answer-unknown".into(), delta: "must stay hidden".into() });
    f.host.apply_native(&session, NativeEvent::AssistantDone { id: "answer-unknown".into(), text: "must stay hidden".into() });
    let message = f.host.state.session(&session).unwrap().messages.iter().find(|message| message.id == "answer-unknown").unwrap();
    assert_eq!(message.display_mode, "unknown");
    assert_eq!(message.display_raw.as_deref(), Some("{\"mode\":\"future\"}"));
    assert!(message.body.is_empty(), "unknown policy leaked original body: {:?}", message.body);
}

#[test]
fn context_compaction_is_deduplicated_and_ignores_other_thread() {
    let mut f = Fixture::new();
    let session = f.session();
    f.host.state.session_mut(&session).unwrap().native_session_id = Some("thread-a".into());
    let before = f.host.state.session(&session).unwrap().context_generation;
    f.host.apply_native(&session, NativeEvent::ContextCompacted {
        thread_id: "thread-other".into(),
        item_id: "item-1".into(),
        source: "item/completed".into(),
    });
    assert_eq!(f.host.state.session(&session).unwrap().context_generation, before);
    for _ in 0..2 {
        f.host.apply_native(&session, NativeEvent::ContextCompacted {
            thread_id: "thread-a".into(),
            item_id: "item-1".into(),
            source: "item/completed".into(),
        });
    }
    let session_state = f.host.state.session(&session).unwrap();
    assert_eq!(session_state.context_generation, before + 1);
    assert!(session_state.context_lost_reason.contains("item-1"));
}

#[test]
fn bare_gui_send_carries_input_identity_and_fence() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    let reply = f.host.handle_command(f.command(
        "bare-fenced",
        OP_CHAT_SEND,
        serde_json::json!({"session_id":session}),
        send_payload("bare ordinary input"),
    ));
    assert_eq!(reply.receipt.outcome, "accepted", "{}", reply.receipt.message);
    let attempt = reply.receipt.result["attempt_id"].as_str().unwrap().to_string();
    let NativeCommand::PromptInput { attempt_id, memo, mark, fence, input, .. } = f.native.try_recv().unwrap() else {
        panic!("bare GUI send did not use PromptInput");
    };
    assert_eq!(attempt_id, attempt);
    assert_eq!(input.attempt_id, attempt);
    assert!(memo.is_none() && mark.is_none());
    assert!(input.client_generation > 0);
    assert!(fence.check_input(&input).is_ok());
}

#[test]
fn native_bridge_input_and_upstream_helpers_are_bounded() {
    let params = serde_json::json!({
        "input": [
            {"type": "text", "text": "первая"},
            {"type": "text", "text": "вторая"},
            {"type": "image", "text": "not text"}
        ]
    });
    assert_eq!(bridge_input_text(&params), "первая\n\nвторая");
    assert_eq!(native_bridge_upstream("unix://C:/fixture/s.sock"), Some(std::path::PathBuf::from(r"C:\fixture\s.sock")));
    assert!(native_bridge_upstream("").is_none());
}

#[test]
fn e1_empty_model_efforts_are_not_filled_from_the_provider_aggregate() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.catalog.efforts = vec![
            crate::model::Choice { id:"low".into(), label:"low".into(), detail:String::new() },
            crate::model::Choice { id:"high".into(), label:"high".into(), detail:String::new() },
        ];
        live.catalog.models.push(crate::model::ModelChoice {
            id:"no-effort".into(), label:"No effort".into(), detail:String::new(),
            efforts:Vec::new(), default_effort:String::new(),
        });
    }
    {
        let target = f.host.state.session_mut(&session).unwrap();
        target.model = "no-effort".into();
        target.effort = "high".into();
    }
    let reply = f.host.handle_command(f.command(
        "no-effort-send",
        OP_CHAT_SEND,
        serde_json::json!({ "session_id": session }),
        send_payload("синтетический ход"),
    ));
    assert_eq!(reply.receipt.outcome, "rejected", "{}", reply.receipt.message);
    assert!(reply.receipt.message.contains("not offered"), "{}", reply.receipt.message);
    assert!(f.native.try_recv().is_err(), "no provider aggregate effort reached native");
}

#[test]
fn e1_typed_rule_is_prepared_admitted_and_written_as_a_short_memo() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    let state = f.install_e1_memory(&session);

    let plain = f.host.handle_command(f.command(
        "e1-plain",
        OP_CHAT_SEND,
        serde_json::json!({ "session_id": session }),
        send_payload("обычная задача"),
    ));
    assert_eq!(plain.receipt.outcome, "accepted", "{}", plain.receipt.message);
    let prompt = f.next_prompt();
    assert!(prompt.ends_with("обычная задача"), "{prompt}");
    assert!(!prompt.contains("Условие:"), "no rule exists yet: {prompt}");
    assert!(state.lock().unwrap().admits.is_empty());
    let first_origin = f
        .host
        .state
        .session(&session)
        .unwrap()
        .messages
        .iter()
        .find(|message| message.role == "you")
        .unwrap()
        .origin_id
        .clone();
    assert_eq!(first_origin.len(), 36, "origin must be a UUID v4 string");
    f.finish_turn(&session);

    let confirmed = f
        .host
        .handle_command(f.rule_request("e1-confirm", &session, confirm_rule(R1)));
    assert_eq!(confirmed.receipt.outcome, "accepted", "{}", confirmed.receipt.message);
    assert_eq!(confirmed.receipt.result["revision"]["revision"], 1);
    let commit = f
        .host
        .state
        .session(&session)
        .unwrap()
        .messages
        .iter()
        .find(|message| message.author == "ПАМЯТЬ")
        .expect("visible memory commit")
        .body
        .clone();
    assert!(commit.contains("r1"), "{commit}");

    let memo = f.host.handle_command(f.command(
        "e1-memo",
        OP_CHAT_SEND,
        serde_json::json!({ "session_id": session }),
        send_payload("сводка по синтетическим фактам"),
    ));
    assert_eq!(memo.receipt.outcome, "accepted", "{}", memo.receipt.message);
    let attempt = f.host.state.session(&session).unwrap().in_flight.clone().unwrap();
    let prompt = f.next_prompt();
    let memo_block = "Сначала строка «Итог», затем короткие пункты.\nУсловие: во внутрикомандной сводке\nИсключения:\n- для учебного разбора оставляй шаги\n- для писем клиенту сохраняй тон черновика";
    let memo_at = prompt.find(memo_block).unwrap_or_else(|| panic!("memo block missing: {prompt}"));
    let user_at = prompt.rfind("сводка по синтетическим фактам").expect("user text");
    assert!(memo_at < user_at, "memo must precede the user text: {prompt}");
    assert!(prompt.ends_with("сводка по синтетическим фактам"), "{prompt}");
    let user = f
        .host
        .state
        .session(&session)
        .unwrap()
        .messages
        .iter()
        .find(|message| message.id == format!("user-{attempt}"))
        .unwrap();
    assert_eq!(user.body, "сводка по синтетическим фактам", "memo must not rewrite the user origin");
    assert!(!user.body.contains("Итог"));
    assert_ne!(user.origin_id, first_origin, "each accepted input gets its own origin");
    let guard = state.lock().unwrap();
    assert_eq!(guard.prepares.len(), 2, "selection runs on each accepted direct input");
    assert_eq!(guard.admits.len(), 1, "only the turn with a ready memo reaches final admission");
    assert_eq!(guard.admits[0].turn.attempt_id, attempt);
    assert_eq!(guard.admits[0].native.as_ref().unwrap().thread_id, "thread-a");
    assert_eq!(guard.admits[0].turn.owner_epoch, 7);
    assert!(guard.admits[0].turn.client_generation > 0);
    assert_eq!(guard.admits[0].scope, E1Scope::Project { project_id: f.host.state.project_of_session(&session).unwrap().id.clone() });
}

#[test]
fn e1_correction_in_the_same_history_supplies_r2_and_not_r1() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    let state = f.install_e1_memory(&session);
    assert_eq!(
        f.host.handle_command(f.rule_request("e1-confirm", &session, confirm_rule(R1))).receipt.outcome,
        "accepted"
    );
    assert_eq!(
        f.host.handle_command(f.command("e1-first", OP_CHAT_SEND, serde_json::json!({ "session_id": session }), send_payload("первая сводка"))).receipt.outcome,
        "accepted"
    );
    let first = f.next_prompt();
    assert!(first.contains("«Итог»"), "{first}");
    f.finish_turn(&session);

    let target = state.lock().unwrap().current.as_ref().unwrap().0.clone();
    let corrected = f.host.handle_command(f.rule_request(
        "e1-correct",
        &session,
        serde_json::json!({
            "user_text": "Поправка к правилу",
            "change": { "kind": "correct", "target": target, "instruction": R2 }
        }),
    ));
    assert_eq!(corrected.receipt.outcome, "accepted", "{}", corrected.receipt.message);
    assert_eq!(corrected.receipt.result["revision"]["revision"], 2);
    assert_eq!(corrected.receipt.result["previous"]["revision"], 1);
    let commit = f
        .host
        .state
        .session(&session)
        .unwrap()
        .messages
        .iter()
        .find(|message| message.author == "ПАМЯТЬ" && message.body.contains("r2"))
        .expect("visible r2 commit")
        .body
        .clone();
    assert!(commit.contains("ранее r1"), "{commit}");
    let correction = f
        .host
        .state
        .session(&session)
        .unwrap()
        .messages
        .iter()
        .filter(|message| message.meta == "memory_rule" && message.role == "you")
        .last()
        .expect("the correction stays in the same history")
        .body
        .clone();
    assert_eq!(correction, "Поправка к правилу");

    assert_eq!(
        f.host.handle_command(f.command("e1-second", OP_CHAT_SEND, serde_json::json!({ "session_id": session }), send_payload("вторая сводка"))).receipt.outcome,
        "accepted"
    );
    let second = f.next_prompt();
    assert!(second.contains("«Риски»"), "{second}");
    assert!(!second.contains("«Итог»"), "r1 must not be supplied again: {second}");
    assert!(second.contains("во внутрикомандной сводке"), "condition is preserved: {second}");
    assert!(second.contains("для писем клиенту сохраняй тон черновика"), "exception is preserved: {second}");
    let guard = state.lock().unwrap();
    assert_eq!(guard.admits.len(), 2, "the second turn admits only the new revision");
    assert_eq!(guard.current.as_ref().unwrap().0.revision, 2);
}

#[test]
fn e1_withdraw_closes_the_next_admission_and_plain_text_continues() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    let state = f.install_e1_memory(&session);
    assert_eq!(
        f.host.handle_command(f.rule_request("e1-confirm", &session, confirm_rule(R1))).receipt.outcome,
        "accepted"
    );
    let target = state.lock().unwrap().current.as_ref().unwrap().0.clone();
    let withdrawn = f.host.handle_command(f.rule_request(
        "e1-withdraw",
        &session,
        serde_json::json!({ "user_text": "Отзываю правило", "change": { "kind": "withdraw", "target": target } }),
    ));
    assert_eq!(withdrawn.receipt.outcome, "accepted", "{}", withdrawn.receipt.message);
    assert_eq!(withdrawn.receipt.result["status"], "withdrawn");
    assert!(state.lock().unwrap().current.is_none());
    let commit = f
        .host
        .state
        .session(&session)
        .unwrap()
        .messages
        .iter()
        .filter(|message| message.author == "ПАМЯТЬ")
        .last()
        .expect("visible withdraw commit")
        .body
        .clone();
    assert!(commit.contains("Правило отозвано"), "{commit}");

    assert_eq!(
        f.host.handle_command(f.command("e1-after-withdraw", OP_CHAT_SEND, serde_json::json!({ "session_id": session }), send_payload("обычная задача после отзыва"))).receipt.outcome,
        "accepted"
    );
    let prompt = f.next_prompt();
    assert!(prompt.ends_with("обычная задача после отзыва"), "{prompt}");
    assert!(!prompt.contains("Условие:"), "withdrawn rule must not be supplied: {prompt}");
    assert!(state.lock().unwrap().admits.is_empty());
}

#[test]
fn e1_rule_replay_is_idempotent_and_a_changed_payload_conflicts() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    let _state = f.install_e1_memory(&session);
    let mut payload = confirm_rule(R1);
    payload["origin_id"] = serde_json::json!("origin-rule-1");
    let first = f.host.handle_command(f.rule_request("e1-replay-1", &session, payload.clone()));
    assert_eq!(first.receipt.outcome, "accepted");
    let replay = f.host.handle_command(f.rule_request("e1-replay-2", &session, payload.clone()));
    assert_eq!(replay.receipt.outcome, "accepted", "{}", replay.receipt.message);
    assert_eq!(replay.receipt.result["revision"], first.receipt.result["revision"]);
    assert_eq!(
        f.host.state.session(&session).unwrap().messages.iter().filter(|message| message.author == "ПАМЯТЬ").count(),
        1,
        "a replayed event must not duplicate the visible commit"
    );

    let mut conflicting = payload;
    conflicting["change"]["rule"]["instruction"] = serde_json::json!("Сначала строка «Другое».");
    let conflict = f.host.handle_command(f.rule_request("e1-replay-3", &session, conflicting));
    assert_eq!(conflict.receipt.outcome, "rejected");
    assert_eq!(conflict.receipt.code, "conflict");
    assert_eq!(
        f.host.state.session(&session).unwrap().messages.iter().filter(|message| message.author == "ПАМЯТЬ").count(),
        1
    );
}

#[test]
fn e1_admit_gate_rejects_stale_generations_and_an_unconfirmed_thread() {
    let identity = E1TurnIdentity {
        session_id: "session-1".into(),
        attempt_id: "attempt-1".into(),
        origin_id: "origin-1".into(),
        owner_epoch: 7,
        client_generation: 11,
        context_generation: 3,
    };
    let context = E1Context {
        turn: identity.clone(),
        owner_id: "local:fixture".into(),
        cwd: PathBuf::from(r"C:\fixture"),
        scope: E1Scope::NoProject,
        native: None,
    };
    let binding = E1NativeBinding {
        adapter: "codex".into(),
        connection_id: "session-1/11".into(),
        thread_id: "thread-1".into(),
        turn_id: None,
    };
    assert!(e1_admit_gate(&identity, &context, 12, 3, Some(binding.clone())).is_err(), "client generation changed");
    assert!(e1_admit_gate(&identity, &context, 11, 4, Some(binding.clone())).is_err(), "context generation changed");
    assert!(e1_admit_gate(&identity, &context, 11, 3, None).is_err(), "thread is required");
    let unconfirmed = E1NativeBinding { thread_id: String::new(), ..binding.clone() };
    assert!(e1_admit_gate(&identity, &context, 11, 3, Some(unconfirmed)).is_err());
    let admitted = e1_admit_gate(&identity, &context, 11, 3, Some(binding)).unwrap();
    assert_eq!(admitted.native.unwrap().thread_id, "thread-1");
}

#[test]
fn e1_stop_before_send_abandons_the_prepared_memo_and_keeps_history_plain() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    let state = f.install_e1_memory(&session);
    assert_eq!(
        f.host.handle_command(f.rule_request("e1-confirm", &session, confirm_rule(R1))).receipt.outcome,
        "accepted"
    );
    f.host.live.get_mut(&session).unwrap().connected = false;
    let queued = f.host.handle_command(f.command(
        "e1-queued",
        OP_CHAT_SEND,
        serde_json::json!({ "session_id": session }),
        send_payload("отмена до отправки"),
    ));
    assert_eq!(queued.receipt.outcome, "accepted", "{}", queued.receipt.message);
    let attempt = f.host.state.session(&session).unwrap().in_flight.clone().unwrap();
    assert_eq!(state.lock().unwrap().prepares.len(), 1);
    f.no_effect();

    let stop = f.host.handle_command(f.command(
        "e1-stop",
        OP_CHAT_STOP,
        serde_json::json!({ "session_id": session }),
        serde_json::json!({ "attempt_id": attempt }),
    ));
    assert_eq!(stop.receipt.outcome, "accepted");
    assert!(f.host.live.get(&session).unwrap().queued.is_none());
    f.ready_codex(&session);
    f.host.apply_native(&session, NativeEvent::SessionReady { native_id: "thread-a".into() });
    f.host.poll_native();
    f.no_effect();
    let guard = state.lock().unwrap();
    assert!(guard.prepares.len() == 1);
    assert!(guard.admits.is_empty(), "cancelled input must never admit a memo");
    let durable = f.host.state.session(&session).unwrap();
    assert!(durable.in_flight.is_none());
    assert_eq!(durable.messages.iter().find(|message| message.id == format!("user-{attempt}")).unwrap().status, "cancelled");
    assert!(!durable.messages.iter().find(|message| message.id == format!("user-{attempt}")).unwrap().body.contains("Условие:"));
}

#[test]
fn e1_first_native_binding_does_not_stale_the_first_memo() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    let state = f.install_e1_memory(&session);
    // A clean tab: the logical session exists, but no native thread yet.
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.connected = false;
        live.binding_native.clear();
    }
    f.host.state.session_mut(&session).unwrap().native_session_id = None;
    assert_eq!(f.host.state.session(&session).unwrap().context_generation, 0);
    assert_eq!(
        f.host.handle_command(f.rule_request("e1-confirm", &session, confirm_rule(R1))).receipt.outcome,
        "accepted"
    );

    let queued = f.host.handle_command(f.command(
        "e1-first-clean-tab",
        OP_CHAT_SEND,
        serde_json::json!({ "session_id": session }),
        send_payload("первая задача в чистой вкладке"),
    ));
    assert_eq!(queued.receipt.outcome, "accepted", "{}", queued.receipt.message);
    assert!(f.host.live.get(&session).unwrap().queued.is_some());
    assert_eq!(state.lock().unwrap().prepares.len(), 1);

    f.host.apply_native(&session, NativeEvent::SessionReady { native_id: "thread-first".into() });
    f.host.try_send_queued(&session).expect("first binding accepts the queued send");
    let prompt = f.next_prompt();
    assert!(prompt.contains("Условие: во внутрикомандной сводке"), "{prompt}");
    assert!(prompt.ends_with("первая задача в чистой вкладке"), "{prompt}");
    assert_eq!(
        f.host.state.session(&session).unwrap().context_generation, 0,
        "the first binding establishes the context; it does not invalidate it"
    );
    let guard = state.lock().unwrap();
    assert_eq!(guard.admits.len(), 1);
    assert_eq!(guard.admits[0].native.as_ref().unwrap().thread_id, "thread-first");
}

#[test]
fn e1_handshake_client_generation_reaches_the_actor_admission() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    let _state = f.install_e1_memory(&session);
    assert_eq!(
        f.host.handle_command(f.rule_request("e1-confirm", &session, confirm_rule(R1))).receipt.outcome,
        "accepted"
    );
    f.host.attached_clients.insert("client-test".into(), 9);
    let reply = f.host.handle_command_with_client(
        f.command("e1-handshake", OP_CHAT_SEND, serde_json::json!({ "session_id": session }), send_payload("проверка поколения клиента")),
        Some(ClientContext { client_id: "client-test".into(), generation: 9, owner_client_id: None, owner_generation: None }),
    );
    assert_eq!(reply.receipt.outcome, "accepted", "{}", reply.receipt.message);
    let (memo, fence) = match f.native.try_recv().expect("prompt") {
        NativeCommand::PromptInput { memo: Some(memo), fence, .. }
        | NativeCommand::PromptWithMemo { memo, fence, .. } => (memo, fence),
        other => panic!("expected a memo prompt, got {other:?}"),
    };
    assert_eq!(memo.client_generation, 9, "handshake generation, not the native connection epoch");
    assert!(fence.check(&memo).is_ok());
    assert_eq!(
        f.host.live.get(&session).unwrap().e1_client_generation, 9,
        "the session owner records the confirmed client generation"
    );
}

#[test]
fn e1_withdraw_between_admission_and_actor_write_is_fenced() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    let state = f.install_e1_memory(&session);
    assert_eq!(
        f.host.handle_command(f.rule_request("e1-confirm", &session, confirm_rule(R1))).receipt.outcome,
        "accepted"
    );
    assert_eq!(
        f.host.handle_command(f.command("e1-memo", OP_CHAT_SEND, serde_json::json!({ "session_id": session }), send_payload("сводка до отзыва"))).receipt.outcome,
        "accepted"
    );
    let (memo, fence) = match f.native.try_recv().expect("prompt") {
        NativeCommand::PromptInput { memo: Some(memo), fence, .. }
        | NativeCommand::PromptWithMemo { memo, fence, .. } => (memo, fence),
        other => panic!("expected a memo prompt, got {other:?}"),
    };
    assert!(fence.check(&memo).is_ok(), "the memo is current when queued");
    let target = state.lock().unwrap().current.as_ref().unwrap().0.clone();
    let withdrawn = f.host.handle_command(f.rule_request(
        "e1-withdraw-fence",
        &session,
        serde_json::json!({ "user_text": "Отзываю", "change": { "kind": "withdraw", "target": target } }),
    ));
    assert_eq!(withdrawn.receipt.outcome, "accepted", "{}", withdrawn.receipt.message);
    assert!(
        fence.check(&memo).is_err(),
        "a withdrawal between queue and the actor write must drop the memo"
    );
}

#[test]
fn e1_correction_binds_the_last_accepted_reply_without_a_second_user_row() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    let state = f.install_e1_memory(&session);
    assert_eq!(
        f.host.handle_command(f.rule_request("e1-confirm", &session, confirm_rule(R1))).receipt.outcome,
        "accepted"
    );
    let correction = "Замените в сводке первую строку на «Риски».";
    assert_eq!(
        f.host.handle_command(f.command("e1-correction-turn", OP_CHAT_SEND, serde_json::json!({ "session_id": session }), send_payload(correction))).receipt.outcome,
        "accepted"
    );
    let attempt = f.host.state.session(&session).unwrap().in_flight.clone().expect("accepted attempt");
    let origin = f
        .host
        .state
        .session(&session)
        .unwrap()
        .messages
        .iter()
        .rev()
        .find(|message| message.body == correction)
        .expect("ordinary correction row")
        .origin_id
        .clone();
    let target = state.lock().unwrap().current.as_ref().unwrap().0.clone();

    // A rule operation that names another (or no longer current) attempt must
    // not attach to a previous accepted reply.
    let stale = f.host.handle_command(f.rule_request(
        "e1-correct-stale",
        &session,
        serde_json::json!({
            "user_text": "",
            "origin_id": origin.clone(),
            "expected_attempt_id": "turn-not-current",
            "change": { "kind": "correct", "target": target, "instruction": R2 },
        }),
    ));
    assert_eq!(stale.receipt.code, "stale_revision");
    let wrong_origin = f.host.handle_command(f.rule_request(
        "e1-correct-wrong-origin",
        &session,
        serde_json::json!({
            "user_text": "",
            "origin_id": "01234567-0000-4000-8000-000000000000",
            "expected_attempt_id": attempt,
            "change": { "kind": "correct", "target": target, "instruction": R2 },
        }),
    ));
    assert_eq!(wrong_origin.receipt.code, "conflict");
    assert_eq!(state.lock().unwrap().current.as_ref().unwrap().0.revision, 1, "rejected corrections must not change memory");

    let corrected = f.host.handle_command(f.rule_request(
        "e1-correct-bind",
        &session,
        serde_json::json!({
            "user_text": "",
            "origin_id": origin.clone(),
            "expected_attempt_id": attempt,
            "change": { "kind": "correct", "target": target, "instruction": R2 },
        }),
    ));
    assert_eq!(corrected.receipt.outcome, "accepted", "{}", corrected.receipt.message);
    assert_eq!(corrected.receipt.result["revision"]["revision"], 2);
    let session_state = f.host.state.session(&session).unwrap();
    assert_eq!(
        session_state.messages.iter().filter(|message| message.body == correction).count(),
        1,
        "the typed correction must not duplicate the accepted reply"
    );
    let commit = session_state.messages.iter().filter(|message| message.author == "ПАМЯТЬ").last().unwrap();
    assert!(
        commit.meta.contains(&format!("event_id={origin}/correct")),
        "the correction is bound to the same origin: {}",
        commit.meta
    );
    let memory_source = state
        .lock()
        .unwrap()
        .rules
        .iter()
        .rev()
        .find(|rule| matches!(rule.change, E1RuleChange::Correct { .. }))
        .expect("correction reached memory")
        .user_text
        .clone();
    assert_eq!(memory_source, correction, "SQLite-facing source is the exact accepted reply text");
}

#[test]
fn e1_codex_preparation_observes_current_native_context_unknown() {
    let _guard = OBSERVE_ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let saved = std::env::var_os(crate::handoff::E1_OBSERVE_ENV);
    unsafe { std::env::set_var(crate::handoff::E1_OBSERVE_ENV, "1"); }
    let _restore = ObserveEnvGuard(saved);

    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    let _state = f.install_e1_memory(&session);
    assert_eq!(
        f.host.handle_command(f.rule_request("e1-observe-confirm", &session, confirm_rule(R1))).receipt.outcome,
        "accepted"
    );
    let reply = f.host.handle_command(f.command(
        "e1-observe-send",
        OP_CHAT_SEND,
        serde_json::json!({ "session_id": session }),
        send_payload("наблюдаемая подготовка"),
    ));
    assert_eq!(reply.receipt.outcome, "accepted", "{}", reply.receipt.message);
    let prompt = f.next_prompt();
    assert!(prompt.contains("Условие: во внутрикомандной сводке"), "unknown context must not skip the memo: {prompt}");
    let log = std::fs::read_to_string(f.host.home.join("e1-observe.jsonl")).unwrap();
    let records: Vec<serde_json::Value> = log.lines().filter_map(|line| serde_json::from_str(line).ok()).collect();
    let prepared = records.iter().find(|record| record["stage"] == "prepared").expect("prepared event");
    assert_eq!(prepared["reason"], "current-native-context-unknown");
    let admitted = records.iter().find(|record| record["stage"] == "admitted").expect("admitted event");
    assert_eq!(admitted["reason"], "current-native-context-unknown");
}

impl Fixture {
    fn new_fixture_session(
        &mut self,
        state: Arc<std::sync::Mutex<E1FixtureState>>,
        thread: &str,
    ) -> (String, Receiver<NativeCommand>) {
        let session = self.host.state.new_session("codex").unwrap();
        let project = self.host.state.project_of_session(&session).unwrap().clone();
        let (backend, native) = Backend::test_channel();
        let mut live = LiveSession::new(&self.host.home, self.host.e1_memory_epoch.clone(), self.host.e1_gate.clone());
        live.backend = Some(backend);
        live.backend_started = true;
        live.connected = true;
        live.connection_epoch = 11;
        live.binding_provider = "codex".into();
        live.binding_policy = "unspecified".into();
        live.binding_native = thread.into();
        live.binding_cwd = project.path.clone();
        live.effective_model = "fixture-model".into();
        live.effective_effort = "low".into();
        live.scope_confirmed = true;
        live.scope_kind = ScopeKind::ReadOnly { root: PathBuf::from(&project.path) };
        live.catalog.models.push(crate::model::ModelChoice {
            id: "fixture-model".into(), label: "Fixture".into(), detail: String::new(),
            efforts: vec![crate::model::Choice {
                id: "low".into(), label: "low".into(), detail: String::new(),
            }],
            default_effort: "low".into(),
        });
        live.e1_fixture = Some(Box::new(E1FixtureMemory { state: state.clone() }));
        live.e1_withdrawal_fixture = Some(Box::new(E1FixtureMemory { state: state.clone() }));
        live.e1_candidate_fixture = Some(Box::new(E1FixtureMemory { state }));
        self.host.live.insert(session.clone(), live);
        let target = self.host.state.session_mut(&session).unwrap();
        target.native_session_id = Some(thread.into());
        target.model = "fixture-model".into();
        target.effort = "low".into();
        (session, native)
    }
}

#[test]
fn e1_memory_state_exposes_the_rule_address_to_another_tab() {
    let mut f = Fixture::new();
    let source = f.attached_primary();
    f.ready_codex(&source);
    let state = f.install_e1_memory(&source);
    assert_eq!(
        f.host.handle_command(f.rule_request("e1-confirm-source", &source, confirm_rule(R1))).receipt.outcome,
        "accepted"
    );
    let (verification, _native) = f.new_fixture_session(state.clone(), "thread-verification");
    let reply = f.host.handle_command(f.command(
        "e1-state-verification",
        OP_MEMORY_STATE,
        serde_json::json!({ "session_id": verification }),
        serde_json::Value::Null,
    ));
    assert_eq!(reply.receipt.outcome, "accepted", "{}", reply.receipt.message);
    assert_eq!(reply.receipt.result["kind"], "rule");
    assert_eq!(reply.receipt.result["revisions"][0]["memory_id"], "mem-1");
    assert_eq!(reply.receipt.result["revisions"][0]["revision"], 1);
}

#[test]
fn e1_memory_state_candidates_are_unique_ambiguous_or_truncated() {
    let mut f = Fixture::new();
    let source = f.attached_primary();
    f.ready_codex(&source);
    let state = f.install_e1_memory(&source);
    let memory = |id: &str, instruction: &str| fractal_mem::E1RuleCandidate {
        revision: fractal_mem::E1Revision {
            source_id: "source".into(),
            memory_id: id.into(),
            revision: 2,
        },
        instruction: instruction.into(),
        condition: "when asked".into(),
        exceptions: vec![],
    };
    {
        let mut state = state.lock().unwrap();
        state.candidates = vec![memory("mem-A", "Rule A"), memory("mem-B", "Rule B")];
    }
    let query = |f: &mut Fixture, id: &str, content: &str| f.host.handle_command(f.command(
        id, OP_MEMORY_STATE, serde_json::json!({"session_id": source}),
        serde_json::json!({"content": content}),
    ));
    let a = query(&mut f, "candidate-a", "Rule A");
    assert_eq!(a.receipt.outcome, "accepted", "{}", a.receipt.message);
    assert_eq!(a.receipt.result["candidates_complete"], true);
    assert_eq!(a.receipt.result["candidates"].as_array().unwrap().len(), 2);
    assert_eq!(a.receipt.result["withdraw_match"], "unique");
    assert_eq!(a.receipt.result["withdraw_target"]["memory_id"], "mem-A");
    assert_eq!(a.receipt.result["withdraw_target"]["revision"], 2);
    let b = query(&mut f, "candidate-b", "Rule B");
    assert_eq!(b.receipt.result["withdraw_target"]["memory_id"], "mem-B");
    let ambiguous = query(&mut f, "candidate-ambiguous", "Rule");
    assert_eq!(ambiguous.receipt.result["withdraw_match"], "ambiguous");
    assert!(ambiguous.receipt.result["withdraw_target"].is_null());
    state.lock().unwrap().candidates_truncated = true;
    let truncated = query(&mut f, "candidate-truncated", "Rule");
    assert_eq!(truncated.receipt.result["candidates_complete"], false);
    assert!(truncated.receipt.result["candidates"].as_array().unwrap().is_empty());
    assert_eq!(truncated.receipt.result["withdraw_match"], "truncated");
    assert!(truncated.receipt.result["withdraw_target"].is_null());
}

#[test]
fn e1_memory_state_missing_store_is_an_error_not_empty_candidates() {
    let mut f = Fixture::new();
    let source = f.attached_primary();
    f.ready_codex(&source);
    let reply = f.host.handle_command(f.command(
        "candidate-missing-store", OP_MEMORY_STATE,
        serde_json::json!({"session_id": source}), serde_json::json!({"content": "Rule"}),
    ));
    assert_eq!(reply.receipt.code, "memory_unavailable");
}

#[test]
fn e1_withdraw_in_another_tab_fences_a_queued_memo() {
    let mut f = Fixture::new();
    let source = f.attached_primary();
    f.ready_codex(&source);
    let state = f.install_e1_memory(&source);
    assert_eq!(
        f.host.handle_command(f.rule_request("e1-confirm", &source, confirm_rule(R1))).receipt.outcome,
        "accepted"
    );
    let target = state.lock().unwrap().current.as_ref().unwrap().0.clone();
    let (verification, mut native) = f.new_fixture_session(state.clone(), "thread-b");
    assert_eq!(
        f.host.handle_command(f.command("e1-memo-b", OP_CHAT_SEND, serde_json::json!({ "session_id": verification }), send_payload("сводка в другой вкладке"))).receipt.outcome,
        "accepted"
    );
    let (memo, fence) = match native.try_recv().expect("memo prompt") {
        NativeCommand::PromptInput { memo: Some(memo), fence, .. }
        | NativeCommand::PromptWithMemo { memo, fence, .. } => (memo, fence),
        other => panic!("expected a memo prompt, got {other:?}"),
    };
    assert!(fence.check(&memo).is_ok());
    let withdrawn = f.host.handle_command(f.rule_request(
        "e1-withdraw-other-tab",
        &source,
        serde_json::json!({ "user_text": "Отзываю", "change": { "kind": "withdraw", "target": target } }),
    ));
    assert_eq!(withdrawn.receipt.outcome, "accepted", "{}", withdrawn.receipt.message);
    assert!(fence.check(&memo).is_err(), "a withdrawal in another tab must invalidate the queued memo");
}

#[test]
fn e1_input_owner_leave_before_write_drops_only_the_memo() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    let state = f.install_e1_memory(&session);
    assert_eq!(
        f.host.handle_command(f.rule_request("e1-confirm", &session, confirm_rule(R1))).receipt.outcome,
        "accepted"
    );
    f.host.live.get_mut(&session).unwrap().connected = false;
    f.host.attached_clients.insert("client-owner".into(), 9);
    let reply = f.host.handle_command_with_client(
        f.command("e1-owner-queued", OP_CHAT_SEND, serde_json::json!({ "session_id": session }), send_payload("сводка после ухода владельца")),
        Some(ClientContext { client_id: "client-owner".into(), generation: 9, owner_client_id: None, owner_generation: None }),
    );
    assert_eq!(reply.receipt.outcome, "accepted", "{}", reply.receipt.message);
    assert!(f.host.live.get(&session).unwrap().queued.is_some());
    f.host.note_client_gone("client-owner");
    f.ready_codex(&session);
    f.host.try_send_queued(&session).expect("ordinary send continues");
    let prompt = f.next_prompt();
    assert!(prompt.ends_with("сводка после ухода владельца"), "{prompt}");
    assert!(!prompt.contains("Условие:"), "the memo must drop, the ordinary turn stays: {prompt}");
    assert!(state.lock().unwrap().admits.is_empty(), "the stale memo reached memory admission");
}

#[test]
fn terminal_lease_blocks_gui_input_until_returned() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    f.ready_codex(&session);
    let endpoint = "unix://C:/fixture/s.sock";
    f.host.live.get_mut(&session).unwrap().socket_endpoint = endpoint.into();
    let lease = f.host.handle_command(f.command(
        "tui-lease",
        OP_TERMINAL_LEASE,
        serde_json::json!({"session_id": session}),
        serde_json::json!({"owner":"terminal","endpoint":endpoint,"thread_id":"thread-a"}),
    ));
    assert_eq!(lease.receipt.outcome, "accepted", "{}", lease.receipt.message);
    let blocked = f.host.handle_command(f.command(
        "gui-blocked", OP_CHAT_SEND, serde_json::json!({"session_id": session}), send_payload("gui must wait"),
    ));
    assert_eq!(blocked.receipt.code, "lease_held");
    assert!(f.host.state.session(&session).unwrap().in_flight.is_none());
    let back = f.host.handle_command(f.command(
        "gui-lease", OP_TERMINAL_LEASE, serde_json::json!({"session_id": session}),
        serde_json::json!({"owner":"gui","endpoint":endpoint}),
    ));
    assert_eq!(back.receipt.outcome, "accepted", "{}", back.receipt.message);
    let allowed = f.host.handle_command(f.command(
        "gui-ok", OP_CHAT_SEND, serde_json::json!({"session_id": session}), send_payload("gui resumes"),
    ));
    assert_eq!(allowed.receipt.outcome, "accepted", "{}", allowed.receipt.message);
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.host.server.stop();
    }
}

#[test]
fn stale_host_epoch_refuses_before_journal_or_effect() {
    let mut f = Fixture::new();
    let session = f.session();
    let before = std::fs::read(f.host.home.join("command-journal-v1.jsonl")).unwrap();
    let mut request = f.command("stale-epoch", OP_DRAFT_SET,
        serde_json::json!({"session_id":session}), serde_json::json!({"text":"must not persist","expected_draft_revision":0,"client_edit_id":"stale"}));
    request.expected_epoch = Some(6);
    let reply = f.host.handle_command(request);
    assert_eq!(reply.receipt.code, "stale_epoch");
    assert!(f.host.state.session(&session).unwrap().draft.is_empty());
    assert_eq!(std::fs::read(f.host.home.join("command-journal-v1.jsonl")).unwrap(), before);
    f.no_effect();
}

#[test]
fn durable_presend_reopen_and_missing_viewer_cache_never_resends() {
    let mut f = Fixture::new();
    let request = f.command("possibly-sent", OP_CHAT_SEND,
        serde_json::json!({"session_id":f.session()}), serde_json::json!({"text":"one intent","expected_draft_revision":0,"expected_config_revision":0,"client_edit_id":"e","attachment_refs":[]}));
    let mut presend = CommandReceipt::accepted(&request.request_id, &request.op, 0, "possibly sent");
    presend.outcome = "unknown".into();
    presend.code = "presend".into();
    f.host.persist_receipt(&presend, &target_hash(&request), &payload_hash(&request)).unwrap();
    // The durable journal survives a missing/pruned viewer receipt cache and a reopen.
    f.host.state.receipts.clear();
    f.host.journal = crate::journal::Journal::open(&f.host.home, false).unwrap();
    let reply = f.host.handle_command(request.clone());
    assert_eq!(reply.receipt.outcome, "unknown");
    assert_eq!(reply.receipt.code, "presend");
    assert!(f.host.state.session(&f.session()).unwrap().in_flight.is_none());
    assert!(f.host.state.session(&f.session()).unwrap().messages.is_empty());
    let mut changed = request;
    changed.payload = serde_json::json!({"text":"different intent","expected_draft_revision":0,"expected_config_revision":0,"client_edit_id":"e2","attachment_refs":[]});
    assert_eq!(f.host.handle_command(changed).receipt.code, "request_id_conflict");
    f.no_effect();
}

#[test]
fn final_receipt_replay_does_not_reapply_after_newer_draft_or_cache_loss() {
    let mut f = Fixture::new();
    let target = serde_json::json!({"session_id":f.session()});
    let first = f.command("draft-first", OP_DRAFT_SET, target.clone(), serde_json::json!({"text":"first","expected_draft_revision":0,"client_edit_id":"1"}));
    assert_eq!(f.host.handle_command(first.clone()).receipt.outcome, "accepted");
    let second = f.command("draft-second", OP_DRAFT_SET, target, serde_json::json!({"text":"newer","expected_draft_revision":1,"client_edit_id":"2"}));
    assert_eq!(f.host.handle_command(second).receipt.outcome, "accepted");
    f.host.state.receipts.clear();
    f.host.journal = crate::journal::Journal::open(&f.host.home, false).unwrap();
    assert_eq!(f.host.handle_command(first.clone()).receipt.outcome, "accepted");
    assert_eq!(f.host.state.session(&f.session()).unwrap().draft, "newer");
    let mut conflict = first;
    conflict.op = OP_CHAT_SEND.into();
    assert_eq!(f.host.handle_command(conflict).receipt.code, "request_id_conflict");
    f.no_effect();
}

#[test]
fn work_start_source_session_from_another_exact_project_never_issues() {
    let mut f = Fixture::new();
    let source = f.session();
    let other = f._dir.path().join("project-b");
    std::fs::create_dir(&other).unwrap();
    f.host.state.ensure_project(&std::fs::canonicalize(other).unwrap());
    let project_id = f.host.state.active_project.clone().unwrap();
    let request = f.command("wrong-source-project", OP_WORK_START, serde_json::Value::Null,
        serde_json::json!({"project_id":project_id,"from_session":source,"goal":"bounded goal"}));
    let reply = f.host.handle_command(request);
    assert_eq!(reply.receipt.code, "target_mismatch");
    assert!(f.host.state.works.is_empty());
    assert!(f.host.admitting_project.is_none());
    f.no_effect();
}

#[test]
fn delayed_issued_for_old_intent_cannot_bind_or_run_the_new_goal() {
    let mut f = Fixture::new();
    let source = f.session();
    let project = f.host.state.active_project.clone().unwrap();
    f.host.state.session_mut(&source).unwrap().native_session_id = Some("thread-a".into());
    f.host.state.session_mut(&source).unwrap().session_trust = true;
    f.host.live.get_mut(&source).unwrap().binding_native = "thread-a".into();
    f._bridge_events.send(BridgeEvent::Issued {
        request_id: "old-timed-out-intent".into(), work_id:"old-work".into(),
        revision:1, grant_id:"old-grant".into(),
    }).unwrap();
    f._bridge_events.send(BridgeEvent::Issued {
        request_id: "new-intent".into(), work_id:"new-work".into(),
        revision:1, grant_id:"new-grant".into(),
    }).unwrap();
    let request = f.command("new-intent", OP_WORK_START, serde_json::Value::Null,
        serde_json::json!({"project_id":project,"from_session":source,"goal":"only the new exact goal"}));
    let reply = f.host.handle_command(request);
    assert_eq!(reply.receipt.outcome, "accepted", "{}", reply.receipt.message);
    assert_eq!(reply.receipt.result["work_id"], "new-work");
    assert_eq!(f.host.state.works.len(), 1);
    let current = f.host.state.work("new-work").unwrap();
    assert_eq!(current.request_id, "new-intent");
    assert_eq!(current.goal, "only the new exact goal");
    assert_eq!(current.mode, MODE_ADDRESSED_RETURN_V1);
    assert_eq!(current.session_id, source);
    assert_eq!(f.host.state.session(&source).unwrap().mode, MODE_CHAT);
    assert!(f.host.state.session(&source).unwrap().work_id.is_none());
    assert_eq!(f.host.state.iter_sessions().count(), 1);
    assert!(f.host.state.work("old-work").is_none());
    match f.bridge_commands.try_recv().unwrap() {
        BridgeCommand::Issue(issued) => {
            assert_eq!(issued.request_id, "new-intent");
            assert_eq!(issued.goal, "only the new exact goal");
        }
        other => panic!("unexpected bridge command: {other:?}"),
    }
    assert!(matches!(f.bridge_commands.try_recv().unwrap(), BridgeCommand::Run { work_id, .. } if work_id=="new-work"));
    f.no_effect();
}

#[test]
fn future_control_refuses_startup_before_state_journal_or_default_project_effect() {
    let dir = tempfile::tempdir().unwrap();
    let home = ipc::canonical_home(&dir.path().join("authority")).unwrap();
    let project = dir.path().join("existing-project");
    std::fs::create_dir(&project).unwrap();
    let project = std::fs::canonicalize(project).unwrap();
    let mut state = AppState::default_for(&project);
    state.new_session("codex").unwrap();
    state.host_epoch_last = 8;
    store::save(&home, &state).unwrap();
    // Create only this fixture's SQL store; no Runtime or native process exists.
    {
        let owner = fractal_control::authority::Owner::open(&home).unwrap();
        owner.store().raw_conn().execute("UPDATE meta SET value='999' WHERE key='schema'", []).unwrap();
    }
    let original_state = std::fs::read(store::state_path(&home)).unwrap();
    let original_control = std::fs::read(home.join("control.db")).unwrap();
    let absent_project = dir.path().join("must-not-be-created");
    assert!(!home.join("command-journal-v1.jsonl").exists());
    assert!(run(HostOptions { home:home.clone(), cwd:Some(absent_project.clone()), recovery_grace: Duration::from_secs(1) }).is_err());
    assert_eq!(std::fs::read(store::state_path(&home)).unwrap(), original_state);
    assert_eq!(std::fs::read(home.join("control.db")).unwrap(), original_control);
    assert!(!home.join("command-journal-v1.jsonl").exists());
    assert!(!absent_project.exists());
}

#[test]
fn stale_work_stop_and_old_work_session_cannot_stop_current_work() {
    let mut f = Fixture::new();
    let (old_session, _, stop) = f.two_works();
    let cases = [
        f.command("old-work", OP_WORK_STOP, serde_json::json!({"work_id":"work-a"}), serde_json::Value::Null),
        f.command("old-work-session", OP_CHAT_STOP, serde_json::json!({"session_id":old_session}), serde_json::json!({"attempt_id":"attempt-a"})),
        f.command("missing-work-target", OP_WORK_STOP, serde_json::Value::Null, serde_json::Value::Null),
        f.command("stale-current-attempt", OP_WORK_STOP, serde_json::json!({"work_id":"work-b"}), serde_json::json!({"attempt_id":"attempt-a"})),
        f.command("stale-current-revision", OP_WORK_STOP, serde_json::json!({"work_id":"work-b"}), serde_json::json!({"revision":0})),
    ];
    for request in cases {
        let reply = f.host.handle_command(request);
        assert_eq!(reply.receipt.outcome, "rejected", "{}", reply.receipt.message);
        assert!(!stop.load(Ordering::SeqCst), "a stale target cancelled another native actor");
        let current = f.host.state.work("work-b").unwrap();
        assert_eq!(current.stage, "worker_running");
        assert!(current.facts.is_empty());
    }
    f.no_effect();
}

#[test]
fn current_exact_work_stop_is_accepted_without_revoking_the_grant() {
    let mut f = Fixture::new();
    let (_, current_session, stop) = f.two_works();
    let request = f.command("current-stop", OP_WORK_STOP, serde_json::json!({"work_id":"work-b"}),
        serde_json::json!({"revision":1,"attempt_id":"attempt-b"}));
    assert_eq!(f.host.handle_command(request).receipt.outcome, "accepted");
    assert!(stop.load(Ordering::SeqCst));
    let current = f.host.state.work("work-b").unwrap();
    assert!(current.revoke_requested_at_ms.is_none());
    assert!(current.revoke_adopted_at_ms.is_none());
    assert!(current.terminal_at_ms.is_none());
    assert!(current.facts.iter().any(|fact| fact.label == "Stop"));
    assert_eq!(f.host.work_session.as_deref(), Some(current_session.as_str()));
    f.no_effect();
}

#[test]
fn permission_from_old_connection_does_not_consume_current_request() {
    let mut f = Fixture::new();
    let session = f.session();
    f.host.live.get_mut(&session).unwrap().permissions.push_back(PermissionRequest {
        id: "permission-1".into(), title: "fixture".into(), detail: "fixture".into(),
        options: vec![crate::backend::PermissionOption { id:"once".into(), label:"Once".into(), kind:"allow_once".into() }],
    });
    let request = f.command("old-permission-epoch", OP_CHAT_PERMISSION, serde_json::json!({"session_id":session}),
        serde_json::json!({"permission_id":"permission-1","option":"once","connection_epoch":10}));
    assert_eq!(f.host.handle_command(request).receipt.code, "stale_connection");
    let live = f.host.live.get(&session).unwrap();
    assert_eq!(live.permissions.len(), 1);
    assert!(live.permission_replies.is_empty());
    f.no_effect();
    let request = f.command("current-permission-epoch", OP_CHAT_PERMISSION, serde_json::json!({"session_id":session}),
        serde_json::json!({"permission_id":"permission-1","option":"once","connection_epoch":11}));
    assert_eq!(f.host.handle_command(request.clone()).receipt.outcome, "accepted");
    assert!(matches!(f.native.try_recv().unwrap(), NativeCommand::Permission { id, option } if id=="permission-1" && option=="once"));
    f.host.state.receipts.clear();
    assert_eq!(f.host.handle_command(request).receipt.outcome, "accepted");
    let second = f.command("duplicate-permission-new-id", OP_CHAT_PERMISSION, serde_json::json!({"session_id":session}),
        serde_json::json!({"permission_id":"permission-1","option":"once","connection_epoch":11}));
    assert_eq!(f.host.handle_command(second).receipt.code, "possibly_sent");
    assert_eq!(f.host.live.get(&session).unwrap().permissions.len(), 1);
    f.no_effect();
}

#[test]
fn work_projection_keeps_result_delivery_and_terminal_evidence_distinct() {
    // These are consumer outcomes, not a traversal of implementation branches.
    let cases = [
        (false, None, Some("failed"), true, "continued", false, Some("failed")),
        (false, None, Some("unknown"), true, "continued", false, Some("unknown")),
        (false, None, Some("unknown_after_crash"), true, "observed", false, Some("unknown")),
        (false, None, Some("unsupported_future_terminal"), true, "continued", false, Some("unknown")),
        (false, None, None, true, "continued", false, Some("unknown")),
        (false, None, Some("cancelled"), true, "continued", false, Some("stopped")),
        (false, None, Some("completed"), true, "continued", false, Some("continuation_terminal")),
        (false, None, Some("completed"), false, "continued", false, Some("unknown")),
        (false, None, None, false, "continued", false, Some("unknown")),
        (false, Some("partial"), Some("completed"), true, "continued", false, Some("partial")),
        (false, Some("failed"), Some("completed"), true, "continued", false, Some("failed")),
        (false, Some("stale_revoked"), Some("completed"), true, "continued", false, Some("stale_revoked")),
        (false, Some("stale_revision"), Some("completed"), true, "continued", false, Some("stale_revision")),
        (false, None, None, false, "accepted", false, Some("native_accepted")),
        (false, None, None, false, "observed", false, Some("output_observed")),
        (false, None, None, false, "accepted", true, Some("unknown")),
        (true, Some("useful"), Some("completed"), true, "continued", false, Some("revoke_adopted")),
    ];
    for (revoked, result, continuation, ended, delivery, attempt_unknown, expected) in cases {
        assert_eq!(classified_work_stage(revoked, result, continuation, ended, delivery, attempt_unknown), expected,
            "result={result:?}, continuation={continuation:?}, ended={ended}, delivery={delivery}");
    }
}

#[test]
fn missing_journal_on_initialized_home_refuses_before_mutation() {
    let dir = tempfile::tempdir().unwrap();
    let home = ipc::canonical_home(&dir.path().join("authority")).unwrap();
    let project = dir.path().join("existing-project");
    std::fs::create_dir(&project).unwrap();
    let mut state = AppState::default_for(&std::fs::canonicalize(project).unwrap());
    state.new_session("codex").unwrap();
    state.host_epoch_last = 1;
    store::save(&home, &state).unwrap();
    let before = std::fs::read(store::state_path(&home)).unwrap();
    let absent_project = dir.path().join("must-not-be-created");
    assert!(run(HostOptions { home:home.clone(), cwd:Some(absent_project.clone()), recovery_grace: Duration::from_secs(1) }).is_err());
    assert_eq!(std::fs::read(store::state_path(&home)).unwrap(), before);
    assert!(!home.join("command-journal-v1.jsonl").exists());
    assert!(!home.join("control.db").exists());
    assert!(!store::lock_path(&home).exists());
    assert!(!absent_project.exists());
}

#[test]
fn closing_starts_without_erasing_a_busy_attempt_or_permission() {
    let mut f = Fixture::new();
    let session = f.session();
    let live = f.host.live.get_mut(&session).unwrap();
    live.turn.attempt_id = Some("attempt-live".into());
    live.turn.pending_attempt = Some("attempt-live".into());
    live.permissions.push_back(crate::backend::PermissionRequest { id: "perm-1".into(), title: "Allow".into(), detail: "fixture".into(), options: vec![] });
    f.host.state.session_mut(&session).unwrap().in_flight = Some("attempt-live".into());
    f.host.no_clients_since = Some(Instant::now() - Duration::from_secs(31 * 60));
    f.host.update_idle_grace();
    assert!(f.host.live.get(&session).unwrap().backend.is_some());
    assert!(f.host.live.get(&session).unwrap().busy());
    assert_eq!(f.host.live.get(&session).unwrap().permissions.len(), 1);
    assert_eq!(f.host.state.session(&session).unwrap().in_flight.as_deref(), Some("attempt-live"));
    assert!(f.host.closing_since.is_some(), "last client starts Closing");
    assert!(!f.host.shutdown, "Closing grace retains the exact attempt/unknown");
    assert!(matches!(f.native.try_recv().unwrap(), NativeCommand::Cancel { attempt_id } if attempt_id == "attempt-live"));
    let select = f.command("reopen", OP_SESSION_SELECT, serde_json::json!({"session_id": session}), serde_json::Value::Null);
    assert_eq!(f.host.handle_command(select).receipt.outcome, "accepted");
    f.no_effect();
}

#[test]
fn native_terminal_summary_does_not_detach_the_still_owned_coordinator() {
    let mut f = Fixture::new();
    f.two_works();
    f.host.state.work_mut("work-b").unwrap().terminal_at_ms = Some(now_ms());
    f.host.no_clients_since = Some(Instant::now() - IDLE_GRACE - Duration::from_secs(1));
    f.host.update_idle_grace();
    assert!(!f.host.shutdown, "observer terminal summary ended the host before Bridge::Finished adoption");
    let shutdown = f.command("early-shutdown", OP_SHUTDOWN, serde_json::Value::Null, serde_json::Value::Null);
    assert_eq!(f.host.handle_command(shutdown).receipt.code, "busy");
    f.no_effect();
}

#[test]
fn stop_before_handshake_cancels_the_local_queue_and_cannot_later_send_prompt() {
    let mut f = Fixture::new();
    let session = f.session();
    f.host.live.get_mut(&session).unwrap().connected = false;
    {let source=f.host.state.session_mut(&session).unwrap();source.draft="keep my queued draft".into();source.draft_edit_id="q".into();}
    let request = f.command("queued-before-handshake", OP_CHAT_SEND,
        serde_json::json!({"session_id":session}), serde_json::json!({"text":"keep my queued draft","expected_draft_revision":0,"expected_config_revision":0,"client_edit_id":"q","attachment_refs":[]}));
    assert_eq!(f.host.handle_command(request).receipt.outcome, "accepted");
    let attempt = f.host.state.session(&session).unwrap().in_flight.clone().unwrap();
    assert!(f.host.live.get(&session).unwrap().queued.is_some());
    f.no_effect();
    let stop = f.command("stop-local-queue", OP_CHAT_STOP, serde_json::json!({"session_id":session}),
        serde_json::json!({"attempt_id":attempt}));
    assert_eq!(f.host.handle_command(stop).receipt.outcome, "accepted");
    assert!(f.host.live.get(&session).unwrap().queued.is_none());
    assert!(!f.host.live.get(&session).unwrap().busy());
    let durable = f.host.state.session(&session).unwrap();
    assert!(durable.in_flight.is_none());
    assert_eq!(durable.draft, "keep my queued draft");
    assert_eq!(durable.messages.iter().find(|m| m.id==format!("user-{attempt}")).unwrap().status, "cancelled");
    f.host.apply_native(&session, NativeEvent::SessionReady { native_id:"fixture-handshake-after-stop".into() });
    f.host.apply_native(&session, NativeEvent::Catalog {
        provider:"codex".into(),
        models:vec![crate::model::ModelChoice { id:"fixture-model".into(), label:"Fixture".into(),
            detail:String::new(), efforts:vec![], default_effort:String::new() }],
        efforts:vec![], current_model:"fixture-model".into(), current_effort:String::new(), observed: false,
    });
    f.host.poll_native();
    f.no_effect();
}

fn mode_view(id: &str, supported: bool) -> crate::presentation::CapabilityView {
    crate::presentation::CapabilityView {
        id: id.into(),
        label: id.into(),
        supported,
        enforcement: "native".into(),
        reason: None,
    }
}

fn offered_mode(id: &str) -> crate::backend::OfferedMode {
    crate::backend::OfferedMode {
        id: id.into(),
        name: id.into(),
        description: String::new(),
    }
}

#[test]
fn modes_prefer_observed_route_and_do_not_infer_permission_scope() {
    let mut f = Fixture::new();
    let session = f.session();
    f.host.apply_native(&session, NativeEvent::Modes {
        current_id: "ask".into(),
        available: vec![offered_mode("ask"), offered_mode("code")],
        route: "session/set_mode".into(),
    });
    {
        let live = f.host.live.get(&session).unwrap();
        assert_eq!(live.effective_mode, "ask");
        assert_eq!(live.mode_route, "session/set_mode");
        assert_eq!(live.modes.len(), 2);
        assert!(live.modes.iter().all(|mode| mode.supported));
        assert!(!live.scope_confirmed, "a mode label must not become a permission scope");
    }
    assert!(f.host.mode_request_supported(&session, "codex", "code"));
    assert!(!f.host.mode_request_supported(&session, "codex", "legacy-stale"));
    // A current-mode observation does not turn an unoffered id into a route.
    f.host.apply_native(&session, NativeEvent::ModeCurrent { id: "legacy-stale".into() });
    assert_eq!(f.host.config_view(&session).effective_mode.as_deref(), Some("legacy-stale"));
    assert!(!f.host.mode_request_supported(&session, "codex", "legacy-stale"));
    // Empty carrier data is "no data", not an inferred menu. The only row the
    // consumer may show for Codex is its own unconfirmed scope fallback.
    f.host.apply_native(&session, NativeEvent::Modes {
        current_id: String::new(), available: Vec::new(), route: String::new(),
    });
    let view = f.host.config_view(&session);
    assert!(view.modes.iter().all(|mode| mode.id != "ask" && mode.id != "code"),
        "the label menu was inferred without a carrier: {:?}", view.modes);
    assert!(view.modes.iter().all(|mode| !mode.supported));
    assert_eq!(view.effective_mode, None);
    assert!(!f.host.mode_request_supported(&session, "codex", "ask"));
}

#[test]
fn mode_choice_uses_the_observed_id_and_effective_only_after_observation() {
    let mut f = Fixture::new();
    let session = f.session();
    f.ready_codex(&session);
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.modes = vec![mode_view("opaque.mode", true)];
        live.mode_route = "session/set_config_option".into();
    }
    let config = f.command("mode-config", OP_CHAT_CONFIG, serde_json::json!({"session_id": session}),
        serde_json::json!({"expected_config_revision": 0, "mode": "opaque.mode"}));
    assert_eq!(f.host.handle_command(config).receipt.outcome, "accepted");
    let mut commands = Vec::new();
    while let Ok(command) = f.native.try_recv() { commands.push(command); }
    assert!(commands.iter().any(|command| matches!(command,
        NativeCommand::SetMode { mode_id } if mode_id == "opaque.mode")),
        "the exact observed id was not sent: {commands:?}");
    assert!(!commands.iter().any(|command| matches!(command,
        NativeCommand::PromptInput { .. } | NativeCommand::Prompt { .. } | NativeCommand::SlashPrompt { .. })),
        "a mode request started a model turn");
    // A request is not an observation: the effective mode stays unknown until
    // the carrier reports its current value.
    assert_eq!(f.host.config_view(&session).effective_mode, None);
    assert!(f.host.live.get(&session).unwrap().mode_pending);
    f.host.apply_native(&session, NativeEvent::ModePending(false));
    f.host.apply_native(&session, NativeEvent::ModeCurrent { id: "opaque.mode".into() });
    assert_eq!(f.host.config_view(&session).effective_mode.as_deref(), Some("opaque.mode"));
    f.no_effect();
}

#[test]
fn prompt_waits_for_mode_confirmation_even_if_the_previous_choice_matches() {
    let mut f = Fixture::new();
    let session = f.session();
    f.ready_codex(&session);
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.modes = vec![mode_view("code", true)];
        live.mode_route = "session/set_mode".into();
        live.effective_mode = "code".into();
        live.mode_pending = true;
    }
    f.host.state.session_mut(&session).unwrap().requested_mode = "code".into();
    let send = f.command("mode-wait", OP_CHAT_SEND, serde_json::json!({"session_id": session}),
        send_payload("user text"));
    assert_eq!(f.host.handle_command(send).receipt.outcome, "accepted");
    assert!(f.host.live.get(&session).unwrap().queued.is_some());
    assert!(f.native.try_recv().is_err(), "prompt escaped while mode confirmation was pending");
    f.host.apply_native(&session, NativeEvent::ModePending(false));
    f.host.try_send_queued(&session).unwrap();
    assert!(matches!(f.native.try_recv().unwrap(), NativeCommand::PromptInput { .. }),
        "the queued prompt was not dispatched after confirmation");
}

#[test]
fn dependent_mode_change_keeps_the_queued_prompt_unsent() {
    let mut f = Fixture::new();
    let session = f.session();
    f.ready_codex(&session);
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.modes = vec![mode_view("code", true)];
        live.mode_route = "session/set_mode".into();
        live.effective_mode = "code".into();
        live.mode_pending = true;
    }
    f.host.state.session_mut(&session).unwrap().requested_mode = "code".into();
    let send = f.command("dependent-mode", OP_CHAT_SEND, serde_json::json!({"session_id": session}),
        send_payload("must not run"));
    assert_eq!(f.host.handle_command(send).receipt.outcome, "accepted");
    assert!(f.host.live.get(&session).unwrap().queued.is_some());
    // The observation now keeps the requested id as effective but stops
    // offering a supported route for it.
    f.host.apply_native(&session, NativeEvent::Modes {
        current_id: "code".into(),
        available: vec![offered_mode("ask")],
        route: String::new(),
    });
    f.host.apply_native(&session, NativeEvent::ModePending(false));
    let error = f.host.try_send_queued(&session).unwrap_err();
    assert!(error.contains("verified adapter effect"), "{error}");
    assert!(f.host.live.get(&session).unwrap().queued.is_none());
    assert!(f.native.try_recv().is_err(), "an unverified mode reached the native prompt");
    assert!(f.host.state.session(&session).unwrap().messages.iter().any(|message| message.status == "failed"),
        "the unsent queued turn was not recorded as failed");
}

#[test]
fn config_mismatch_does_not_send_the_queued_prompt() {
    let mut f = Fixture::new();
    let session = f.session();
    f.ready_codex(&session);
    // The admitted request selects a model the observed catalog will not carry.
    f.host.state.session_mut(&session).unwrap().model = "g2".into();
    let send = f.command("model-mismatch", OP_CHAT_SEND, serde_json::json!({"session_id": session}),
        send_payload("please"));
    let receipt = f.host.handle_command(send).receipt;
    assert_eq!(receipt.code, "native_unavailable");
    assert!(receipt.message.contains("catalog"), "{receipt:?}");
    assert!(f.host.live.get(&session).unwrap().queued.is_none());
    assert!(f.native.try_recv().is_err(), "an unconfirmed model reached the native prompt");
    assert!(f.host.state.session(&session).unwrap().messages.iter().any(|message| message.status == "failed"),
        "the unsent queued turn was not recorded as failed");
}

#[test]
fn advertised_commands_and_modes_reach_the_consumer_views() {
    let mut f = Fixture::new();
    let session = f.session();
    f.host.apply_native(&session, NativeEvent::Commands {
        status: "advertised".into(),
        commands: vec![crate::backend::OfferedCommand {
            id: "review".into(), name: "review".into(),
            description: "Review".into(), input_hint: Some("path".into()),
        }],
    });
    f.host.apply_native(&session, NativeEvent::Modes {
        current_id: "ask".into(),
        available: vec![offered_mode("ask")],
        route: "session/set_mode".into(),
    });
    let inspect = f.command("inspect-views", OP_SESSION_INSPECT, serde_json::json!({"session_id": session}),
        serde_json::Value::Null);
    let result = f.host.session_inspect(&inspect).result;
    assert_eq!(result["commands_status"], "available");
    assert!(result["commands"].as_array().unwrap().iter()
        .any(|command| command["id"] == "review" && command["supported"] == true));
    assert_eq!(result["config"]["effective_mode"], "ask");
    assert!(result["config"]["modes"].as_array().unwrap().iter()
        .any(|mode| mode["id"] == "ask"));
    assert_eq!(result["config"]["pending"], false);
}

#[test]
fn permission_preserves_opaque_choice_kind_and_full_operation() {
    let mut f = Fixture::new();
    let session = f.session();
    f.host.apply_native(&session, NativeEvent::Permission(crate::backend::PermissionRequest {
        id: "71".into(),
        title: "Read".into(),
        detail: "{\"path\":\"C:/scoped/probe.txt\"}".into(),
        options: vec![
            crate::backend::PermissionOption { id: "opaque-yes".into(), label: "This time".into(), kind: "allow_once".into() },
            crate::backend::PermissionOption { id: "opaque-no".into(), label: "Skip".into(), kind: "reject_once".into() },
        ],
    }));
    let epoch = f.host.live.get(&session).unwrap().connection_epoch;
    let reply = f.command("permission-reply", OP_CHAT_PERMISSION, serde_json::json!({"session_id": session}),
        serde_json::json!({"permission_id": "71", "option_id": "opaque-yes", "connection_epoch": epoch}));
    assert_eq!(f.host.handle_command(reply).receipt.outcome, "accepted");
    match f.native.try_recv().unwrap() {
        NativeCommand::Permission { id, option } => {
            assert_eq!(id, "71");
            assert_eq!(option, "opaque-yes");
        }
        other => panic!("the exact opaque option was not forwarded: {other:?}"),
    }
    let inspect = f.command("permission-inspect", OP_SESSION_INSPECT, serde_json::json!({"session_id": session}),
        serde_json::Value::Null);
    let result = f.host.session_inspect(&inspect).result;
    let permission = &result["permissions"][0]["request"];
    assert_eq!(permission["options"][0]["id"], "opaque-yes");
    assert_eq!(permission["options"][0]["kind"], "allow_once");
    assert!(permission["detail"].as_str().unwrap().contains("C:/scoped/probe.txt"));
}

#[test]
fn stop_during_configuration_never_dispatches_the_queued_prompt() {
    let mut f = Fixture::new();
    let session = f.session();
    f.ready_codex(&session);
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.modes = vec![mode_view("code", true)];
        live.mode_route = "session/set_mode".into();
        live.effective_mode = "code".into();
        live.mode_pending = true;
    }
    f.host.state.session_mut(&session).unwrap().requested_mode = "code".into();
    let send = f.command("stop-config-send", OP_CHAT_SEND, serde_json::json!({"session_id": session}),
        send_payload("must not run"));
    assert_eq!(f.host.handle_command(send).receipt.outcome, "accepted");
    let attempt = f.host.state.session(&session).unwrap().in_flight.clone().expect("queued attempt");
    let stop = f.command("stop-config-stop", OP_CHAT_STOP, serde_json::json!({"session_id": session}),
        serde_json::json!({"attempt_id": attempt}));
    assert_eq!(f.host.handle_command(stop).receipt.outcome, "accepted");
    assert!(f.host.live.get(&session).unwrap().queued.is_none());
    f.host.apply_native(&session, NativeEvent::ModePending(false));
    f.host.apply_native(&session, NativeEvent::ModeCurrent { id: "code".into() });
    f.host.try_send_queued(&session).unwrap();
    assert!(f.native.try_recv().is_err(), "a late mode confirmation dispatched a cancelled prompt");
}

#[test]
fn direct_prepare_and_send_refuse_unconnected_providers_before_a_process() {
    let mut f = Fixture::new();
    for provider in ["dsh", "grok"] {
        let session = f.host.state.new_session(provider).unwrap();
        let prepare = f.command(&format!("prepare-{provider}"), OP_SESSION_PREPARE,
            serde_json::json!({"session_id": session}), serde_json::Value::Null);
        let receipt = f.host.handle_command(prepare).receipt;
        assert_eq!(receipt.code, "native_unavailable", "{receipt:?}");
        assert!(receipt.message.contains("маршрут не подключён"), "{receipt:?}");
        assert!(f.host.live.get(&session).and_then(|live| live.backend.as_ref()).is_none(),
            "{provider} created a native actor");
        assert!(f.spawned.lock().unwrap().is_empty(), "{provider} reached the backend factory");

        let send = f.command(&format!("send-{provider}"), OP_CHAT_SEND,
            serde_json::json!({"session_id": session}), send_payload("never sent"));
        let receipt = f.host.handle_command(send).receipt;
        assert_eq!(receipt.code, "native_unavailable", "{receipt:?}");
        assert!(receipt.message.contains("маршрут не подключён"), "{receipt:?}");
        assert!(f.host.live.get(&session).is_none_or(|live| live.queued.is_none()),
            "{provider} queued a prompt that no actor can send");
        assert!(f.host.state.session(&session).unwrap().in_flight.is_none());
        assert!(f.host.state.session(&session).unwrap().messages.is_empty(),
            "{provider} recorded a user turn for a route that was never connected");
        assert!(f.spawned.lock().unwrap().is_empty(), "{provider} reached the backend factory");
        f.no_effect();
    }
}

#[test]
fn codex_tab_warm_omits_unconnected_providers_without_failing() {
    let mut f = Fixture::new();
    let session = f.session();
    let prepare = f.command("warm-codex", OP_SESSION_PREPARE,
        serde_json::json!({"session_id": session}),
        serde_json::json!({"prewarm_others": true}));
    let receipt = f.host.handle_command(prepare).receipt;
    assert_eq!(receipt.outcome, "accepted", "{receipt:?}");
    let omitted = receipt.result["omitted"].as_array().expect("omitted list");
    for provider in ["dsh", "grok"] {
        assert!(omitted.iter().any(|item| item.as_str().is_some_and(|text|
            text.starts_with(&format!("{provider}:")) && text.contains("маршрут не подключён"))),
            "{provider} was not omitted with its route reason: {omitted:?}");
    }
    assert!(f.host.warm.is_empty(), "an unconnected route created a warm actor");
    assert_eq!(f.spawned.lock().unwrap().len(), 1,
        "only the Codex tab actor may reach the backend factory");
}

#[test]
fn diagnostic_cause_survives_service_and_unknown_but_not_confirmed_recovery_or_stale_origin() {
    use crate::diagnostics::{Diagnostic, Kind, Source, Stage};
    fn cause(attempt: &str, kind: Kind, code: i32) -> Diagnostic {
        let mut event = Diagnostic::new("codex", 1);
        event.attempt = Some(attempt.into());
        event.stage = Stage::Turn;
        event.source = Source::Rpc;
        event.code = Some(code);
        event.set_kind(kind);
        event
    }
    fn push(f: &mut Fixture, session: &str, event: Diagnostic) {
        f.host.apply_diagnostics(session, DiagBatch { events:vec![event], lost:0 });
    }
    fn begin(f: &mut Fixture, session: &str, attempt: &str) {
        f.host.state.session_mut(session).unwrap().in_flight = Some(attempt.into());
        let live = f.host.live.get_mut(session).unwrap();
        live.native_epoch = 1;
        live.turn.attempt_id = Some(attempt.into());
        live.turn.confirmed = true;
        live.diagnostic = None;
    }
    let mut f = Fixture::new();
    let session = f.session();
    begin(&mut f, &session, "attempt-a");
    push(&mut f, &session, cause("attempt-a", Kind::AuthError, 401));
    f.host.apply_native(&session, NativeEvent::Status("thinking; service update".into()));
    push(&mut f, &session, cause("attempt-a", Kind::ServiceOutput, 0));
    push(&mut f, &session, cause("attempt-a", Kind::Eof, 0));
    assert_eq!(f.host.live.get(&session).unwrap().diagnostic.as_ref().unwrap().kind, Kind::AuthError);
    f.host.apply_native(&session, NativeEvent::NativeTerminal { attempt_id:"attempt-a".into(), status:"completed".into(), native_turn_id:Some("native-a".into()) });
    assert!(f.host.live.get(&session).unwrap().diagnostic.is_none());
    push(&mut f, &session, cause("attempt-a", Kind::AuthError, 401));
    assert!(f.host.live.get(&session).unwrap().diagnostic.is_none(), "late cause resurrected a recovered turn alarm");

    for (attempt, terminal) in [("attempt-b", "unknown"), ("attempt-c", "failed")] {
        begin(&mut f, &session, attempt);
        push(&mut f, &session, cause(attempt, Kind::AuthError, 401));
        f.host.apply_native(&session, NativeEvent::TurnDone { attempt_id:attempt.into(), status:terminal.into(), detail:"fixture terminal".into() });
        assert_eq!(f.host.live.get(&session).unwrap().diagnostic.as_ref().unwrap().code, Some(401));
        push(&mut f, &session, cause(attempt, Kind::AuthError, 402));
        assert_eq!(f.host.live.get(&session).unwrap().diagnostic.as_ref().unwrap().code, Some(402), "matching late failure cause was discarded");
        let mut old_epoch = cause(attempt, Kind::RpcError, 499);
        old_epoch.epoch = 0;
        push(&mut f, &session, old_epoch);
        push(&mut f, &session, cause("attempt-a", Kind::RpcError, 500));
        let mut history = cause(attempt, Kind::RpcError, 501);
        history.history_only = true;
        push(&mut f, &session, history);
        assert_eq!(f.host.live.get(&session).unwrap().diagnostic.as_ref().unwrap().code, Some(402));
    }
    assert!(f.host.diagnostics.history.iter().any(|event| event.kind==Kind::AuthError));
    assert!(!f.host.diagnostics.history.iter().any(|event| event.epoch==0));
    assert!(matches!(f.native.try_recv().unwrap(),NativeCommand::Retire{attempt_id} if attempt_id=="attempt-b"));
    f.no_effect();
}

fn send_payload(text: &str) -> serde_json::Value {
    serde_json::json!({"text": text, "expected_draft_revision": 0, "expected_config_revision": 0, "client_edit_id": "case", "attachment_refs": []})
}

#[test]
fn focus_does_not_send_or_retire_a_busy_actor() {
    let mut f = Fixture::new();
    let busy = f.session();
    f.host.live.get_mut(&busy).unwrap().connected = false;
    let queued = f.command("queue-a", OP_CHAT_SEND, serde_json::json!({"session_id": busy}), send_payload("keep A"));
    assert_eq!(f.host.handle_command(queued).receipt.outcome, "accepted");
    assert!(f.host.live.get(&busy).unwrap().queued.is_some());
    let other = f.host.state.new_session("grok").unwrap();
    let select = f.command("focus-b", OP_SESSION_SELECT, serde_json::json!({"session_id": other}), serde_json::Value::Null);
    assert_eq!(f.host.handle_command(select).receipt.outcome, "accepted");
    assert!(f.host.live.get(&busy).unwrap().queued.is_some());
    assert!(f.host.live.get(&other).is_none());
    assert_eq!(f.host.state.session(&busy).unwrap().in_flight.is_some(), true);
    f.no_effect();
}

#[test]
fn overlapping_canonical_scope_refuses_before_the_second_send_and_keeps_the_draft() {
    let mut f = Fixture::new();
    let first = f.session();
    f.host.live.get_mut(&first).unwrap().connected = false;
    let parent = PathBuf::from(&f.host.state.project_of_session(&first).unwrap().path);
    let child = parent.join("nested-child");
    std::fs::create_dir(&child).unwrap();
    f.host.state.ensure_project(&std::fs::canonicalize(&child).unwrap());
    let second = f.host.state.new_session("codex").unwrap();
    f.host.state.session_mut(&second).unwrap().draft = "do not lose".into();
    let start = f.command("first-send", OP_CHAT_SEND, serde_json::json!({"session_id": first}), send_payload("writer A"));
    assert_eq!(f.host.handle_command(start).receipt.outcome, "accepted");
    let mut payload = send_payload("writer B");
    payload["expected_draft_revision"] = serde_json::json!(0);
    let overlap = f.command("second-send", OP_CHAT_SEND, serde_json::json!({"session_id": second}), payload);
    let reply = f.host.handle_command(overlap);
    assert_eq!(reply.receipt.code, "busy", "{}", reply.receipt.message);
    assert!(f.host.state.session(&second).unwrap().in_flight.is_none());
    assert_eq!(f.host.state.session(&second).unwrap().draft, "do not lose");
    assert!(f.host.live.get(&first).unwrap().queued.is_some());
    f.no_effect();
}

#[test]
fn unknown_scopes_do_not_both_queue_and_confirmed_roots_can() {
    let mut f = Fixture::new();
    let first = f.session();
    f.host.live.get_mut(&first).unwrap().connected = false;
    let other = f._dir.path().join("project-b");
    std::fs::create_dir(&other).unwrap();
    f.host.state.ensure_project(&std::fs::canonicalize(&other).unwrap());
    let second = f.host.state.new_session("codex").unwrap();
    let (backend, native_b) = Backend::test_channel();
    let mut live = super::LiveSession::new(&f.host.home, f.host.e1_memory_epoch.clone(), f.host.e1_gate.clone());
    live.backend = Some(backend);
    live.backend_started = true;
    live.connected = false;
    live.binding_provider = "codex".into();
    live.binding_policy = "unspecified".into();
    live.binding_cwd = f.host.state.project_of_session(&second).unwrap().path.clone();
    f.host.live.insert(second.clone(), live);
    assert_eq!(f.host.handle_command(f.command("a", OP_CHAT_SEND, serde_json::json!({"session_id": first}), send_payload("A"))).receipt.outcome, "accepted");
    let refused = f.host.handle_command(f.command("b", OP_CHAT_SEND, serde_json::json!({"session_id": second}), send_payload("B")));
    assert_eq!(refused.receipt.code, "busy", "{}", refused.receipt.message);
    assert!(f.host.state.session(&second).unwrap().in_flight.is_none());
    assert!(matches!(native_b.try_recv(), Err(TryRecvError::Empty)));
    let root_a = PathBuf::from(f.host.state.project_of_session(&first).unwrap().path.clone());
    let root_b = PathBuf::from(f.host.state.project_of_session(&second).unwrap().path.clone());
    f.host.live.get_mut(&first).unwrap().scope_kind = super::ScopeKind::Limited { roots: vec![root_a] };
    f.host.live.get_mut(&first).unwrap().scope_confirmed = true;
    f.host.live.get_mut(&second).unwrap().scope_kind = super::ScopeKind::Limited { roots: vec![root_b] };
    f.host.live.get_mut(&second).unwrap().scope_confirmed = true;
    assert_eq!(f.host.handle_command(f.command("b2", OP_CHAT_SEND, serde_json::json!({"session_id": second}), send_payload("B"))).receipt.outcome, "accepted");
    assert!(f.host.live.get(&second).unwrap().queued.is_some());
    assert!(matches!(native_b.try_recv(), Err(TryRecvError::Empty)));
    f.no_effect();
}

#[test]
fn stale_config_revision_refuses_before_admission() {
    let mut f = Fixture::new();
    let session = f.session();
    f.host.state.session_mut(&session).unwrap().config_revision = 4;
    let reply = f.host.handle_command(f.command("stale-config", OP_CHAT_SEND, serde_json::json!({"session_id": session}), send_payload("later")));
    assert_eq!(reply.receipt.code, "stale_revision");
    assert!(f.host.state.session(&session).unwrap().in_flight.is_none());
    f.no_effect();
}

#[test]
fn unknown_continue_does_not_send_the_old_prompt() {
    let mut f = Fixture::new();
    let session = f.session();
    let current = f.host.state.session_mut(&session).unwrap();
    current.recovery_state = "unknown".into();
    current.recovery_basis = 2;
    current.draft = "possibly sent".into();
    let reply = f.host.handle_command(f.command("continue-unknown", OP_SESSION_CONTINUE, serde_json::json!({"session_id": session}),
        serde_json::json!({"basis_revision": 2, "kind": "new_linked"})));
    assert_eq!(reply.receipt.outcome, "accepted", "{}", reply.receipt.message);
    assert_eq!(reply.receipt.result["sent"], false);
    assert_eq!(f.host.state.session(&session).unwrap().draft, "possibly sent");
    assert!(f.host.state.session(&session).unwrap().messages.is_empty());
    f.no_effect();
}

#[test]
fn session_index_keeps_project_and_unbound_sessions() {
    let mut f = Fixture::new();
    let project_session = f.session();
    let unbound = f.host.state.new_unbound_session("dsh");
    let listed = f.host.handle_command(f.command("list-all", OP_SESSION_LIST, serde_json::Value::Null, serde_json::json!({"all": true})));
    assert_eq!(listed.receipt.outcome, "accepted");
    let ids: Vec<&str> = listed.receipt.result["items"].as_array().unwrap().iter().filter_map(|v| v["id"].as_str()).collect();
    assert!(ids.contains(&project_session.as_str()));
    assert!(ids.contains(&unbound.as_str()));
    let only = f.host.handle_command(f.command("list-none", OP_SESSION_LIST, serde_json::Value::Null, serde_json::json!({"project_id": null})));
    let ids: Vec<&str> = only.receipt.result["items"].as_array().unwrap().iter().filter_map(|v| v["id"].as_str()).collect();
    assert_eq!(ids, vec![unbound.as_str()]);
    f.no_effect();
}

#[test]
fn reference_context_is_not_stored_as_the_user_origin() {
    let mut f = Fixture::new();
    let session = f.session();
    let project = PathBuf::from(&f.host.state.project_of_session(&session).unwrap().path);
    std::fs::write(project.join("fractal.md"), "Use the blue marker.\n").unwrap();
    let live = f.host.live.get_mut(&session).unwrap();
    live.connected = true;
    live.catalog.models.push(crate::model::ModelChoice { id: "fixture-model".into(), label: "Fixture".into(), detail: String::new(), efforts: vec![], default_effort: String::new() });
    live.catalog.models.push(crate::model::ModelChoice { id: "fixture-model".into(), label: "Fixture".into(), detail: String::new(), efforts: vec![], default_effort: String::new() });
    live.effective_model = "fixture-model".into();
    let reply = f.host.handle_command(f.command("send-rule", OP_CHAT_SEND, serde_json::json!({"session_id": session}), send_payload("do the task")));
    assert_eq!(reply.receipt.outcome, "accepted", "{}", reply.receipt.message);
    let prompt = match f.native.try_recv().unwrap() {
        NativeCommand::Prompt { text, .. } | NativeCommand::PromptInput { text, .. } => text,
        other => panic!("expected prompt, got {other:?}"),
    };
    assert!(prompt.contains("[Fractal reference context]"));
    assert!(prompt.contains("Use the blue marker."));
    assert!(prompt.contains("do the task"));
    let user = f.host.state.session(&session).unwrap().messages.iter().find(|m| m.role == "you").unwrap();
    assert_eq!(user.body, "do the task");
    assert_eq!(user.meta, "direct_user");
    assert!(!user.body.contains("Fractal reference"));
    let submitted = f.host.live.get(&session).unwrap().instructions.iter().any(|item| item.status == "submitted");
    let delivered = f.host.live.get(&session).unwrap().instructions.iter().any(|item| item.status == "delivered");
    assert!(submitted);
    assert!(!delivered);
    let attempt = f.host.state.session(&session).unwrap().in_flight.clone().unwrap();
    f.host.apply_native(&session, NativeEvent::TurnStarted { turn_id: "turn-1".into(), attempt_id: attempt });
    assert!(f.host.live.get(&session).unwrap().instructions.iter().any(|item| item.status == "delivered"));
}

#[test]
fn advertised_command_is_sent_as_a_typed_prompt_and_an_unknown_name_is_not() {
    let mut f = Fixture::new();
    let session = f.session();
    let live = f.host.live.get_mut(&session).unwrap();
    live.commands_status = "available".into();
    live.commands.push(crate::presentation::NativeCommand {
        id: "review".into(), name: "review".into(), description: "Review".into(), input_hint: None, supported: true, reason: None,
    });
    live.catalog.models.push(crate::model::ModelChoice { id: "fixture-model".into(), label: "Fixture".into(), detail: String::new(), efforts: vec![], default_effort: String::new() });
    live.effective_model = "fixture-model".into();
    let refused = f.host.handle_command(f.command("bad", OP_CHAT_NATIVE, serde_json::json!({"session_id": session}),
        serde_json::json!({"command_id": "shell", "arguments": "rm", "expected_config_revision": 0})));
    assert_eq!(refused.receipt.code, "unsupported");
    let accepted = f.host.handle_command(f.command("ok", OP_CHAT_NATIVE, serde_json::json!({"session_id": session}),
        serde_json::json!({"command_id": "review", "arguments": "src", "expected_config_revision": 0})));
    assert_eq!(accepted.receipt.outcome, "accepted", "{}", accepted.receipt.message);
    match f.native.try_recv().unwrap() {
        NativeCommand::SlashPrompt { text, reference, .. } => {assert_eq!(text,"/review src");assert!(reference.contains("Fractal reference"));},
        other => panic!("expected the offered command, got {other:?}"),
    }
}

#[test]
fn requested_config_stays_pending_until_native_observation() {
    let mut f = Fixture::new();
    let session = f.session();
    f.host.live.get_mut(&session).unwrap().catalog.models.push(crate::model::ModelChoice {
        id: "fixture-model".into(), label: "Fixture".into(), detail: String::new(), efforts: vec![], default_effort: String::new(),
    });
    let reply = f.host.handle_command(f.command("set-model", OP_CHAT_CONFIG, serde_json::json!({"session_id": session}),
        serde_json::json!({"expected_config_revision": 0, "model": "fixture-model"})));
    assert_eq!(reply.receipt.outcome, "accepted", "{}", reply.receipt.message);
    assert_eq!(reply.receipt.result["effective_model"], serde_json::Value::Null);
    assert_eq!(reply.receipt.result["pending"], true);
    assert!(f.host.live.get(&session).unwrap().effective_model.is_empty());
    f.host.apply_native(&session, NativeEvent::Catalog {
        provider: "codex".into(),
        models: vec![crate::model::ModelChoice { id: "fixture-model".into(), label: "Fixture".into(), detail: String::new(), efforts: vec![], default_effort: String::new() }],
        efforts: vec![],
        current_model: "fixture-model".into(),
        current_effort: String::new(),
        observed: true,
    });
    assert_eq!(f.host.live.get(&session).unwrap().effective_model, "fixture-model");
    assert!(!f.host.live.get(&session).unwrap().config_pending);
    let mut saw_prompt = false;
    while let Ok(command) = f.native.try_recv() {
        if matches!(command, NativeCommand::Prompt { .. } | NativeCommand::PromptInput { .. }) { saw_prompt = true; }
    }
    assert!(!saw_prompt);
}

#[test]
fn newer_draft_survives_source_failure_and_a_late_clear_ack() {
    let mut f = Fixture::new();
    let session = f.session();
    f.host.state.session_mut(&session).unwrap().draft = "original".into();
    f.host.state.session_mut(&session).unwrap().draft_edit_id = "case".into();
    f.host.live.get_mut(&session).unwrap().connected = false;
    let mut payload = send_payload("original");
    payload["expected_draft_revision"] = serde_json::json!(0);
    assert_eq!(f.host.handle_command(f.command("queue", OP_CHAT_SEND, serde_json::json!({"session_id": session}), payload)).receipt.outcome, "accepted");
    let cleared = f.host.state.session(&session).unwrap().draft_revision;
    assert!(f.host.state.session(&session).unwrap().draft.is_empty());
    let edited = f.host.handle_command(f.command("edit", OP_DRAFT_SET, serde_json::json!({"session_id": session}),
        serde_json::json!({"text": "newer", "expected_draft_revision": cleared, "client_edit_id": "edit-1"})));
    assert_eq!(edited.receipt.outcome, "accepted", "{}", edited.receipt.message);
    let project = PathBuf::from(&f.host.state.project_of_session(&session).unwrap().path);
    std::fs::write(project.join("fractal.md"), "rule\n").unwrap();
    let live = f.host.live.get_mut(&session).unwrap();
    live.connected = true;
    live.catalog.models.push(crate::model::ModelChoice { id: "fixture-model".into(), label: "Fixture".into(), detail: String::new(), efforts: vec![], default_effort: String::new() });
    live.effective_model = "fixture-model".into();
    f.host.poll_native();
    assert!(f.host.live.get(&session).unwrap().queued.is_none());
    assert_eq!(f.host.state.session(&session).unwrap().draft, "newer");
    assert!(f.host.state.session(&session).unwrap().in_flight.is_none());
    let late = f.host.handle_command(f.command("late-clear", OP_DRAFT_SET, serde_json::json!({"session_id": session}),
        serde_json::json!({"text": "", "expected_draft_revision": cleared, "client_edit_id": "clear-old"})));
    assert_eq!(late.receipt.code, "stale_revision");
    assert_eq!(f.host.state.session(&session).unwrap().draft, "newer");
    f.no_effect();
}

#[test]
fn prepare_reports_unconnected_providers_instead_of_skipping_them() {
    let mut f = Fixture::new();
    let session = f.session();
    let (executable, profile) = crate::backend::provider_identity("codex");
    let live = f.host.live.get_mut(&session).unwrap();
    live.binding_executable = executable;
    live.binding_profile = profile;
    let reply = f.host.handle_command(f.command("warm", OP_SESSION_PREPARE, serde_json::json!({"session_id": session}), serde_json::json!({"prewarm_others": true})));
    assert_eq!(reply.receipt.outcome, "accepted", "{}", reply.receipt.message);
    let omitted = reply.receipt.result["omitted"].to_string();
    assert!(!omitted.contains("no-session"));
    for provider in ["dsh", "grok"] {
        assert!(omitted.contains(&format!("{provider}:")), "{provider} is missing from {omitted}");
        assert!(omitted.contains("маршрут не подключён"), "{omitted}");
    }
    assert!(f.host.warm.is_empty(), "an unconnected route received a prepare slot");
    assert!(f.spawned.lock().unwrap().is_empty(), "an unconnected route reached the backend factory");
    assert_eq!(f.host.state.iter_sessions().count(), 1);
    f.no_effect();
}

#[test]
fn unknown_ordinary_writer_blocks_work_in_another_directory() {
    let mut f = Fixture::new();
    let session = f.session();
    f.host.live.get_mut(&session).unwrap().connected = false;
    assert_eq!(f.host.handle_command(f.command("busy-a", OP_CHAT_SEND, serde_json::json!({"session_id": session}), send_payload("stay"))).receipt.outcome, "accepted");
    let other = f._dir.path().join("project-b");
    std::fs::create_dir(&other).unwrap();
    let project = f.host.state.ensure_project(&std::fs::canonicalize(&other).unwrap());
    let reply = f.host.handle_command(f.command("work-b", OP_WORK_START, serde_json::Value::Null,
        serde_json::json!({"project_id": project, "goal": "do not start a worker"})));
    assert_eq!(reply.receipt.code, "busy", "{}", reply.receipt.message);
    f.no_effect();
}

#[test]
fn session_trust_is_typed_local_and_does_not_send_native_config_or_copy_to_new_session() {
    let mut f = Fixture::new();
    let id = f.attached_primary();
    let command = f.command("trust-on", OP_CHAT_CONFIG, serde_json::json!({"session_id":id}),
        serde_json::json!({"expected_config_revision":0,"session_trust":true}));
    let receipt = f.host.handle_command(command);
    assert_eq!(receipt.receipt.outcome, "accepted", "{}", receipt.receipt.message);
    assert!(f.host.state.session(&id).unwrap().session_trust);
    let fresh = f.host.state.new_session("codex").unwrap();
    assert!(!f.host.state.session(&fresh).unwrap().session_trust);
    f.no_effect();
    let bad = f.command("trust-bad-type", OP_CHAT_CONFIG, serde_json::json!({"session_id":id}),
        serde_json::json!({"expected_config_revision":1,"session_trust":"true"}));
    assert_eq!(f.host.handle_command(bad).receipt.code, "invalid_argument");
    let forged = f.command("trust-forged", OP_CHAT_CONFIG, serde_json::json!({"session_id":id}),
        serde_json::json!({"expected_config_revision":1,"session_trust":true,"user_authority":true}));
    assert_eq!(f.host.handle_command(forged).receipt.code, "fake_authority");
    f.no_effect();
}

#[test]
fn addressed_trust_off_and_explicit_unsupported_choices_fail_before_control_or_native_effects() {
    let mut f = Fixture::new();
    let id = f.attached_primary();
    let project = f.host.state.active_project.clone().unwrap();
    let make = |name: &str, extra: serde_json::Value, f: &Fixture| {
        let mut payload = serde_json::json!({"project_id":project,"from_session":id,"goal":"bounded task"});
        for (key,value) in extra.as_object().unwrap() { payload[key.as_str()] = value.clone(); }
        f.command(name, OP_WORK_START, serde_json::Value::Null, payload)
    };
    let request = make("trust-off", serde_json::json!({}), &f);
    assert_eq!(f.host.handle_command(request).receipt.code, "explicit_authorization_required");
    let request = make("unsupported-worker", serde_json::json!({"authorize":true,"executor":"grok"}), &f);
    assert_eq!(f.host.handle_command(request).receipt.code, "worker_unsupported");
    let request = make("wrong-model", serde_json::json!({"authorize":true,"model":"different-model"}), &f);
    assert_eq!(f.host.handle_command(request).receipt.code, "config_mismatch");
    let request = make("forged-work", serde_json::json!({"authorize":true,"user_authority":true}), &f);
    assert_eq!(f.host.handle_command(request).receipt.code, "fake_authority");
    assert!(f.host.state.works.is_empty());
    f.no_effect();
}

#[test]
fn trust_change_while_control_issue_is_pending_revokes_the_unused_grant_without_dispatch() {
    let mut f = Fixture::new();
    let id = f.attached_primary();
    f.host.state.session_mut(&id).unwrap().session_trust = true;
    let project = f.host.state.active_project.clone().unwrap();
    let config = f.command("race-trust-off", OP_CHAT_CONFIG, serde_json::json!({"session_id":id}),
        serde_json::json!({"expected_config_revision":0,"session_trust":false}));
    let home = f.host.home.clone();
    let events = f._bridge_events.clone();
    let concurrent = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(2);
        let client = loop {
            match ipc::Client::attach(&home, "p3-admission-race") {
                Ok(client) => break client,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("owned admission-race listener did not publish: {error}"),
            }
        };
        let reply = client.call(config, Duration::from_secs(5)).unwrap();
        assert_eq!(reply.receipt.outcome, "accepted");
        events.send(BridgeEvent::Issued {request_id:"race-work".into(),work_id:"unused-work".into(),revision:1,grant_id:"unused-grant".into()}).unwrap();
    });
    let request = f.command("race-work", OP_WORK_START, serde_json::Value::Null,
        serde_json::json!({"project_id":project,"from_session":id,"goal":"bounded goal"}));
    let response = f.host.handle_command(request);
    concurrent.join().unwrap();
    assert_eq!(response.receipt.code, "stale_admission");
    assert!(!f.host.state.session(&id).unwrap().session_trust);
    assert!(f.host.state.works.is_empty());
    assert!(matches!(f.bridge_commands.try_recv().unwrap(), BridgeCommand::Issue(_)));
    assert!(matches!(f.bridge_commands.try_recv().unwrap(), BridgeCommand::Revoke {work_id,..} if work_id=="unused-work"));
    f.no_effect();
}

#[test]
fn addressed_child_retains_a_distinct_write_claim_when_its_primary_is_read_only() {
    let mut f = Fixture::new();
    let (id, _) = f.pending_addressed_return();
    f.host.work_stop = Some(Arc::new(AtomicBool::new(false)));
    let root = PathBuf::from(&f.host.state.project_of_session(&id).unwrap().path);
    let writers = f.host.active_writers(&id).unwrap();
    assert!(writers.iter().any(|writer| writer.session_id.starts_with("child:")));
    let other = admission::scope_limited("other-session", vec![root]);
    assert!(admission::conflicts(&other, &writers).unwrap().is_some());
    assert!(f.host.admit_ordinary(&id).is_err());
    f.no_effect();
}

/// The implemented route is still exactly Codex-parent -> dsh-child.  This
/// outcome mirrors what T1's addressed `finalize_worker` writes: one result and
/// one pending return notification on the frozen Codex thread.  It does not
/// generalize the route to dsh, grok or any other parent.
fn addressed_finalize_outcome(work_id: &str) -> fractal_control::model::RunOutcome {
    fractal_control::model::RunOutcome {
        direct_outcome: false,
        work_id: work_id.into(),
        binding_id: Some("bind-a".into()),
        thread_id: Some("thread-a".into()),
        assignment_id: Some("asg-a".into()),
        attempt_id: Some("child-attempt".into()),
        result_id: Some("res-a".into()),
        notification_id: Some("ntf-a".into()),
        continuation_id: None,
        assignment_ack_ms: Some(1),
        worker_started: true,
        worker_exit_code: Some(0),
        result_status: Some("useful".into()),
        notification_state: Some("pending".into()),
        continuation_state: None,
        primary_final_text: Some("addressed delegated result".into()),
        checks: vec![],
        diagnostics: vec![],
        proof_path: None,
        elapsed_ms: 1,
    }
}

/// Start with empty host delivery/result fields so only `finish_work` can park
/// the return.  A hand-seeded `delivery_state=pending` would hide the control
/// seam and prove nothing about the notification written by T1.
fn finish_addressed_from_outcome(
    f: &mut Fixture,
    outcome: &fractal_control::model::RunOutcome,
) -> (String, String) {
    let id = f.attached_primary();
    let project = f.host.state.project_of_session(&id).unwrap().clone();
    let work_id = outcome.work_id.clone();
    f.host.state.works.push(WorkRecord {
        work_id: work_id.clone(),
        revision: 1,
        session_id: id.clone(),
        project_id: project.id,
        project_root: project.path,
        mode: MODE_ADDRESSED_RETURN_V1.into(),
        primary_provider: "codex".into(),
        worker_provider: "dsh".into(),
        producer: "host".into(),
        native_thread_id: "thread-a".into(),
        native_connection_id: format!("logical:{id}"),
        return_kind: "existing_thread".into(),
        goal: "bounded delegated task".into(),
        criteria: "preserve task conditions".into(),
        stage: "worker_running".into(),
        can_stop: true,
        can_revoke: true,
        ..Default::default()
    });
    f.host.work_session = Some(id.clone());
    f._bridge_events
        .send(BridgeEvent::Finished { work_id: work_id.clone(), outcome: outcome.clone() })
        .unwrap();
    assert!(f.host.poll_bridge());
    (id, work_id)
}

fn addressed_read_row(work_id: &str, session_id: &str) -> fractal_control::model::AddressedRead {
    serde_json::from_value(serde_json::json!({
        "delivery": {
            "id": "delivery-a", "result_id": "res-a", "work_id": work_id,
            "revision": 1, "assignment_id": "asg-a", "attempt_id": "child-attempt",
            "recipient_id": session_id, "logical_session_id": session_id,
            "target_connection": "logical:thread-a", "target_thread": "thread-a",
            "recipient_work_id": work_id, "recipient_revision": 1, "grant_id": "grant-a",
            "continuation": true, "visibility": "result", "state": "read",
            "created_at_ms": 1, "sending_at_ms": 2, "accepted_at_ms": 3,
            "observed_at_ms": 4, "read_at_ms": 5, "received_at_ms": null,
            "receipt_id": null, "last_error": null
        },
        "result": {
            "id": "res-a", "work_id": work_id, "revision": 1, "assignment_id": "asg-a",
            "attempt_id": "child-attempt", "status": "useful", "bytes": 25,
            "sha256": "00", "produced_at_ms": 1
        },
        "text": "addressed delegated result"
    }))
    .unwrap()
}

/// T2: a hand-built `RunOutcome` parks the return only because it carries the
/// pending notification id; the host then sends exactly one Prompt to the
/// original Codex thread.  The outcome is not taken from `Runtime::run`.
/// No live Codex, dsh, grok or model is involved.
#[test]
fn addressed_worker_outcome_parks_then_prompts_the_frozen_primary_once() {
    let mut f = Fixture::new();
    let outcome = addressed_finalize_outcome("addressed-work");
    let (id, work_id) = finish_addressed_from_outcome(&mut f, &outcome);
    {
        let record = f.host.state.work(&work_id).unwrap();
        assert!(record.terminal_at_ms.is_none(), "the return must stay parked");
        assert_eq!(record.delivery_state, "pending");
        assert_eq!(record.stage, "return_deferred");
        assert_eq!(record.notification_id, "ntf-a");
        assert_eq!(record.result_id, "res-a");
    }
    assert!(matches!(f.native.try_recv(), Err(TryRecvError::Empty)));
    assert!(f.spawned.lock().unwrap().is_empty());

    let (_control_keepalive, dummy_rx) = mpsc::channel();
    let commands = std::mem::replace(&mut f.bridge_commands, dummy_rx);
    let expected_session = id.clone();
    let expected_payload = "addressed delegated result";
    let responder = std::thread::spawn(move || match commands.recv_timeout(Duration::from_secs(3)).unwrap() {
        BridgeCommand::CommitReturn { logical_session_id, native_thread_id, criteria, reply, .. } => {
            assert_eq!(logical_session_id, expected_session);
            assert_eq!(native_thread_id, "thread-a");
            assert_eq!(criteria, "preserve task conditions");
            reply.send(ReturnPermit::Deliver {
                notification_id: "ntf-a".into(),
                payload: expected_payload.into(),
                thread_id: "thread-a".into(),
            }).unwrap();
        }
        other => panic!("unexpected control command {other:?}"),
    });
    assert!(f.host.drive_addressed_return());
    responder.join().unwrap();
    match f.native.try_recv().unwrap() {
        NativeCommand::Prompt { attempt_id, text, .. } => {
            assert_eq!(attempt_id, "return-ntf-a");
            assert_eq!(text, expected_payload);
        }
        other => panic!("expected one return Prompt, got {other:?}"),
    }
    assert!(matches!(f.native.try_recv(), Err(TryRecvError::Empty)));

    let record = f.host.state.work(&work_id).unwrap();
    assert_eq!(record.return_attempt, "return-ntf-a");
    assert_eq!(record.delivery_state, "sending");
    assert_eq!(record.result_id, "res-a");
    assert_eq!(record.assignment_id, "asg-a");
    assert_eq!(
        f.host.state.session(&id).unwrap().messages.iter().filter(|m| m.meta == "delegated_result").count(),
        1
    );
    assert_eq!(f.host.state.works.len(), 1);
    assert!(matches!(f.bridge_commands.try_recv(), Err(TryRecvError::Empty)));
    assert!(f.spawned.lock().unwrap().is_empty());

    // A second drive is not a second return: no second Prompt.
    assert!(!f.host.drive_addressed_return());
    assert!(matches!(f.native.try_recv(), Err(TryRecvError::Empty)));
}

/// T3: repeated drive, addressed read and native ACK are not new effects.  The
/// control channel is fake; the only counted effects are the native return
/// Prompt, a child assignment/run and a second result projection.  The durable
/// result-row count is T1's repeated-finalize assertion; here the host must not
/// gain a second result reference or delegated-result message.
#[test]
fn repeated_return_drive_read_and_ack_add_no_second_prompt_assignment_or_result() {
    let mut f = Fixture::new();
    let outcome = addressed_finalize_outcome("addressed-work");
    let (id, work_id) = finish_addressed_from_outcome(&mut f, &outcome);

    let (_control_keepalive, dummy_rx) = mpsc::channel();
    let commands = std::mem::replace(&mut f.bridge_commands, dummy_rx);
    let expected_session = id.clone();
    let expected_work = work_id.clone();
    let responder = std::thread::spawn(move || {
        for step in 0..5 {
            match commands.recv_timeout(Duration::from_secs(5)).unwrap() {
                BridgeCommand::CommitReturn { reply, .. } => {
                    assert_eq!(step, 0, "the return was committed more than once");
                    reply.send(ReturnPermit::Deliver {
                        notification_id: "ntf-a".into(),
                        payload: "addressed delegated result".into(),
                        thread_id: "thread-a".into(),
                    }).unwrap();
                }
                BridgeCommand::ReadAddressed { work_id, logical_session_id, reply, .. } => {
                    assert_eq!(work_id, expected_work);
                    assert_eq!(logical_session_id, expected_session);
                    reply.send(Ok(addressed_read_row(&work_id, &logical_session_id))).unwrap();
                }
                BridgeCommand::NoteReturn { notification_id, phase, thread_id, turn_id, reply, .. } => {
                    assert_eq!(notification_id, "ntf-a");
                    assert_eq!(phase, "accepted");
                    assert_eq!(thread_id, "thread-a");
                    assert_eq!(turn_id, "actual-native-turn");
                    reply.send(Ok("continuation-a".into())).unwrap();
                }
                other => panic!("unexpected control command {other:?}"),
            }
        }
    });

    assert!(f.host.drive_addressed_return());
    let first_prompt = f.native.try_recv().expect("one return Prompt");
    assert!(matches!(&first_prompt, NativeCommand::Prompt { attempt_id, .. } if attempt_id == "return-ntf-a"));
    // The second drive must not produce a Prompt, assignment or result.
    assert!(!f.host.drive_addressed_return());
    assert!(matches!(f.native.try_recv(), Err(TryRecvError::Empty)));

    // Repeated reads are read evidence only, never a return effect.
    for request_id in ["read-repeat-1", "read-repeat-2"] {
        let command = f.command(
            request_id,
            OP_WORK_READ,
            serde_json::json!({"session_id": id, "work_id": work_id}),
            serde_json::json!({}),
        );
        let response = f.host.handle_command(command);
        assert_eq!(response.receipt.outcome, "accepted", "{}", response.receipt.message);
    }

    // Repeated ACK for the already accepted native turn stays one continuation.
    for _ in 0..2 {
        assert!(f.host.apply_native(&id, NativeEvent::TurnStarted {
            turn_id: "actual-native-turn".into(),
            attempt_id: "return-ntf-a".into(),
        }));
    }
    responder.join().unwrap();

    assert!(matches!(f.native.try_recv(), Err(TryRecvError::Empty)));
    assert!(matches!(f.bridge_commands.try_recv(), Err(TryRecvError::Empty)));
    assert!(f.spawned.lock().unwrap().is_empty(), "a second child assignment/run appeared");
    assert_eq!(f.host.state.works.len(), 1);
    let record = f.host.state.work(&work_id).unwrap();
    assert_eq!(record.result_id, "res-a", "a second result row/projection appeared");
    assert_eq!(record.assignment_id, "asg-a");
    assert_eq!(record.return_attempt, "return-ntf-a");
    assert_eq!(record.delivery_state, "accepted");
    assert_eq!(record.continuation_id, "continuation-a");
    assert_eq!(
        f.host.state.session(&id).unwrap().messages.iter().filter(|m| m.meta == "delegated_result").count(),
        1
    );
}

/// End-to-end fake-channel seam: the public addressed `Runtime::run` produces
/// the outcome, and the existing host path consumes it.  The worker is an inert
/// `.cmd` that ignores its arguments; no live Codex, dsh, grok or model is
/// involved, the control channel stays fake, and no window is opened.
/// `result_id`, `notification_id` and `notification_state`
/// below are read from the run's outcome, not from the hand-built literals of
/// T2/T3.  This does not cover the negative origin, `work.read` -> `ResultRef`,
/// a live run, the window, card B, `work.start`, a real bridge, or a dsh/grok
/// parent; none of those gaps is closed here.
#[cfg(windows)]
#[test]
fn real_addressed_run_outcome_parks_then_prompts_the_frozen_thread_once() {
    let control_dir = tempfile::tempdir().unwrap();
    let control_home = control_dir.path().join("authority");
    let project = control_dir.path().join("project");
    let profiles = control_dir.path().join("profiles");
    for path in [&control_home, &project, &profiles] {
        std::fs::create_dir(path).unwrap();
    }
    let project = std::fs::canonicalize(project).unwrap();
    let fake_worker = profiles.join("fake-dsh.cmd");
    std::fs::write(&fake_worker, "@echo off\r\nexit /b 0\r\n").unwrap();
    let native_patch = profiles.join("native.yml");
    let local_patch = profiles.join("local.yml");
    std::fs::write(&native_patch, "inert fixture").unwrap();
    std::fs::write(&local_patch, "inert fixture").unwrap();
    let fake_executable = profiles.join("not-an-executable.fixture");
    std::fs::write(&fake_executable, "inert fixture").unwrap();

    // The host session and its frozen thread are fixed before the real run, so
    // the run's addressed primary is the same logical recipient the host uses.
    let mut f = Fixture::new();
    let id = f.attached_primary();
    let addressed = fractal_control::model::AddressedPrimary {
        logical_session_id: id.clone(),
        provider: "codex".into(),
        native_thread_id: "thread-a".into(),
        producer: "host".into(),
    };
    let config = fractal_control::runtime::RuntimeConfig {
        codex: fractal_control::codex::CodexConfig {
            exe: fake_executable,
            home: profiles.clone(),
            cwd: project.clone(),
            model: None,
            effort: None,
            sandbox: "read-only".into(),
            approval_policy: "on-request".into(),
        },
        dsh: fractal_control::dsh::DshConfig {
            cmd: fake_worker,
            home: profiles,
            cwd: project.clone(),
            additional_dirs: vec![],
            native_patch,
            local_patch,
            permission_mode: "workspace-write".into(),
            approval_policy: "never".into(),
        },
        timeout: Duration::from_secs(10),
        primary_extra: String::new(),
        expected_tokens: vec![],
        proof_dir: control_dir.path().join("proof"),
        general: true,
        addressed: Some(addressed),
        stop: None,
    };
    let request = fractal_control::model::StartRequest {
        project: "owned fixture".into(),
        cwd: project,
        scope: "addressed-return-v1: frozen primary".into(),
        allowed_task: "bounded addressed task".into(),
        destination: "dsh".into(),
        primary: "codex".into(),
        max_assignments: 1,
        continuation: true,
        authority: "trusted-user:test".into(),
        requested_model: None,
        requested_effort: None,
        worker_filesystem: fractal_control::model::FilesystemRights::WorkspaceWrite,
        logical_session_id: id.clone(),
        native_thread_id: "thread-a".into(),
        producer: "host".into(),
        zones: vec![],
        session_trust: false,
        explicit_authorization: true,
    };
    let mut owner = fractal_control::authority::Owner::open(&control_home).unwrap();
    let control_work = owner.issue_work(&request).unwrap().work.id;
    let runtime = fractal_control::runtime::Runtime::new(&mut owner, &control_work, config).unwrap();
    let outcome = runtime.run();
    drop(owner);

    assert_eq!(outcome.work_id, control_work);
    assert_eq!(outcome.thread_id.as_deref(), Some("thread-a"));
    assert!(outcome.binding_id.is_some(), "the run must bind the frozen thread");
    assert!(outcome.assignment_id.is_some(), "the run must accept its delegation");
    assert!(outcome.result_id.is_some(), "the run must carry its result id");
    assert!(outcome.notification_id.is_some(), "the run must carry its notification id");
    assert_eq!(outcome.notification_state.as_deref(), Some("pending"));
    assert!(outcome.worker_started);
    assert_eq!(outcome.worker_exit_code, Some(0));
    let result_id = outcome.result_id.clone().unwrap();
    let notification_id = outcome.notification_id.clone().unwrap();

    let (host_id, work_id) = finish_addressed_from_outcome(&mut f, &outcome);
    assert_eq!(host_id, id);
    assert_eq!(work_id, control_work);
    {
        let record = f.host.state.work(&work_id).unwrap();
        assert!(record.terminal_at_ms.is_none(), "the real pending return must stay parked");
        assert_eq!(record.delivery_state, "pending");
        assert_eq!(record.stage, "return_deferred");
        assert_eq!(record.result_id, result_id);
        assert_eq!(record.notification_id, notification_id);
        assert_eq!(record.assignment_id, outcome.assignment_id.clone().unwrap());
    }
    assert!(matches!(f.native.try_recv(), Err(TryRecvError::Empty)));
    assert!(f.spawned.lock().unwrap().is_empty());

    let (_control_keepalive, dummy_rx) = mpsc::channel();
    let commands = std::mem::replace(&mut f.bridge_commands, dummy_rx);
    let expected_session = id.clone();
    let expected_thread = outcome.thread_id.clone().unwrap();
    let expected_notification = notification_id.clone();
    let responder = std::thread::spawn(move || match commands.recv_timeout(Duration::from_secs(3)).unwrap() {
        BridgeCommand::CommitReturn { logical_session_id, native_thread_id, criteria, reply, .. } => {
            assert_eq!(logical_session_id, expected_session);
            assert_eq!(native_thread_id, expected_thread);
            assert_eq!(criteria, "preserve task conditions");
            reply.send(ReturnPermit::Deliver {
                notification_id: expected_notification,
                payload: "addressed delegated result".into(),
                thread_id: "thread-a".into(),
            }).unwrap();
        }
        other => panic!("unexpected control command {other:?}"),
    });
    assert!(f.host.drive_addressed_return());
    responder.join().unwrap();
    let return_attempt = format!("return-{notification_id}");
    match f.native.try_recv().unwrap() {
        NativeCommand::Prompt { attempt_id, text, .. } => {
            assert_eq!(attempt_id, return_attempt);
            assert_eq!(text, "addressed delegated result");
        }
        other => panic!("expected exactly one return Prompt, got {other:?}"),
    }
    assert!(matches!(f.native.try_recv(), Err(TryRecvError::Empty)));
    {
        let record = f.host.state.work(&work_id).unwrap();
        assert_eq!(record.return_attempt, return_attempt);
        assert_eq!(record.delivery_state, "sending");
        assert_eq!(record.result_id, result_id);
        assert_eq!(record.notification_id, notification_id);
    }
    assert_eq!(
        f.host.state.session(&id).unwrap().messages.iter().filter(|m| m.meta == "delegated_result").count(),
        1
    );
    assert_eq!(f.host.state.works.len(), 1);
    assert!(f.spawned.lock().unwrap().is_empty(), "a second native spawn appeared");

    // The already-attempted return is not a second effect.
    assert!(!f.host.drive_addressed_return());
    assert!(matches!(f.native.try_recv(), Err(TryRecvError::Empty)));
    assert_eq!(f.host.state.works.len(), 1);
    assert!(f.spawned.lock().unwrap().is_empty(), "the repeated drive spawned a native actor");
    f.no_effect();
}

/// Negative control for an already saved addressed result that has no
/// notification.  It is not restored into a return and sends no Prompt.
#[test]
fn already_saved_result_without_notification_is_not_restored() {
    let mut f = Fixture::new();
    let id = f.attached_primary();
    let project = f.host.state.project_of_session(&id).unwrap().clone();
    let work_id = "addressed-work".to_string();
    f.host.state.works.push(WorkRecord {
        work_id: work_id.clone(),
        revision: 1,
        session_id: id.clone(),
        project_id: project.id,
        project_root: project.path,
        mode: MODE_ADDRESSED_RETURN_V1.into(),
        primary_provider: "codex".into(),
        worker_provider: "dsh".into(),
        producer: "host".into(),
        native_thread_id: "thread-a".into(),
        native_connection_id: "logical:session-a".into(),
        return_kind: "existing_thread".into(),
        goal: "bounded delegated task".into(),
        criteria: "preserve task conditions".into(),
        stage: "worker_running".into(),
        result_id: "res-old".into(),
        assignment_id: "asg-old".into(),
        attempt_id: "child-old".into(),
        ..Default::default()
    });
    f.host.work_session = Some(id);
    let mut outcome = addressed_finalize_outcome(&work_id);
    outcome.result_id = Some("res-old".into());
    outcome.notification_id = None;
    outcome.notification_state = None;
    f._bridge_events.send(BridgeEvent::Finished { work_id: work_id.clone(), outcome }).unwrap();
    assert!(f.host.poll_bridge());

    let record = f.host.state.work(&work_id).unwrap();
    assert!(record.terminal_at_ms.is_some(), "the old result must not be parked for return");
    assert_eq!(record.delivery_state, "unknown");
    assert_eq!(record.stage, "unknown");
    assert!(record.notification_id.is_empty());
    assert_eq!(record.result_id, "res-old");
    assert!(!f.host.drive_addressed_return());
    assert!(matches!(f.native.try_recv(), Err(TryRecvError::Empty)));
    assert!(matches!(f.bridge_commands.try_recv(), Err(TryRecvError::Empty)));
    assert_eq!(f.host.state.works.len(), 1);
}

#[test]
fn addressed_return_defers_busy_then_uses_the_original_primary_once_after_viewer_switch() {
    let mut f = Fixture::new();
    let (id, work_id) = f.pending_addressed_return();
    f.host.live.get_mut(&id).unwrap().turn.attempt_id = Some("busy-turn".into());
    f.host.state.session_mut(&id).unwrap().in_flight = Some("busy-turn".into());
    assert!(!f.host.drive_addressed_return());
    assert_eq!(f.host.state.work(&work_id).unwrap().delivery_state, "pending");
    f.no_effect();
    f.host.live.get_mut(&id).unwrap().turn.attempt_id = None;
    f.host.state.session_mut(&id).unwrap().in_flight = None;
    let viewer = f.host.state.new_session("codex").unwrap();
    let commands = std::mem::replace(&mut f.bridge_commands, mpsc::channel().1);
    let expected = id.clone();
    let responder = std::thread::spawn(move || match commands.recv_timeout(Duration::from_secs(3)).unwrap() {
        BridgeCommand::CommitReturn {logical_session_id,native_thread_id,criteria,reply,..} => {
            assert_eq!(logical_session_id, expected); assert_eq!(native_thread_id,"thread-a");
            assert_eq!(criteria,"preserve task conditions");
            reply.send(ReturnPermit::Deliver {notification_id:"ntf-1".into(),payload:"delegated_result fixture".into(),thread_id:"thread-a".into()}).unwrap();
        },
        other => panic!("unexpected control command {other:?}"),
    });
    assert!(f.host.drive_addressed_return());
    responder.join().unwrap();
    assert!(matches!(f.native.try_recv().unwrap(),
        NativeCommand::Prompt {attempt_id,..} | NativeCommand::PromptInput {attempt_id,..}
        if attempt_id=="return-ntf-1"));
    assert!(f.host.live.get(&id).unwrap().turn.ctx.is_none());
    assert!(f.host.live.get(&id).unwrap().turn.native_command);
    assert_eq!(f.host.state.session(&id).unwrap().native_session_id.as_deref(),Some("thread-a"));
    assert!(f.host.state.session(&id).unwrap().messages.iter().any(|message| message.meta=="delegated_result"));
    assert!(f.host.state.session(&viewer).unwrap().messages.is_empty());
    assert!(!f.host.drive_addressed_return());
    assert!(matches!(f.native.try_recv(),Err(TryRecvError::Empty)));
}

#[test]
fn changed_primary_thread_blocks_return_without_opening_a_replacement() {
    let mut f = Fixture::new();
    let (id, work_id) = f.pending_addressed_return();
    f.host.state.session_mut(&id).unwrap().native_session_id = Some("different-thread".into());
    f.host.live.get_mut(&id).unwrap().binding_native = "different-thread".into();
    assert!(f.host.drive_addressed_return());
    assert_eq!(f.host.state.work(&work_id).unwrap().terminal_status,"return_blocked");
    assert_eq!(f.host.state.work(&work_id).unwrap().native_thread_id,"thread-a");
    assert!(f.spawned.lock().unwrap().is_empty());
    f.no_effect();
}

#[test]
fn native_return_terminal_requests_final_control_receipt_after_live_polling_ends() {
    let mut f = Fixture::new();
    let (id, work_id) = f.pending_addressed_return();
    let attempt = "return-ntf-1".to_string();
    let record = f.host.state.work_mut(&work_id).unwrap();
    record.return_attempt = attempt.clone(); record.delivery_state = "accepted".into();
    let live = f.host.live.get_mut(&id).unwrap();
    live.turn.attempt_id = Some(attempt.clone()); live.turn.confirmed = true;
    live.turn.native_command = true; live.turn.assistant = "bounded final answer".into();
    f.host.state.session_mut(&id).unwrap().in_flight = Some(attempt);
    let commands = std::mem::replace(&mut f.bridge_commands, mpsc::channel().1);
    let responder = std::thread::spawn(move || match commands.recv_timeout(Duration::from_secs(3)).unwrap() {
        BridgeCommand::NoteReturn {phase,thread_id,turn_id,reply,..} => {
            assert_eq!(phase,"completed"); assert_eq!(thread_id,"thread-a"); assert_eq!(turn_id,"actual-native-turn");
            reply.send(Ok("continuation-1".into())).unwrap();
        },
        other => panic!("unexpected control command {other:?}"),
    });
    assert!(f.host.finish_direct_turn_observed(&id,"completed".into(),String::new(),crate::model::OutcomeSource::NativeTerminal,Some("actual-native-turn".into())));
    responder.join().unwrap();
    assert!(f.host.state.work(&work_id).unwrap().terminal_at_ms.is_some());
    assert!(f.host.state.live_work().is_none());
    assert_eq!(f.host.pending_inspect.as_deref(),Some(work_id.as_str()));
    assert_eq!(f.host.state.work(&work_id).unwrap().continuation_state,"completed");
    assert!(matches!(f.native.try_recv(),Err(TryRecvError::Empty)));
}

#[test]
fn p3_rework_malformed_work_fields_never_issue_a_grant_or_create_a_primary() {
    let non_strings = [serde_json::Value::Null, serde_json::json!(123), serde_json::json!(true), serde_json::json!([]), serde_json::json!({})];
    let mut cases = Vec::new();
    for field in ["project_id", "goal", "criteria", "model", "effort", "mode", "executor", "source_session_id", "source_draft"] {
        for value in &non_strings { cases.push((field, value.clone())); }
    }
    // Null is the documented legacy CLI source, but other non-strings must
    // never erase a selected source and fall into a fresh private primary.
    for value in &non_strings[1..] { cases.push(("from_session",value.clone())); }
    for value in [serde_json::Value::Null, serde_json::json!(1), serde_json::json!("true"), serde_json::json!([]), serde_json::json!({})] {
        cases.push(("authorize",value));
    }
    for value in [serde_json::Value::Null, serde_json::json!(1), serde_json::json!(true), serde_json::json!("zone"), serde_json::json!({}), serde_json::json!(["zone",1])] {
        cases.push(("zones",value));
    }
    for (field,value) in cases {
        let mut f = Fixture::new();
        let source = f.attached_primary();
        let project = f.host.state.active_project.clone().unwrap();
        let mut payload = serde_json::json!({"project_id":project,"goal":"bounded task","from_session":source,"authorize":true});
        // Mode is deliberately absent: this reproduces the bad from_session
        // counterexample that formerly selected the legacy fresh-primary route.
        payload[field] = value;
        f._bridge_events.send(BridgeEvent::Issued {request_id:"bad-work-type".into(),work_id:"must-not-exist".into(),revision:1,grant_id:"must-not-exist".into()}).unwrap();
        let request = f.command("bad-work-type",OP_WORK_START,serde_json::Value::Null,payload);
        let reply = f.host.handle_command(request);
        assert_eq!(reply.receipt.code,"invalid_argument","field {field}: {}",reply.receipt.message);
        assert!(f.host.state.works.is_empty(),"field {field} created work");
        assert_eq!(f.host.state.iter_sessions().count(),1,"field {field} created a primary");
        let session = f.host.state.session(&source).unwrap();
        assert_eq!(session.mode,MODE_CHAT); assert!(session.work_id.is_none());
        assert_eq!(session.native_session_id.as_deref(),Some("thread-a"));
        assert!(f.spawned.lock().unwrap().is_empty());
        assert!(f.host.work_session.is_none()); assert!(f.host.work_stop.is_none());
        f.no_effect(); // No Issue means the actual grant-producing door was never called.
    }
}

#[test]
fn p3_rework_non_object_work_payloads_cannot_reach_authority() {
    for payload in [serde_json::Value::Null,serde_json::json!(true),serde_json::json!(7),serde_json::json!("task"),serde_json::json!([])] {
        let mut f = Fixture::new();
        let command = f.command("non-object-work",OP_WORK_START,serde_json::Value::Null,payload);
        assert_eq!(f.host.handle_command(command).receipt.code,"invalid_argument");
        assert!(f.host.state.works.is_empty()); assert_eq!(f.host.state.iter_sessions().count(),1);
        f.no_effect();
    }
}

#[test]
fn p3_rework_unknown_or_empty_source_cannot_select_a_fresh_legacy_primary() {
    for source in ["","unknown-session"] {
        let mut f=Fixture::new();
        let project=f.host.state.active_project.clone().unwrap();
        f._bridge_events.send(BridgeEvent::Issued {request_id:"unknown-source".into(),work_id:"must-not-exist".into(),revision:1,grant_id:"must-not-exist".into()}).unwrap();
        let command=f.command("unknown-source",OP_WORK_START,serde_json::Value::Null,
            serde_json::json!({"project_id":project,"goal":"bounded task","from_session":source}));
        assert_eq!(f.host.handle_command(command).receipt.code,"not_found");
        assert!(f.host.state.works.is_empty()); assert_eq!(f.host.state.iter_sessions().count(),1);
        assert!(f.spawned.lock().unwrap().is_empty()); f.no_effect();
    }
}

#[test]
fn p3_rework_legacy_omitted_and_nullable_source_preserve_the_explicit_legacy_route() {
    for source in [None,Some(serde_json::Value::Null)] {
        let mut f = Fixture::new();
        let original = f.session();
        let project = f.host.state.active_project.clone().unwrap();
        let mut payload = serde_json::json!({"project_id":project,"goal":"exact legacy goal","criteria":"exact criterion","model":"requested-model","effort":"low","executor":"dsh"});
        if let Some(source) = source { payload["from_session"] = source; }
        f._bridge_events.send(BridgeEvent::Issued {request_id:"valid-legacy".into(),work_id:"legacy-work".into(),revision:1,grant_id:"legacy-grant".into()}).unwrap();
        let command = f.command("valid-legacy",OP_WORK_START,serde_json::Value::Null,payload);
        let reply = f.host.handle_command(command);
        assert_eq!(reply.receipt.outcome,"accepted","{}",reply.receipt.message);
        let row = f.host.state.work("legacy-work").unwrap();
        assert_eq!(row.mode,MODE_CODEX_DSH_PRIVATE_V1); assert_ne!(row.session_id,original);
        assert_eq!(f.host.state.iter_sessions().count(),2);
        match f.bridge_commands.try_recv().unwrap() {
            BridgeCommand::Issue(request) => {
                assert!(request.addressed.is_none()); assert_eq!(request.goal,"exact legacy goal");
                assert_eq!(request.criteria,"exact criterion"); assert_eq!(request.requested_model,"requested-model");
                assert_eq!(request.requested_effort,"low");
            },
            other => panic!("unexpected {other:?}"),
        }
        assert!(matches!(f.bridge_commands.try_recv().unwrap(),BridgeCommand::Run {work_id,..} if work_id=="legacy-work"));
        f.no_effect();
    }
}

#[test]
fn p3_rework_all_typed_addressed_fields_preserve_the_existing_primary_and_constraints() {
    let mut f = Fixture::new();
    let source = f.attached_primary();
    let project = f.host.state.active_project.clone().unwrap();
    let payload = serde_json::json!({"project_id":project,"goal":"exact addressed goal","criteria":"exact condition",
        "model":"fixture-model","effort":"low","from_session":source,"mode":MODE_ADDRESSED_RETURN_V1,
        "source_session_id":source,"source_draft":"/work exact addressed goal","executor":"dsh","zones":["one-zone"],"authorize":true});
    f._bridge_events.send(BridgeEvent::Issued {request_id:"typed-addressed".into(),work_id:"addressed-work".into(),revision:1,grant_id:"addressed-grant".into()}).unwrap();
    let command = f.command("typed-addressed",OP_WORK_START,serde_json::Value::Null,payload);
    let reply = f.host.handle_command(command);
    assert_eq!(reply.receipt.outcome,"accepted","{}",reply.receipt.message);
    let row = f.host.state.work("addressed-work").unwrap();
    assert_eq!(row.mode,MODE_ADDRESSED_RETURN_V1); assert_eq!(row.session_id,source);
    assert_eq!(f.host.state.iter_sessions().count(),1);
    assert_eq!(f.host.state.session(&source).unwrap().native_session_id.as_deref(),Some("thread-a"));
    match f.bridge_commands.try_recv().unwrap() {
        BridgeCommand::Issue(request) => {
            assert_eq!(request.goal,"exact addressed goal"); assert_eq!(request.criteria,"exact condition");
            assert_eq!(request.requested_model,"fixture-model"); assert_eq!(request.requested_effort,"low");
            assert_eq!(request.zones,vec!["one-zone".to_string()]); assert!(request.explicit_authorization);
            let primary=request.addressed.unwrap(); assert_eq!(primary.logical_session_id,source); assert_eq!(primary.native_thread_id,"thread-a");
        },
        other => panic!("unexpected {other:?}"),
    }
    assert!(matches!(f.bridge_commands.try_recv().unwrap(),BridgeCommand::Run {work_id,..} if work_id=="addressed-work"));
    f.no_effect();
}

#[test]
fn p3_rework_malformed_config_fields_cannot_silently_enable_trust_or_change_native_settings() {
    let non_strings=[serde_json::Value::Null,serde_json::json!(1),serde_json::json!(false),serde_json::json!([]),serde_json::json!({})];
    let mut cases=Vec::new();
    for key in ["model","effort","mode"] {for value in &non_strings {cases.push((key,value.clone()));}}
    for value in [serde_json::Value::Null,serde_json::json!(1),serde_json::json!("true"),serde_json::json!([]),serde_json::json!({})] {cases.push(("session_trust",value));}
    for value in [serde_json::Value::Null,serde_json::json!("0"),serde_json::json!(false),serde_json::json!(-1),serde_json::json!(1.0),serde_json::json!([]),serde_json::json!({})] {cases.push(("expected_config_revision",value));}
    for (key,value) in cases {
        let mut f=Fixture::new(); let source=f.attached_primary();
        let mut payload=serde_json::json!({"expected_config_revision":0,"session_trust":true});
        payload[key]=value;
        let command=f.command("bad-config-type",OP_CHAT_CONFIG,serde_json::json!({"session_id":source}),payload);
        assert_eq!(f.host.handle_command(command).receipt.code,"invalid_argument","field {key}");
        let session=f.host.state.session(&source).unwrap();
        assert!(!session.session_trust); assert_eq!(session.config_revision,0);
        assert_eq!(session.model,"fixture-model"); assert_eq!(session.effort,"low");
        assert_eq!(session.native_session_id.as_deref(),Some("thread-a"));
        assert!(f.host.state.works.is_empty()); f.no_effect();
    }
}

#[test]
fn p3_rework_control_projection_reports_the_admitted_addressed_or_legacy_mode() {
    for mode in [MODE_ADDRESSED_RETURN_V1,MODE_CODEX_DSH_PRIVATE_V1] {
        let mut f=Fixture::new();
        let work_id=if mode==MODE_ADDRESSED_RETURN_V1 {f.pending_addressed_return().1}
            else {f.two_works();"work-b".to_string()};
        let view=fractal_control::store::InspectView {
            work:fractal_control::model::Work {id:work_id.clone(),project:"owned fixture".into(),scope:"bounded".into(),created_at_ms:1,revoked_at_ms:None,revoke_reason:None},
            revisions:vec![],grants:vec![],bindings:vec![],assignments:vec![],attempts:vec![],results:vec![],notifications:vec![],continuations:vec![],events:vec![],addressed_deliveries:vec![],
        };
        assert!(f.host.apply_control_view(&work_id,&view));
        let fact=f.host.state.work(&work_id).unwrap().facts.iter().find(|fact|fact.label=="Режим").unwrap();
        assert_eq!(fact.value,mode); assert_eq!(fact.status,"known"); assert_eq!(fact.epistemic,"host_observed");
        f.no_effect();
    }
}

#[test]
fn work_start_refusal_names_the_write_claim_and_starts_no_worker() {
    let mut f = Fixture::new();
    let id = f.attached_primary();
    f.host.state.session_mut(&id).unwrap().session_trust = true;
    let project = f.host.state.active_project.clone().unwrap();
    let other = f.host.state.new_session("codex").unwrap();
    f.host.state.session_mut(&other).unwrap().in_flight = Some("synthetic-writer".into());
    let request = f.command("claim-busy", OP_WORK_START, serde_json::Value::Null,
        serde_json::json!({"project_id": project, "from_session": id, "goal": "synthetic claim probe"}));
    let response = f.host.handle_command(request);
    assert_eq!(response.receipt.outcome, "rejected");
    assert_eq!(response.receipt.code, "busy");
    assert!(response.receipt.message.contains("own-writer"), "receipt: {}", response.receipt.message);
    assert!(response.receipt.message.contains("host-local cooperative claim only"), "receipt: {}", response.receipt.message);
    assert!(f.host.state.works.is_empty(), "a worker work record was created");
    assert!(f.bridge_commands.try_recv().is_err(), "BridgeCommand::Issue escaped before the refusal");
    let sha = |path: &str| {
        use sha2::{Digest, Sha256};
        let bytes = std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap_or_default();
        format!("{:x}", Sha256::digest(&bytes))
    };
    let mut document = serde_json::to_value(&response.receipt).unwrap();
    document["captured_at_ms"] = serde_json::json!(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64);
    document["host_sha256"] = serde_json::json!(sha("src/host.rs"));
    document["host_tests_sha256"] = serde_json::json!(sha("src/host_tests.rs"));
    let report_dir = std::env::var_os("FRACTAL_TEST_REPORT_DIR").map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join(format!("fractal-d1-receipt-{}", std::process::id())));
    std::fs::create_dir_all(&report_dir).unwrap();
    std::fs::write(report_dir.join("R9-D1-RECEIPT.json"),
        serde_json::to_string_pretty(&document).unwrap()).unwrap();
    f.no_effect();
}

#[test]
fn work_read_accepts_the_addressed_recipient_and_rejects_another_tab() {
    let mut f = Fixture::new();
    let (id, work_id) = f.pending_addressed_return();
    let other_tab = f.host.state.new_session("codex").unwrap();
    let request = f.command("read-other", OP_WORK_READ,
        serde_json::json!({"session_id": other_tab, "work_id": work_id}), serde_json::json!({}));
    let response = f.host.handle_command(request);
    assert_eq!(response.receipt.outcome, "rejected");
    assert_eq!(response.receipt.code, "not_recipient");

    let commands = std::mem::replace(&mut f.bridge_commands, mpsc::channel().1);
    let expected_session = id.clone();
    let expected_work = work_id.clone();
    let responder = std::thread::spawn(move || match commands.recv_timeout(Duration::from_secs(3)).unwrap() {
        BridgeCommand::ReadAddressed { work_id, logical_session_id, reply, .. } => {
            assert_eq!(logical_session_id, expected_session);
            assert_eq!(work_id, expected_work);
            let read: fractal_control::model::AddressedRead = serde_json::from_value(serde_json::json!({
                "delivery": {
                    "id": "delivery-a", "result_id": "res-1", "work_id": work_id,
                    "revision": 1, "assignment_id": "asg-1", "attempt_id": "child-attempt",
                    "recipient_id": logical_session_id, "logical_session_id": logical_session_id,
                    "target_connection": "conn-a", "target_thread": "thread-a",
                    "recipient_work_id": work_id, "recipient_revision": 1, "grant_id": "grant-1",
                    "continuation": true, "visibility": "result", "state": "read",
                    "created_at_ms": 1, "sending_at_ms": 2, "accepted_at_ms": 3,
                    "observed_at_ms": 4, "read_at_ms": 5, "received_at_ms": null,
                    "receipt_id": null, "last_error": null
                },
                "result": {
                    "id": "res-1", "work_id": work_id, "revision": 1, "assignment_id": "asg-1",
                    "attempt_id": "child-attempt", "status": "useful", "bytes": 14,
                    "sha256": "00", "produced_at_ms": 1
                },
                "text": "fixture result"
            })).unwrap();
            reply.send(Ok(read)).unwrap();
        }
        other => panic!("unexpected control command {other:?}"),
    });
    let request = f.command("read-addressed", OP_WORK_READ,
        serde_json::json!({"session_id": id, "work_id": work_id}), serde_json::json!({}));
    let response = f.host.handle_command(request);
    responder.join().unwrap();
    assert_eq!(response.receipt.outcome, "accepted", "receipt: {:?}", response.receipt);
    assert_eq!(response.receipt.result["text"], "fixture result");
    assert!(f.host.state.work(&work_id).unwrap().facts.iter().any(|fact| fact.event_ref.ends_with("/addressed/delivery-a")), "addressed fact missing");
    assert!(matches!(f.native.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)));
}

#[test]
fn work_start_uses_the_real_fgraph_fragment_before_and_after_a_source_change() {
    let before: serde_json::Value = serde_json::from_str(std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/g3/envelope-before.json")).unwrap()
        .trim_start_matches('\u{feff}')).unwrap();
    let after: serde_json::Value = serde_json::from_str(std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/g3/envelope-after-change.json")).unwrap()
        .trim_start_matches('\u{feff}')).unwrap();
    let fragment = &before["fragment"];
    let basis = serde_json::json!([{
        "work_id": "",
        "basis_id": "basis-a",
        "kind": "basis",
        "source_path": fragment["path"],
        "source_sha256": fragment["file_sha256"],
        "independent": false
    }]);

    let mut f = Fixture::new();
    let id = f.attached_primary();
    f.host.state.session_mut(&id).unwrap().session_trust = true;
    let project = f.host.state.active_project.clone().unwrap();
    let request = f.command("basis-fresh", OP_WORK_START, serde_json::Value::Null, serde_json::json!({
        "project_id": project, "from_session": id, "goal": "basis probe",
        "basis": basis, "impact": before
    }));
    let response = f.host.handle_command(request);
    assert_ne!(response.receipt.code, "basis_stale", "fresh basis was refused: {}", response.receipt.message);
    assert!(matches!(f.bridge_commands.try_recv(), Ok(BridgeCommand::Issue(_))), "fresh basis was not admitted to control: {:?}", response.receipt);

    let mut f = Fixture::new();
    let id = f.attached_primary();
    f.host.state.session_mut(&id).unwrap().session_trust = true;
    let project = f.host.state.active_project.clone().unwrap();
    let request = f.command("basis-stale", OP_WORK_START, serde_json::Value::Null, serde_json::json!({
        "project_id": project, "from_session": id, "goal": "basis probe",
        "basis": basis, "impact": after
    }));
    let response = f.host.handle_command(request);
    assert_eq!(response.receipt.code, "basis_stale", "receipt: {:?}", response.receipt);
    assert!(response.receipt.message.contains("freshness=STALE") && response.receipt.message.contains("other_source"), "receipt: {}", response.receipt.message);
    assert!(f.bridge_commands.try_recv().is_err(), "stale basis reached control");
}

#[test]
fn live_owner_damage_keeps_the_startup_identity_and_repair_restores_every_revision() {
    let temp = tempfile::tempdir().unwrap();
    let validated = initial_memory_owner(temp.path(), &crate::store::StateClass::Fresh).unwrap();
    let original = std::fs::read(temp.path().join("owner.json")).unwrap();
    std::fs::write(temp.path().join("owner.json"), b"damaged").unwrap();
    // Live host keeps the validated identity, never the invalid sentinel.
    assert_eq!(e1_owner_id_from(temp.path(), &validated), validated);
    assert!(!e1_owner_id_from(temp.path(), &validated).starts_with("invalid-owner:"));
    // Cold restart with bad metadata is refused, not silently reinterpreted.
    assert!(initial_memory_owner(temp.path(), &crate::store::StateClass::Current).is_err());
    // Restoring the exact bytes gives the same owner and all its revisions.
    std::fs::write(temp.path().join("owner.json"), original).unwrap();
    assert_eq!(initial_memory_owner(temp.path(), &crate::store::StateClass::Current).unwrap(), validated);
}

#[test]
fn tampered_owner_metadata_fails_closed_and_never_becomes_the_legacy_owner() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("owner.json"), br#"{"schema":"wrong","owner_id":"x"}"#).unwrap();
    let namespace = e1_owner_namespace(temp.path());
    assert_eq!(namespace, "invalid-owner:owner_metadata_invalid");
    assert_ne!(namespace, format!("local:{}", ipc::home_key(temp.path())));
}

#[test]
fn absent_metadata_on_a_legacy_home_keeps_the_historical_path_identity() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir(temp.path().join("state")).unwrap();
    std::fs::write(temp.path().join("state").join("state.json"), b"{}").unwrap();
    assert_eq!(e1_owner_namespace(temp.path()), format!("local:{}", ipc::home_key(temp.path())));
}

#[test]
fn production_startup_creates_a_fresh_owner_once_before_memory_and_keeps_it_on_restart() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("window.instance.lock"), b"").unwrap();
    let first = initial_memory_owner(temp.path(), &crate::store::StateClass::Fresh).unwrap();
    assert!(first.starts_with("local:") && !first.starts_with("local:local:"));
    assert!(temp.path().join("owner.json").exists(), "fresh owner.json missing before the first memory use");
    let second = initial_memory_owner(temp.path(), &crate::store::StateClass::Current).unwrap();
    assert_eq!(first, second, "restart did not preserve the owner");
}

#[test]
fn production_startup_keeps_the_exact_legacy_identity_for_a_confirmed_current_home() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("state")).unwrap();
    std::fs::write(temp.path().join("state").join("state.json"), b"{}").unwrap();
    let owner = initial_memory_owner(temp.path(), &crate::store::StateClass::Current).unwrap();
    assert_eq!(owner, format!("local:{}", ipc::home_key(temp.path())));
    assert!(!temp.path().join("owner.json").exists(), "a legacy home must not get a new identity");
}

#[test]
fn production_startup_refuses_malformed_owner_metadata() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("state")).unwrap();
    std::fs::write(temp.path().join("state").join("state.json"), b"{}").unwrap();
    std::fs::write(temp.path().join("owner.json"), br#"{"schema":"wrong"}"#).unwrap();
    assert!(initial_memory_owner(temp.path(), &crate::store::StateClass::Current).is_err());
}

#[test]
fn owner_identity_keeps_a_restored_legacy_id_verbatim_and_prefixes_only_uuids() {
    assert_eq!(owner_identity("local:00112233445566778899aabb"), "local:00112233445566778899aabb");
    assert_eq!(owner_identity("11111111-1111-4111-8111-111111111111"), "local:11111111-1111-4111-8111-111111111111");
}

include!("host_direct_tests.rs");

// B03 exercises the production prepare/admission boundary. Native actors end at
// distinct held command receivers, so replacement, reuse and retirement are
// observable effects rather than an assertion of the host's actor count.
fn b03_bound_fixture() -> Fixture {
    let mut f = Fixture::new();
    let id = f.session();
    let (executable, profile) = crate::backend::provider_identity("codex");
    let live = f.host.live.get_mut(&id).unwrap();
    live.binding_executable = executable;
    live.binding_profile = profile;
    direct_ready(&mut f, &id);
    f
}

fn b03_prepare(f: &mut Fixture, request: &str, id: &str) -> CommandReceipt {
    f.host.handle_command(f.command(request, OP_SESSION_PREPARE,
        serde_json::json!({"session_id": id}), serde_json::Value::Null)).receipt
}

fn b03_start_actor(f: &mut Fixture, id: &str) -> Receiver<NativeCommand> {
    assert_eq!(b03_prepare(f, &format!("prepare-{id}"), id).outcome, "accepted");
    let receiver = f.spawned.lock().unwrap().remove(0);
    assert!(matches!(receiver.try_recv().unwrap(), NativeCommand::Connect { provider, .. } if provider == "codex"));
    assert!(matches!(receiver.try_recv(), Err(TryRecvError::Empty)));
    direct_ready(f, id);
    receiver
}

fn b03_four_actors(f: &mut Fixture) -> Vec<(String, Receiver<NativeCommand>)> {
    let original = f.session();
    f.host.drop_backend(&original);
    while let Ok(command) = f.native.try_recv() {
        assert!(matches!(command, NativeCommand::Disconnect));
    }
    (0..4).map(|_| {
        let id = f.host.state.new_session("codex").unwrap();
        let receiver = b03_start_actor(f, &id);
        (id, receiver)
    }).collect()
}

fn b03_permission(f: &mut Fixture, id: &str) {
    f.host.apply_native(id, NativeEvent::Permission(PermissionRequest {
        id: format!("permission-{id}"), title: "B03 held approval".into(), detail: "owned fixture".into(),
        options: vec![crate::backend::PermissionOption { id: "reject".into(), label: "Reject".into(), kind: "reject_once".into() }],
    }));
}

#[test]
fn b03_same_binding_prepare_reuses_exact_actor_without_connect_bind_or_prompt() {
    let mut f = b03_bound_fixture();
    let id = f.session();
    f.host.state.session_mut(&id).unwrap().draft = "unsent draft".into();
    let before = f.host.runtime_view(&id).unwrap();
    for request in ["warm-one", "warm-two"] {
        let receipt = b03_prepare(&mut f, request, &id);
        assert_eq!(receipt.outcome, "accepted");
        assert_eq!(receipt.result["auth_ready"], false);
        let after = f.host.runtime_view(&id).unwrap();
        assert_eq!(after.actor_id, before.actor_id);
        assert_eq!(after.connection_epoch, before.connection_epoch);
        assert_eq!(after.host_epoch, before.host_epoch);
        assert!(after.ready);
        assert!(f.spawned.lock().unwrap().is_empty());
        assert_eq!(f.host.state.session(&id).unwrap().draft, "unsent draft");
        assert!(f.host.state.session(&id).unwrap().messages.is_empty());
        assert!(f.host.state.session(&id).unwrap().in_flight.is_none());
        f.no_effect();
    }
}

#[test]
fn b03_changed_binding_retires_old_receiver_and_connects_new_identity_without_prompt() {
    // A stale opaque profile selector is installed in the held actor. No
    // process environment, profile directory or auth material is accessed.
    for changed in ["cwd", "profile", "policy", "executable", "native_id"] {
        let mut f = b03_bound_fixture();
        let id = f.session();
        f.host.state.session_mut(&id).unwrap().draft = "keep changed-binding draft".into();
        let before_epoch = f.host.live[&id].connection_epoch;
        match changed {
            "cwd" => {
                let path = f._dir.path().join("new-cwd");
                std::fs::create_dir(&path).unwrap();
                let project = f.host.state.project_of_session(&id).unwrap().id.clone();
                f.host.state.projects.iter_mut().find(|p| p.id == project).unwrap().path = std::fs::canonicalize(path).unwrap().to_string_lossy().into_owned();
            }
            "profile" => f.host.live.get_mut(&id).unwrap().binding_profile = "stale-opaque-fixture-selector".into(),
            "policy" => f.host.state.session_mut(&id).unwrap().requested_mode = "workspace-write".into(),
            "executable" => f.host.live.get_mut(&id).unwrap().binding_executable = "stale-fixture-entry".into(),
            "native_id" => f.host.state.session_mut(&id).unwrap().native_session_id = Some("replacement-native-id".into()),
            "provider" => f.host.state.session_mut(&id).unwrap().provider = "grok".into(),
            _ => unreachable!(),
        }
        let expected = f.host.state.session(&id).unwrap().clone();
        let expected_cwd = normalize_windows_path(Path::new(&f.host.session_cwd(&id).unwrap())).to_string_lossy().into_owned();
        let receipt = b03_prepare(&mut f, &format!("changed-{changed}"), &id);
        assert_eq!(receipt.outcome, "accepted", "{changed}: {}", receipt.message);
        assert!(matches!(f.native.try_recv().unwrap(), NativeCommand::Disconnect), "old {changed} actor was reused");
        while let Ok(command) = f.native.try_recv() { assert!(matches!(command, NativeCommand::Disconnect)); }
        let receiver = f.spawned.lock().unwrap().remove(0);
        match receiver.try_recv().unwrap() {
            NativeCommand::Connect { provider, cwd, resume, .. } => {
                assert_eq!(provider, expected.provider);
                assert_eq!(cwd, expected_cwd);
                assert_eq!(resume, if expected.native_binding_provisional { None } else { expected.native_session_id.clone() });
            }
            command => panic!("{changed} produced {command:?}, expected a new Connect"),
        }
        assert!(matches!(receiver.try_recv(), Err(TryRecvError::Empty)), "prepare sent a model task");
        let live = &f.host.live[&id];
        assert_eq!(live.connection_epoch, before_epoch + 1);
        assert!(!live.connected);
        assert_eq!(live.binding_profile, crate::backend::provider_identity(&expected.provider).1);
        assert_eq!(f.host.state.session(&id).unwrap().draft, "keep changed-binding draft");
        assert!(f.host.state.session(&id).unwrap().in_flight.is_none());
    }
    // A Codex tab switched to a route that is not connected is refused before
    // the old actor is retired or a new process is created.
    let mut f = b03_bound_fixture();
    let id = f.session();
    f.host.state.session_mut(&id).unwrap().provider = "grok".into();
    let receipt = b03_prepare(&mut f, "changed-provider", &id);
    assert_eq!(receipt.code, "native_unavailable", "{}", receipt.message);
    assert!(receipt.message.contains("маршрут не подключён"), "{}", receipt.message);
    assert!(f.host.live[&id].backend.is_some(), "the old Codex actor was retired before the refusal");
    f.no_effect();
}

#[test]
fn b03_incompatible_busy_permission_and_coordinator_actors_refuse_without_retirement() {
    for pin in ["busy", "permission", "coordinator"] {
        let mut f = b03_bound_fixture();
        let id = f.session();
        match pin {
            "busy" => {
                let send = f.host.handle_command(f.command("busy-send", OP_CHAT_SEND, serde_json::json!({"session_id": id}), send_payload("held attempt")));
                assert_eq!(send.receipt.outcome, "accepted");
                assert!(matches!(f.native.try_recv().unwrap(), NativeCommand::Prompt { .. } | NativeCommand::PromptInput { .. }));
            }
            "permission" => b03_permission(&mut f, &id),
            "coordinator" => f.host.work_session = Some(id.clone()),
            _ => unreachable!(),
        }
        f.host.state.session_mut(&id).unwrap().draft = "preserved pinned draft".into();
        f.host.live.get_mut(&id).unwrap().binding_profile = "old-fixture-selector".into();
        let before = f.host.runtime_view(&id).unwrap();
        let receipt = b03_prepare(&mut f, &format!("incompatible-{pin}"), &id);
        assert_eq!(receipt.code, "native_unavailable", "{pin}: {}", receipt.message);
        assert!(receipt.message.contains("pinned actor"));
        let after = f.host.runtime_view(&id).unwrap();
        assert_eq!(after.actor_id, before.actor_id);
        assert_eq!(after.connection_epoch, before.connection_epoch);
        assert!(f.host.live[&id].backend.is_some());
        assert!(f.spawned.lock().unwrap().is_empty());
        assert_eq!(f.host.state.session(&id).unwrap().draft, "preserved pinned draft");
        f.no_effect();
    }
}

#[test]
fn b03_four_pinned_actors_refuse_fifth_until_exact_stop_terminal_releases_a_slot() {
    let mut f = Fixture::new();
    let actors = b03_four_actors(&mut f);
    let (busy, busy_commands) = &actors[0];
    let send = f.host.handle_command(f.command("first-busy", OP_CHAT_SEND, serde_json::json!({"session_id": busy}), send_payload("actual held prompt")));
    assert_eq!(send.receipt.outcome, "accepted");
    let attempt = send.receipt.result["attempt_id"].as_str().unwrap().to_string();
    assert!(matches!(busy_commands.try_recv().unwrap(), NativeCommand::Prompt { .. } | NativeCommand::PromptInput { .. }));
    f.host.apply_native(busy, NativeEvent::TurnStarted { attempt_id: attempt.clone(), turn_id: "held-native-turn".into() });
    b03_permission(&mut f, &actors[1].0);
    f.host.work_session = Some(actors[2].0.clone());
    f.host.apply_native(&actors[3].0, NativeEvent::ToolActivity { id: Some("owned-background-tool".into()), pending: true });
    for (id, _) in &actors { f.host.state.session_mut(id).unwrap().draft = format!("retained-{id}"); }
    let fifth = f.host.state.new_session("codex").unwrap();
    f.host.state.session_mut(&fifth).unwrap().draft = "fifth must not send".into();
    let before: Vec<_> = actors.iter().map(|(id,_)| (id.clone(), f.host.runtime_view(id).unwrap())).collect();
    for request in ["full-budget", "full-budget-again"] {
        let receipt = b03_prepare(&mut f, request, &fifth);
        assert_eq!(receipt.code, "native_unavailable");
        assert!(receipt.message.contains("every actor is pinned"));
        assert!(f.spawned.lock().unwrap().is_empty());
        assert!(f.host.state.session(&fifth).unwrap().in_flight.is_none());
        assert_eq!(f.host.state.session(&fifth).unwrap().draft, "fifth must not send");
        for (id, receiver) in &actors {
            assert!(matches!(receiver.try_recv(), Err(TryRecvError::Empty)), "full-budget admission retired or prompted {id}");
            assert_eq!(f.host.state.session(id).unwrap().draft, format!("retained-{id}"));
        }
    }
    let stopped = f.host.handle_command(f.command("exact-stop", OP_CHAT_STOP, serde_json::json!({"session_id":busy}), serde_json::json!({"attempt_id":attempt})));
    assert_eq!(stopped.receipt.outcome, "accepted");
    assert!(matches!(busy_commands.try_recv().unwrap(), NativeCommand::Cancel { attempt_id } if attempt_id == attempt));
    assert_eq!(b03_prepare(&mut f, "stop-ack-is-not-retirement", &fifth).code, "native_unavailable");
    f.host.apply_native(busy, NativeEvent::NativeTerminal { attempt_id: attempt, status: "cancelled".into(), native_turn_id: Some("held-native-turn".into()) });
    assert_eq!(b03_prepare(&mut f, "after-native-terminal", &fifth).outcome, "accepted");
    assert!(matches!(busy_commands.try_recv().unwrap(), NativeCommand::Disconnect));
    let replacement = f.spawned.lock().unwrap().remove(0);
    assert!(matches!(replacement.try_recv().unwrap(), NativeCommand::Connect { .. }));
    assert!(matches!(replacement.try_recv(), Err(TryRecvError::Empty)));
    for ((id, receiver), (_, old)) in actors.iter().skip(1).zip(before.iter().skip(1)) {
        assert!(matches!(receiver.try_recv(), Err(TryRecvError::Empty)), "another actor was retired");
        let current = f.host.runtime_view(id).unwrap();
        assert_eq!(current.actor_id, old.actor_id);
        assert_eq!(current.connection_epoch, old.connection_epoch);
    }
}

#[test]
fn b03_capacity_and_ttl_retire_only_idle_actor_preserving_busy_permission_coordinator() {
    for cause in ["capacity", "ttl"] {
        let mut f = Fixture::new();
        let actors = b03_four_actors(&mut f);
        let (busy, commands) = &actors[0];
        let send = f.host.handle_command(f.command("keep-busy", OP_CHAT_SEND, serde_json::json!({"session_id":busy}), send_payload("do not evict")));
        assert_eq!(send.receipt.outcome, "accepted");
        assert!(matches!(commands.try_recv().unwrap(), NativeCommand::Prompt { .. } | NativeCommand::PromptInput { .. }));
        b03_permission(&mut f, &actors[1].0);
        f.host.work_session = Some(actors[2].0.clone());
        let expired = Instant::now() - ACTOR_IDLE_TTL - Duration::from_secs(1);
        for (id,_) in &actors { f.host.live.get_mut(id).unwrap().idle_since = Some(expired); }
        if cause == "capacity" { f.host.live.get_mut(&actors[3].0).unwrap().idle_since = Some(Instant::now()); }
        let fresh = f.host.state.new_session("codex").unwrap();
        assert_eq!(b03_prepare(&mut f, &format!("replace-idle-{cause}"), &fresh).outcome, "accepted");
        assert!(matches!(actors[3].1.try_recv().unwrap(), NativeCommand::Disconnect), "{cause} did not release idle actor");
        assert!(f.host.live[&actors[3].0].backend.is_none());
        let replacement = f.spawned.lock().unwrap().remove(0);
        assert!(matches!(replacement.try_recv().unwrap(), NativeCommand::Connect { .. }));
        assert!(matches!(replacement.try_recv(), Err(TryRecvError::Empty)));
        for (id, receiver) in actors.iter().take(3) {
            assert!(f.host.live[id].backend.is_some(), "{cause} released pinned {id}");
            assert!(matches!(receiver.try_recv(), Err(TryRecvError::Empty)), "{cause} emitted a command to pinned {id}");
        }
        assert_eq!(f.host.live[&actors[1].0].permissions.len(), 1);
        assert_eq!(f.host.work_session.as_deref(), Some(actors[2].0.as_str()));
        assert!(f.host.state.session(busy).unwrap().in_flight.is_some());
    }
}



#[test]
fn late_writer_observation_cannot_change_the_next_attempt_ledger() {
    let mut f = Fixture::new();
    let session = f.attached_primary();
    {
        let live = f.host.live.get_mut(&session).unwrap();
        live.turn.attempt_id = Some("attempt-b".into());
        live.turn.pending_attempt = Some("attempt-b".into());
        live.turn.ctx = Some(TurnContext {
            schema: "fractal.turn.v1", at_ms: now_ms(), project_id: "p".into(),
            project_path: f.host.home.to_string_lossy().into_owned(),
            session_id: session.clone(), provider: "codex".into(),
            native_session_id: Some("thread-b".into()), model: "m".into(),
            effort: "low".into(), attempt_id: "attempt-b".into(),
            user_text: "task b".into(), sent_text: "task b".into(),
            capabilities: serde_json::Value::Null,
        });
    }
    f.host.apply_native(&session, NativeEvent::WriterObserved {
        stage: "written".into(), attempt_id: "attempt-b".into(),
        thread_id: "thread-b".into(), components: None,
    });
    let before = serde_json::to_value(&f.host.state.session(&session).unwrap().last_sent).unwrap();
    assert!(!before.is_null());
    assert!(!f.host.apply_native(&session, NativeEvent::WriterObserved {
        stage: "possibly-submitted".into(), attempt_id: "attempt-a".into(),
        thread_id: "thread-a".into(), components: None,
    }));
    assert_eq!(before, serde_json::to_value(&f.host.state.session(&session).unwrap().last_sent).unwrap());
    let live = f.host.live.get(&session).unwrap();
    assert_eq!(live.turn.writer_thread.as_deref(), Some("thread-b"));
    assert_eq!(live.turn.ctx.as_ref().unwrap().native_session_id.as_deref(), Some("thread-b"));
}

fn working_attachment_prepare(f: &mut Fixture, session: &str, source: &std::path::Path) -> serde_json::Value {
    let reply = f.host.handle_command(f.command(&new_id("attachment-prepare"), OP_ATTACHMENT_PREPARE,
        serde_json::json!({"session_id":session}), serde_json::json!({"path":source.to_string_lossy()})));
    assert_eq!(reply.receipt.outcome, "accepted", "{}", reply.receipt.message);
    reply.receipt.result
}

fn working_attachment_draft(f: &mut Fixture, session: &str, text: &str) -> u64 {
    let revision = f.host.state.session(session).unwrap().draft_revision;
    let reply = f.host.handle_command(f.command(&new_id("attachment-draft"), OP_DRAFT_SET,
        serde_json::json!({"session_id":session}), serde_json::json!({"text":text,"expected_draft_revision":revision,"client_edit_id":"working-attachment-edit"})));
    assert_eq!(reply.receipt.outcome, "accepted", "{}", reply.receipt.message);
    f.host.state.session(session).unwrap().draft_revision
}

fn working_attachment_send(f: &mut Fixture, session: &str, text: &str, refs: Vec<serde_json::Value>) -> CommandReceipt {
    let target = f.host.state.session(session).unwrap();
    let payload = serde_json::json!({"text":text,"expected_draft_revision":target.draft_revision,
        "expected_config_revision":target.config_revision,"client_edit_id":target.draft_edit_id,"attachment_refs":refs});
    f.host.handle_command(f.command(&new_id("attachment-send"), OP_CHAT_SEND, serde_json::json!({"session_id":session}),payload)).receipt
}

#[test]
fn working_attachment_complete_95343_uses_single_list_and_preserves_neighbor() {
    let mut f = Fixture::new();
    let session = f.attached_primary(); f.ready_codex(&session);
    let head = "START-DOC\n"; let tail = "\nEND-DOC-95343: preserve the condition and its exception";
    let body = format!("{head}{}{tail}", "x".repeat(95_343-head.len()-tail.len()));
    assert_eq!(body.len(),95_343);
    let source = f._dir.path().join("handoff.md"); std::fs::write(&source,&body).unwrap();
    let other = f.host.state.new_session("codex").unwrap();
    working_attachment_draft(&mut f,&other,"other tab draft");
    let neighbor_source=f._dir.path().join("neighbor.md"); std::fs::write(&neighbor_source,"neighbor document").unwrap();
    working_attachment_prepare(&mut f,&other,&neighbor_source);
    let neighbor=serde_json::to_value(f.host.state.session(&other).unwrap()).unwrap();
    let reference=working_attachment_prepare(&mut f,&session,&source);
    assert_eq!(reference["size_bytes"],95_343);
    assert_eq!(reference["sha256"],sha256(&body));
    assert_eq!(f.host.state.session(&session).unwrap().attachments.len(),1);
    working_attachment_draft(&mut f,&session,"use the whole selected document");
    let sent=working_attachment_send(&mut f,&session,"use the whole selected document",vec![reference.clone()]);
    assert_eq!(sent.outcome,"accepted","{}",sent.message);
    let prompt=f.next_prompt(); assert!(prompt.contains(&body)); assert!(prompt.contains(tail));
    assert!(!prompt.contains(source.to_str().unwrap()));
    assert_eq!(serde_json::to_value(f.host.state.session(&other).unwrap()).unwrap(),neighbor);
    let ctx=f.host.live.get(&session).unwrap().turn.ctx.as_ref().unwrap();
    assert_eq!(ctx.project_path,f.host.state.project_of_session(&session).unwrap().path);
    assert!(!ctx.project_path.contains("fractal-noproject-scratch"));
    let stored=serde_json::to_value(&f.host.state).unwrap();
    assert!(!stored.to_string().contains("carrier_attachments"));
    let restored:AppState=serde_json::from_value(stored).unwrap();
    assert_eq!(restored.session(&session).unwrap().attachments[0].size_bytes,95_343);
    let removed=f.host.handle_command(f.command("working-remove",OP_ATTACHMENT_REMOVE,serde_json::json!({"session_id":session}),
        serde_json::json!({"id":reference["id"],"revision":reference["revision"]})));
    assert_eq!(removed.receipt.outcome,"accepted"); assert_eq!(std::fs::read_to_string(&source).unwrap(),body);
    assert!(f.host.state.session(&session).unwrap().attachments.is_empty());
    assert_eq!(serde_json::to_value(f.host.state.session(&other).unwrap()).unwrap(),neighbor);
}

#[test]
fn working_attachment_cross_session_metadata_and_stale_source_preserve_drafts() {
    let mut f=Fixture::new(); let session=f.attached_primary(); f.ready_codex(&session);
    let source=f._dir.path().join("own.md"); std::fs::write(&source,"actual material").unwrap();
    let reference=working_attachment_prepare(&mut f,&session,&source);
    let other=f.host.state.new_session("codex").unwrap();
    working_attachment_draft(&mut f,&other,"other text");
    let cross=working_attachment_send(&mut f,&other,"other text",vec![reference.clone()]);
    assert_eq!(cross.code,"stale_attachment"); assert_eq!(f.host.state.session(&other).unwrap().draft,"other text");
    working_attachment_draft(&mut f,&session,"own text");
    let mut stale=reference.clone(); stale["size_bytes"]=serde_json::json!(999);
    let bad=working_attachment_send(&mut f,&session,"own text",vec![stale]);
    assert_eq!(bad.code,"stale_attachment"); assert_eq!(f.host.state.session(&session).unwrap().draft,"own text");
    std::fs::write(&source,"changed material").unwrap();
    let changed=working_attachment_send(&mut f,&session,"own text",vec![reference]);
    assert_eq!(changed.code,"stale_attachment"); assert_eq!(f.host.state.session(&session).unwrap().draft,"own text");
    assert!(f.host.state.session(&session).unwrap().in_flight.is_none());
    assert!(matches!(f.native.try_recv(),Err(TryRecvError::Empty)));
}

#[test]
fn working_attachment_aggregate_json_budget_preserves_draft_before_send() {
    let mut f=Fixture::new(); let session=f.attached_primary(); f.ready_codex(&session);
    let other=f.host.state.new_session("codex").unwrap(); working_attachment_draft(&mut f,&other,"untouched");
    let neighbor=serde_json::to_value(f.host.state.session(&other).unwrap()).unwrap();
    let mut refs=Vec::new();
    for n in 0..2 { let source=f._dir.path().join(format!("escaped-{n}.txt"));
        std::fs::write(&source,"\\".repeat(400_000)).unwrap(); refs.push(working_attachment_prepare(&mut f,&session,&source)); }
    let revision=working_attachment_draft(&mut f,&session,"preserve aggregate draft");
    let rejected=working_attachment_send(&mut f,&session,"preserve aggregate draft",refs);
    assert_eq!(rejected.outcome,"rejected","{}",rejected.message); assert_eq!(rejected.code,"too_large");
    let record=f.host.state.session(&session).unwrap();
    assert_eq!(record.draft,"preserve aggregate draft"); assert_eq!(record.draft_revision,revision);
    assert!(record.in_flight.is_none()); assert_eq!(record.attachments.len(),2);
    assert_eq!(serde_json::to_value(f.host.state.session(&other).unwrap()).unwrap(),neighbor);
    assert!(matches!(f.native.try_recv(),Err(TryRecvError::Empty)));
}

#[test]
fn working_attachment_missing_queued_stage_restores_only_its_own_draft() {
    for new_edit in [false,true] {
        let mut f=Fixture::new(); let session=f.attached_primary(); f.ready_codex(&session);
        let source=f._dir.path().join("queued.md"); std::fs::write(&source,"captured material").unwrap();
        let reference=working_attachment_prepare(&mut f,&session,&source);
        working_attachment_draft(&mut f,&session,"queued text");
        f.host.live.get_mut(&session).unwrap().connected=false;
        let accepted=working_attachment_send(&mut f,&session,"queued text",vec![reference]); assert_eq!(accepted.outcome,"accepted");
        assert!(f.host.state.session(&session).unwrap().draft.is_empty());
        if new_edit {working_attachment_draft(&mut f,&session,"newer edit");}
        let staged=f.host.state.session(&session).unwrap().attachments[0].staged_rel.clone();
        std::fs::remove_file(f.host.home.join(staged)).unwrap();
        f.host.live.get_mut(&session).unwrap().connected=true;
        assert!(f.host.try_send_queued(&session).is_err(),"missing staged copy was sent");
        assert_eq!(f.host.state.session(&session).unwrap().draft,if new_edit {"newer edit"} else {"queued text"});
        assert!(f.host.state.session(&session).unwrap().in_flight.is_none());
        assert!(matches!(f.native.try_recv(),Err(TryRecvError::Empty)));
    }
}
