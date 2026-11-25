#![cfg(windows)]
//! Synthetic native-ingress tests. No Codex process, model, network or real
//! profile is used: upstream is a local WebSocket server on a temporary AF_UNIX
//! socket and the host is replaced by the test thread.

mod backend {
    pub use fractal_execution::backend::{E1Fence, PermissionOption, TurnComponents};
}
mod queue {
    pub use fractal_execution::queue::{channel, Receiver, Sender};
}
mod native_socket {
    pub use fractal_execution::native_socket::*;
}
mod handoff {
    pub use fractal_execution::handoff::*;
}

#[path = "../src/native_bridge.rs"]
mod bridge_impl;

use bridge_impl::{
    start, start_with_resume_authorizer, AdmitDecision, BridgeEvent, BridgeHandle, BridgeLease,
    LeaseOwner, PermissionOwner, ResumeAuthorizer, StartArgs,
};
use fractal_execution::handoff::{E1Admission, E1Revision};
use fractal_mem::{E1Revision as MemRevision, E1WithdrawalMark};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tungstenite::client::IntoClientRequest;
use tungstenite::{Message, WebSocket};
use uds_windows::{UnixListener, UnixStream};

struct Fixture {
    dir: PathBuf,
    bridge: PathBuf,
    upstream: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("e1nb-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let bridge = dir.join("b.sock");
        let upstream = dir.join("u.sock");
        assert!(bridge.to_string_lossy().len() < 100, "AF_UNIX path budget");
        assert!(upstream.to_string_lossy().len() < 100, "AF_UNIX path budget");
        Self { dir, bridge, upstream }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn events() -> (queue::Sender<BridgeEvent>, queue::Receiver<BridgeEvent>) {
    queue::channel(1024, 8 * 1024 * 1024, |_| 0, |_| BridgeEvent::Closed {
        connection_seq: 0,
        session_id: "test".into(),
        reason: "test queue overflow".into(),
    })
}

fn spawn_upstream(path: &Path) -> mpsc::Receiver<WebSocket<UnixStream>> {
    let listener = UnixListener::bind(path).unwrap();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        if let Ok((stream, _)) = listener.accept() {
            if let Ok(socket) = tungstenite::accept(stream) {
                let _ = socket
                    .get_ref()
                    .set_read_timeout(Some(Duration::from_secs(10)));
                let _ = sender.send(socket);
            }
        }
    });
    receiver
}

fn spawn_upstream_n(path: &Path, count: usize) -> mpsc::Receiver<WebSocket<UnixStream>> {
    let listener = UnixListener::bind(path).unwrap();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        for _ in 0..count {
            let Ok((stream, _)) = listener.accept() else { break };
            let Ok(socket) = tungstenite::accept(stream) else { continue };
            let _ = socket
                .get_ref()
                .set_read_timeout(Some(Duration::from_secs(10)));
            if sender.send(socket).is_err() {
                break;
            }
        }
    });
    receiver
}

fn initialize_link(tui: &mut WebSocket<UnixStream>, upstream: &mut WebSocket<UnixStream>) {
    send(
        tui,
        json!({"id": "init", "method": "initialize", "params": {"clientInfo": {"name": "test", "version": "1"}, "capabilities": {"experimentalApi": true, "requestAttestation": false}}}),
    );
    let initialize = read(upstream).expect("initialize reaches app-server");
    assert_eq!(initialize["method"], "initialize");
    send(upstream, json!({"id": "init", "result": {"userAgent": "codex/0.170.0"}}));
    let reply = read(tui).expect("initialize reply reaches TUI");
    assert_eq!(reply["id"], "init");
    send(tui, json!({"method": "initialized"}));
    assert_eq!(
        read(upstream).expect("initialized reaches app-server")["method"],
        "initialized"
    );
}

fn start_bridge(
    fixture: &Fixture,
    owner: LeaseOwner,
    tag: &str,
) -> (
    BridgeHandle,
    queue::Receiver<BridgeEvent>,
    fractal_execution::backend::E1Fence,
) {
    start_bridge_with_authorizer(fixture, owner, tag, None)
}

fn start_bridge_with_authorizer(
    fixture: &Fixture,
    owner: LeaseOwner,
    tag: &str,
    resume_authorizer: Option<ResumeAuthorizer>,
) -> (
    BridgeHandle,
    queue::Receiver<BridgeEvent>,
    fractal_execution::backend::E1Fence,
) {
    let (sender, receiver) = events();
    let fence = fractal_execution::backend::E1Fence::new(None);
    let lease = BridgeLease::new();
    assert_eq!(lease.context_generation(), 0);
    let mut args = StartArgs::new(
        fixture.dir.clone(),
        1,
        format!("session-{tag}"),
        fixture.upstream.clone(),
        sender,
        fence.clone(),
        lease,
    );
    args.endpoint = Some(fixture.bridge.clone());
    args.connect_timeout = Duration::from_secs(2);
    args.handshake_timeout = Duration::from_secs(2);
    args.admission_timeout = Duration::from_millis(500);
    args.closing_grace = Duration::from_millis(120);
    args.max_message_bytes = 1024 * 1024;
    let handle = start_with_resume_authorizer(args, resume_authorizer).expect("bridge start");
    assert!(handle.endpoint().exists());
    assert!(handle.endpoint_url().starts_with("unix://"));
    match owner {
        LeaseOwner::Terminal => {
            handle.hello(7);
            handle.set_lease(LeaseOwner::Terminal, 7);
        }
        LeaseOwner::Gui => {
            handle.hello(8);
            handle.set_lease(LeaseOwner::Gui, 8);
        }
    }
    handle.set_thread("thread-1", 1);
    fence.set_identity(1, if owner == LeaseOwner::Terminal { 7 } else { 8 }, 1);
    (handle, receiver, fence)
}

fn connect_tui(path: &Path) -> WebSocket<UnixStream> {
    let socket = native_socket::connect(path, Duration::from_secs(3)).unwrap();
    let _ = socket
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(10)));
    socket
}

fn connect_tui_retry(path: &Path) -> WebSocket<UnixStream> {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match native_socket::connect(path, Duration::from_secs(3)) {
            Ok(socket) => {
                let _ = socket
                    .get_ref()
                    .set_read_timeout(Some(Duration::from_secs(10)));
                return socket;
            }
            Err(error) if Instant::now() < deadline => {
                let _ = error;
                std::thread::sleep(Duration::from_millis(40));
            }
            Err(error) => panic!("TUI reconnect failed: {error}"),
        }
    }
}

fn read_no_replay(socket: &mut WebSocket<UnixStream>) -> Option<Value> {
    loop {
        match socket.read() {
            Ok(Message::Text(text)) => return Some(serde_json::from_str(&text).unwrap()),
            Ok(Message::Binary(_)) | Ok(Message::Ping(_)) | Ok(Message::Pong(_)) | Ok(Message::Frame(_)) => continue,
            Ok(Message::Close(_)) => return None,
            Err(_) => return None,
        }
    }
}

fn send(socket: &mut WebSocket<UnixStream>, value: Value) {
    socket
        .send(Message::Text(value.to_string().into()))
        .unwrap();
}

fn read(socket: &mut WebSocket<UnixStream>) -> Option<Value> {
    loop {
        match socket.read() {
            Ok(Message::Text(text)) => return Some(serde_json::from_str(&text).unwrap()),
            Ok(Message::Binary(_)) | Ok(Message::Ping(_)) | Ok(Message::Pong(_)) | Ok(Message::Frame(_)) => continue,
            Ok(Message::Close(_)) => return None,
            Err(error) if timeout(&error) => return None,
            Err(error) => panic!("websocket read failed: {error}"),
        }
    }
}

fn timeout(error: &tungstenite::Error) -> bool {
    match error {
        tungstenite::Error::Io(error) => matches!(
            error.kind(),
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
        ) || error.raw_os_error() == Some(10060),
        _ => false,
    }
}

fn wait_event(
    receiver: &queue::Receiver<BridgeEvent>,
    predicate: impl Fn(&BridgeEvent) -> bool,
    timeout: Duration,
) -> BridgeEvent {
    let deadline = Instant::now() + timeout;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            panic!("timed out waiting for bridge event");
        }
        match receiver.recv_timeout(left) {
            Ok(event) if predicate(&event) => return event,
            Ok(_) => {}
            Err(error) => panic!("bridge event wait failed: {error:?}"),
        }
    }
}

fn setup(tag: &str, owner: LeaseOwner) -> (Fixture, BridgeHandle, queue::Receiver<BridgeEvent>, fractal_execution::backend::E1Fence, WebSocket<UnixStream>, WebSocket<UnixStream>) {
    setup_with_authorizer(tag, owner, None)
}

fn setup_with_authorizer(
    tag: &str,
    owner: LeaseOwner,
    resume_authorizer: Option<ResumeAuthorizer>,
) -> (Fixture, BridgeHandle, queue::Receiver<BridgeEvent>, fractal_execution::backend::E1Fence, WebSocket<UnixStream>, WebSocket<UnixStream>) {
    let fixture = Fixture::new(tag);
    let upstream_rx = spawn_upstream(&fixture.upstream);
    let (handle, receiver, fence) = start_bridge_with_authorizer(&fixture, owner, tag, resume_authorizer);
    let mut tui = connect_tui(&fixture.bridge);
    let mut upstream = upstream_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("upstream attach");
    wait_event(&receiver, |event| matches!(event, BridgeEvent::Attached { .. }), Duration::from_secs(3));
    // Attach handshake: initialize + initialized.
    send(&mut tui, json!({"id": "init", "method": "initialize", "params": {"clientInfo": {"name": "test", "version": "1"}, "capabilities": {"experimentalApi": true, "requestAttestation": false}}}));
    let initialize = read(&mut upstream).expect("initialize reaches app-server");
    assert_eq!(initialize["method"], "initialize");
    send(&mut upstream, json!({"id": "init", "result": {"userAgent": "codex/0.170.0"}}));
    let reply = read(&mut tui).expect("initialize reply reaches TUI");
    assert_eq!(reply["id"], "init");
    send(&mut tui, json!({"method": "initialized"}));
    assert_eq!(read(&mut upstream).expect("initialized reaches app-server")["method"], "initialized");
    (fixture, handle, receiver, fence, tui, upstream)
}

fn turn_start(id: &str, thread: &str, text: &str) -> Value {
    json!({
        "id": id,
        "method": "turn/start",
        "params": {
            "threadId": thread,
            "input": [{"type": "text", "text": text, "text_elements": []}],
            "model": "gpt-test",
            "effort": "high",
            "cwd": "C:\\synthetic"
        }
    })
}

fn thread_request(id: &str, method: &str, thread: &str) -> Value {
    let mut params = json!({"cwd": "C:\\synthetic"});
    if method == "thread/resume" {
        params["threadId"] = Value::String(thread.to_string());
    }
    json!({"id": id, "method": method, "params": params})
}

fn assert_no_context_compacted(receiver: &queue::Receiver<BridgeEvent>, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        match receiver.recv_timeout(left) {
            Ok(BridgeEvent::ContextCompacted { .. }) => {
                panic!("unrelated/legacy frame produced ContextCompacted")
            }
            Ok(_) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => return,
            Err(error) => panic!("bridge event wait failed: {error:?}"),
        }
    }
}

fn assert_no_thread_changed(receiver: &queue::Receiver<BridgeEvent>, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        match receiver.recv_timeout(left) {
            Ok(BridgeEvent::ThreadChanged { .. }) => panic!("stale thread reply became current"),
            Ok(_) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => return,
            Err(error) => panic!("bridge event wait failed: {error:?}"),
        }
    }
}

fn empty_components(thread: &str) -> fractal_execution::backend::TurnComponents {
    fractal_execution::backend::TurnComponents {
        memo: None,
        mark: None,
        thread_id: thread.into(),
        input_sha256: String::new(),
        input_bytes: 0,
    }
}

fn admission(attempt: &str, origin: &str, text: &str, memory_epoch: u64) -> E1Admission {
    E1Admission {
        attempt_id: attempt.into(),
        origin_id: origin.into(),
        packet_id: "packet-1".into(),
        text: text.into(),
        revisions: vec![E1Revision { source_id: "s".into(), memory_id: "m".into(), revision: 1 }],
        revision_key: "s/m/1".into(),
        owner_epoch: 1,
        client_generation: 7,
        context_generation: 1,
        memory_epoch,
        admitted_at_ms: 1,
    }
}

#[test]
fn turn_start_requires_terminal_lease() {
    let fixture = Fixture::new("lease");
    let upstream_rx = spawn_upstream(&fixture.upstream);
    let (handle, receiver, _fence) = start_bridge(&fixture, LeaseOwner::Gui, "lease");
    let mut tui = connect_tui(&fixture.bridge);
    let mut upstream = upstream_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    wait_event(&receiver, |event| matches!(event, BridgeEvent::Attached { .. }), Duration::from_secs(2));
    send(&mut tui, turn_start("r1", "thread-1", "hello"));
    let reply = read(&mut tui).expect("local lease rejection");
    assert_eq!(reply["error"]["code"], -32000);
    assert_eq!(reply["error"]["message"], "lease_held");
    assert!(read(&mut upstream).is_none(), "gated turn must not reach app-server");
    handle.close();
}

#[test]
fn original_input_metadata_is_preserved() {
    let (_fixture, handle, receiver, _fence, mut tui, mut upstream) = setup("metadata", LeaseOwner::Terminal);
    let original_text = json!({
        "type": "text",
        "text": "hello",
        "text_elements": [{"start": 0, "end": 5}]
    });
    let original_image = json!({
        "type": "image",
        "url": "file:///synthetic.png",
        "detail": "high"
    });
    send(&mut tui, json!({
        "id": "r1",
        "method": "turn/start",
        "params": {
            "threadId": "thread-1",
            "input": [original_text.clone(), original_image.clone()],
            "model": "gpt-test",
            "effort": "high",
            "cwd": "C:\\synthetic"
        }
    }));
    let BridgeEvent::Admit { request_key, .. } = wait_event(&receiver, |event| matches!(event, BridgeEvent::Admit { .. }), Duration::from_secs(3)) else { unreachable!() };
    let mut components = empty_components("thread-1");
    components.memo = Some(admission("attempt-meta", "origin-meta", "MEMO", 0));
    assert!(handle.admit_result(request_key, AdmitDecision::Write {
        attempt_id: "attempt-meta".into(),
        origin_id: "origin-meta".into(),
        context_generation: 1,
        components,
    }));
    let forwarded = read(&mut upstream).expect("metadata turn/start");
    let input = forwarded["params"]["input"].as_array().unwrap();
    assert_eq!(input.len(), 3);
    assert_eq!(input[0]["text"], "MEMO");
    assert_eq!(input[0]["text_elements"], json!([]));
    assert_eq!(input[1], original_text);
    assert_eq!(input[2], original_image);
    send(&mut upstream, json!({"id": "r1", "result": {"turn": {"id": "turn-meta"}}}));
    let _ = read(&mut tui).expect("metadata reply");
    handle.close();
}

#[test]
fn lease_revoked_between_admit_and_write_is_unwritten() {
    let (_fixture, handle, receiver, _fence, mut tui, mut upstream) = setup("revoke", LeaseOwner::Terminal);
    send(&mut tui, turn_start("r1", "thread-1", "revoked"));
    let BridgeEvent::Admit { request_key, .. } = wait_event(&receiver, |event| matches!(event, BridgeEvent::Admit { .. }), Duration::from_secs(3)) else { unreachable!() };
    handle.set_lease(LeaseOwner::Gui, 8);
    assert!(handle.admit_result(request_key, AdmitDecision::Write {
        attempt_id: "attempt-revoked".into(),
        origin_id: "origin-revoked".into(),
        context_generation: 1,
        components: empty_components("thread-1"),
    }));
    let denied = read(&mut tui).expect("final gate rejection");
    assert!(denied["error"]["code"] == -32000);
    let unwritten = wait_event(&receiver, |event| matches!(event, BridgeEvent::Unwritten { .. }), Duration::from_secs(2));
    let BridgeEvent::Unwritten { reason, .. } = unwritten else { unreachable!() };
    assert!(reason.contains("lease") || reason.contains("generation"));
    let _ = upstream
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(250)));
    assert!(read(&mut upstream).is_none(), "revoked lease must not write");
    handle.close();
}

#[test]
fn thread_start_under_gui_lease_is_unwritten() {
    let (_fixture, handle, receiver, _fence, mut tui, mut upstream) = setup("thread-gate", LeaseOwner::Gui);
    send(&mut tui, json!({"id": "s1", "method": "thread/start", "params": {"cwd": "C:\\synthetic"}}));
    let denied = read(&mut tui).expect("gui-owned thread/start is rejected");
    assert_eq!(denied["error"]["code"], -32000);
    assert_eq!(denied["error"]["message"], "lease_held");
    let unwritten = wait_event(&receiver, |event| matches!(event, BridgeEvent::Unwritten { .. }), Duration::from_secs(2));
    let BridgeEvent::Unwritten { method, .. } = unwritten else { unreachable!() };
    assert_eq!(method, "thread/start");
    let _ = upstream
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(250)));
    assert!(read(&mut upstream).is_none());
    handle.close();
}

#[test]
fn host_rejection_is_unwritten_and_not_forwarded() {
    assert_eq!(bridge_impl::BRIDGE_SCHEMA, "fractal.e1.native_bridge.v1");
    let (_fixture, handle, receiver, _fence, mut tui, mut upstream) = setup("reject", LeaseOwner::Terminal);
    send(&mut tui, turn_start("r1", "thread-1", "denied"));
    let BridgeEvent::Admit { request_key, .. } = wait_event(&receiver, |event| matches!(event, BridgeEvent::Admit { .. }), Duration::from_secs(3)) else { unreachable!() };
    assert!(handle.admit_result(request_key, AdmitDecision::Reject {
        code: -32000,
        message: "synthetic host rejection".into(),
    }));
    let reply = read(&mut tui).expect("host rejection reaches TUI");
    assert_eq!(reply["error"]["code"], -32000);
    assert_eq!(reply["error"]["message"], "synthetic host rejection");
    wait_event(&receiver, |event| matches!(event, BridgeEvent::Unwritten { .. }), Duration::from_secs(2));
    let _ = upstream
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(250)));
    assert!(read(&mut upstream).is_none(), "rejected turn must not be written");
    handle.close();
}

#[test]
fn turn_start_admits_full_params_and_reports_exact_ack() {
    let (_fixture, handle, receiver, _fence, mut tui, mut upstream) = setup("ack", LeaseOwner::Terminal);
    send(&mut tui, turn_start("r1", "thread-1", "hello native"));
    let admit = wait_event(&receiver, |event| matches!(event, BridgeEvent::Admit { .. }), Duration::from_secs(3));
    let BridgeEvent::Admit { request_key, params, native_request_id, .. } = admit else { unreachable!() };
    assert_eq!(native_request_id, json!("r1"));
    assert_eq!(params["model"], "gpt-test");
    assert_eq!(params["effort"], "high");
    assert_eq!(params["cwd"], "C:\\synthetic");
    let decision = AdmitDecision::Write {
        attempt_id: "attempt-1".into(),
        origin_id: "origin-1".into(),
        context_generation: 1,
        components: empty_components("thread-1"),
    };
    assert!(handle.admit_result(request_key, decision));
    let written = wait_event(&receiver, |event| matches!(event, BridgeEvent::Written { .. }), Duration::from_secs(3));
    let BridgeEvent::Written { input_sha256, input_bytes, frame_sha256, frame_bytes, components, .. } = written else { unreachable!() };
    assert_eq!(input_bytes, "hello native".len() as u64);
    assert_eq!(input_sha256.len(), 64);
    assert_eq!(frame_bytes > 0, true);
    assert_eq!(frame_sha256.len(), 64);
    assert!(components.memo.is_none());
    let forwarded = read(&mut upstream).expect("turn/start reaches app-server");
    assert_eq!(forwarded["id"], "r1");
    assert_eq!(forwarded["method"], "turn/start");
    assert_eq!(forwarded["params"]["model"], "gpt-test");
    assert_eq!(forwarded["params"]["input"][0]["text"], "hello native");
    send(&mut upstream, json!({"id": "r1", "result": {"turn": {"id": "turn-1"}}}));
    let accepted = wait_event(&receiver, |event| matches!(event, BridgeEvent::ExactAccepted { .. }), Duration::from_secs(3));
    let BridgeEvent::ExactAccepted { thread_id, turn_id, attempt_id, .. } = accepted else { unreachable!() };
    assert_eq!(thread_id, "thread-1");
    assert_eq!(turn_id, "turn-1");
    assert_eq!(attempt_id, "attempt-1");
    let reply = read(&mut tui).expect("TUI gets native response");
    assert_eq!(reply["id"], "r1");
    assert_eq!(reply["result"]["turn"]["id"], "turn-1");
    handle.close();
}

#[test]
fn memo_is_written_and_stale_memo_is_dropped() {
    let (_fixture, handle, receiver, fence, mut tui, mut upstream) = setup("memo", LeaseOwner::Terminal);
    send(&mut tui, turn_start("r1", "thread-1", "ordinary"));
    let admit = wait_event(&receiver, |event| matches!(event, BridgeEvent::Admit { .. }), Duration::from_secs(3));
    let BridgeEvent::Admit { request_key, .. } = admit else { unreachable!() };
    let mut components = empty_components("thread-1");
    components.memo = Some(admission("attempt-1", "origin-1", "MEMO", 0));
    assert!(handle.admit_result(request_key, AdmitDecision::Write {
        attempt_id: "attempt-1".into(),
        origin_id: "origin-1".into(),
        context_generation: 1,
        components,
    }));
    let forwarded = read(&mut upstream).expect("turn/start");
    assert_eq!(forwarded["params"]["input"][0]["text"], "MEMO");
    assert_eq!(forwarded["params"]["input"][1]["text"], "ordinary");
    let written = wait_event(&receiver, |event| matches!(event, BridgeEvent::Written { memo_omitted: None, .. }), Duration::from_secs(3));
    let BridgeEvent::Written { components, .. } = written else { unreachable!() };
    assert!(components.memo.is_some());
    send(&mut upstream, json!({"id": "r1", "result": {"turn": {"id": "turn-1"}}}));
    let _ = read(&mut tui).expect("turn reply");

    // A rule change between admission and the final gate drops only the memo;
    // the mark/ordinary text path keeps its native input.
    fence.bump_memory_epoch();
    send(&mut tui, turn_start("r2", "thread-1", "ordinary two"));
    let admit = wait_event(&receiver, |event| matches!(event, BridgeEvent::Admit { .. }), Duration::from_secs(3));
    let BridgeEvent::Admit { request_key, .. } = admit else { unreachable!() };
    let mut components = empty_components("thread-1");
    components.memo = Some(admission("attempt-2", "origin-2", "STALE MEMO", 0));
    assert!(handle.admit_result(request_key, AdmitDecision::Write {
        attempt_id: "attempt-2".into(),
        origin_id: "origin-2".into(),
        context_generation: 1,
        components,
    }));
    let forwarded = read(&mut upstream).expect("stale memo turn/start");
    assert_eq!(forwarded["params"]["input"][0]["text"], "ordinary two");
    let written = wait_event(&receiver, |event| matches!(event, BridgeEvent::Written { memo_omitted: Some(_), .. }), Duration::from_secs(3));
    let BridgeEvent::Written { components, .. } = written else { unreachable!() };
    assert!(components.memo.is_none());
    send(&mut upstream, json!({"id": "r2", "result": {"turn": {"id": "turn-2"}}}));
    let _ = read(&mut tui).expect("stale reply");
    handle.close();
}

#[test]
fn approval_routes_to_terminal_and_gui_once() {
    let (_fixture, handle, receiver, _fence, mut tui, mut upstream) = setup("approval", LeaseOwner::Terminal);
    upstream.send(Message::Text(json!({
        "id": 11,
        "method": "item/commandExecution/requestApproval",
        "params": {"threadId": "thread-1", "turnId": "turn-1", "itemId": "item-1", "kind": "command", "availableDecisions": ["accept", "decline"]}
    }).to_string().into())).unwrap();
    let terminal_request = wait_event(&receiver, |event| matches!(event, BridgeEvent::ServerRequest { owner: PermissionOwner::Terminal, .. }), Duration::from_secs(3));
    let BridgeEvent::ServerRequest { request_key, .. } = terminal_request else { unreachable!() };
    let tui_request = read(&mut tui).expect("terminal owner receives request");
    assert_eq!(tui_request["id"], 11);
    send(&mut tui, json!({"id": 11, "result": {"decision": "accept"}}));
    let upstream_reply = read(&mut upstream).expect("approval reaches app-server");
    assert_eq!(upstream_reply["id"], 11);
    assert_eq!(upstream_reply["result"]["decision"], "accept");
    wait_event(&receiver, |event| matches!(event, BridgeEvent::ServerRequestResolved { .. }), Duration::from_secs(2));
    let _ = request_key;

    handle.set_lease(LeaseOwner::Gui, 8);
    upstream.send(Message::Text(json!({
        "id": 12,
        "method": "item/fileChange/requestApproval",
        "params": {"threadId": "thread-1", "turnId": "turn-1", "itemId": "item-2", "availableDecisions": ["accept", "decline"]}
    }).to_string().into())).unwrap();
    let gui_request = wait_event(&receiver, |event| matches!(event, BridgeEvent::ServerRequest { owner: PermissionOwner::Gui, .. }), Duration::from_secs(3));
    let BridgeEvent::ServerRequest { request_key, .. } = gui_request else { unreachable!() };
    assert!(read(&mut tui).is_none(), "gui-owned request is not shown in stock TUI");
    assert!(handle.permission_result(&request_key, json!({"decision": "decline"})));
    let upstream_reply = read(&mut upstream).expect("gui decision reaches app-server");
    assert_eq!(upstream_reply["id"], 12);
    assert_eq!(upstream_reply["result"]["decision"], "decline");
    assert!(!handle.permission_result(&request_key, json!({"decision": "accept"})), "one decision only");
    handle.close();
}

#[test]
fn thread_start_rebinds_and_late_old_terminal_keeps_attempt() {
    let (_fixture, handle, receiver, _fence, mut tui, mut upstream) = setup("thread", LeaseOwner::Terminal);
    send(&mut tui, turn_start("r1", "thread-1", "old"));
    let BridgeEvent::Admit { request_key, .. } = wait_event(&receiver, |event| matches!(event, BridgeEvent::Admit { .. }), Duration::from_secs(3)) else { unreachable!() };
    assert!(handle.admit_result(request_key, AdmitDecision::Write {
        attempt_id: "attempt-old".into(),
        origin_id: "origin-old".into(),
        context_generation: 1,
        components: empty_components("thread-1"),
    }));
    assert_eq!(read(&mut upstream).expect("old turn")["id"], "r1");
    send(&mut upstream, json!({"id": "r1", "result": {"turn": {"id": "turn-old"}}}));
    wait_event(&receiver, |event| matches!(event, BridgeEvent::ExactAccepted { .. }), Duration::from_secs(3));
    let _ = read(&mut tui).expect("old turn reply");

    send(&mut tui, json!({"id": "s2", "method": "thread/start", "params": {"cwd": "C:\\synthetic"}}));
    assert_eq!(read(&mut upstream).expect("thread/start")["id"], "s2");
    send(&mut upstream, json!({"id": "s2", "result": {"thread": {"id": "thread-2"}}}));
    let changed = wait_event(&receiver, |event| matches!(event, BridgeEvent::ThreadChanged { .. }), Duration::from_secs(3));
    let BridgeEvent::ThreadChanged { previous_thread_id, thread_id, .. } = changed else { unreachable!() };
    assert_eq!(previous_thread_id, "thread-1");
    assert_eq!(thread_id, "thread-2");
    assert_eq!(read(&mut tui).expect("thread/start reply")["result"]["thread"]["id"], "thread-2");

    upstream.send(Message::Text(json!({
        "method": "turn/completed",
        "params": {"threadId": "thread-1", "turn": {"id": "turn-old", "status": "completed"}}
    }).to_string().into())).unwrap();
    let terminal = wait_event(&receiver, |event| matches!(event, BridgeEvent::NativeTerminal { .. }), Duration::from_secs(3));
    let BridgeEvent::NativeTerminal { attempt_id, thread_id, turn_id, status, .. } = terminal else { unreachable!() };
    assert_eq!(attempt_id.as_deref(), Some("attempt-old"));
    assert_eq!(thread_id, "thread-1");
    assert_eq!(turn_id, "turn-old");
    assert_eq!(status, "completed");
    handle.close();
}

#[test]
fn closing_interrupts_active_turn_and_rejects_new_input() {
    let (_fixture, handle, receiver, _fence, mut tui, mut upstream) = setup("closing", LeaseOwner::Terminal);
    send(&mut tui, turn_start("r1", "thread-1", "active"));
    let BridgeEvent::Admit { request_key, .. } = wait_event(&receiver, |event| matches!(event, BridgeEvent::Admit { .. }), Duration::from_secs(3)) else { unreachable!() };
    assert!(handle.admit_result(request_key, AdmitDecision::Write {
        attempt_id: "attempt-close".into(),
        origin_id: "origin-close".into(),
        context_generation: 1,
        components: empty_components("thread-1"),
    }));
    let _ = read(&mut upstream).expect("active turn");
    send(&mut upstream, json!({"id": "r1", "result": {"turn": {"id": "turn-active"}}}));
    wait_event(&receiver, |event| matches!(event, BridgeEvent::ExactAccepted { .. }), Duration::from_secs(3));
    let _ = read(&mut tui).expect("active reply");

    handle.set_closing("test closing");
    let interrupt = read(&mut upstream).expect("closing sends address interrupt");
    assert_eq!(interrupt["method"], "turn/interrupt");
    assert_eq!(interrupt["params"]["threadId"], "thread-1");
    assert_eq!(interrupt["params"]["turnId"], "turn-active");
    send(&mut tui, turn_start("r2", "thread-1", "blocked"));
    let reply = read(&mut tui).expect("closing rejection");
    assert_eq!(reply["error"]["message"], "closing");
    let unknown = wait_event(&receiver, |event| matches!(event, BridgeEvent::Unknown { .. }), Duration::from_secs(3));
    let BridgeEvent::Unknown { attempt_id, detail, .. } = unknown else { unreachable!() };
    assert_eq!(attempt_id, "attempt-close");
    assert!(detail.contains("no native terminal"));
    wait_event(&receiver, |event| matches!(event, BridgeEvent::Closed { .. }), Duration::from_secs(3));
    let _ = read(&mut tui);
    handle.close();
}

#[test]
fn steer_keeps_active_attempt_without_second_memo() {
    let (_fixture, handle, receiver, _fence, mut tui, mut upstream) = setup("steer", LeaseOwner::Terminal);
    send(&mut tui, turn_start("r1", "thread-1", "first"));
    let BridgeEvent::Admit { request_key, .. } = wait_event(&receiver, |event| matches!(event, BridgeEvent::Admit { .. }), Duration::from_secs(3)) else { unreachable!() };
    assert!(handle.admit_result(request_key, AdmitDecision::Write {
        attempt_id: "attempt-1".into(),
        origin_id: "origin-1".into(),
        context_generation: 1,
        components: empty_components("thread-1"),
    }));
    assert_eq!(read(&mut upstream).expect("turn/start")["id"], "r1");
    send(&mut upstream, json!({"id": "r1", "result": {"turn": {"id": "turn-1"}}}));
    wait_event(&receiver, |event| matches!(event, BridgeEvent::ExactAccepted { .. }), Duration::from_secs(3));
    let _ = read(&mut tui).expect("turn reply");

    send(&mut tui, json!({
        "id": "steer-1",
        "method": "turn/steer",
        "params": {
            "threadId": "thread-1",
            "expectedTurnId": "turn-1",
            "input": [{"type": "text", "text": "more", "text_elements": []}]
        }
    }));
    let BridgeEvent::Admit { request_key, method, params, .. } = wait_event(&receiver, |event| matches!(event, BridgeEvent::Admit { .. }), Duration::from_secs(3)) else { unreachable!() };
    assert_eq!(method, "turn/steer");
    assert_eq!(params["expectedTurnId"], "turn-1");
    assert!(handle.admit_result(request_key, AdmitDecision::Write {
        attempt_id: "attempt-1".into(),
        origin_id: "origin-2".into(),
        context_generation: 1,
        components: empty_components("thread-1"),
    }));
    let forwarded = read(&mut upstream).expect("turn/steer");
    assert_eq!(forwarded["method"], "turn/steer");
    assert_eq!(forwarded["params"]["expectedTurnId"], "turn-1");
    assert_eq!(forwarded["params"]["input"][0]["text"], "more");
    send(&mut upstream, json!({"id": "steer-1", "result": {"turnId": "turn-1"}}));
    let accepted = wait_event(&receiver, |event| matches!(event, BridgeEvent::SteerAccepted { .. }), Duration::from_secs(3));
    let BridgeEvent::SteerAccepted { attempt_id, turn_id, .. } = accepted else { unreachable!() };
    assert_eq!(attempt_id, "attempt-1");
    assert_eq!(turn_id, "turn-1");
    let reply = read(&mut tui).expect("steer reply");
    assert_eq!(reply["id"], "steer-1");
    handle.close();
}

#[test]
fn unknown_client_method_keeps_owner_gate_and_native_error() {
    let (_fixture, handle, receiver, _fence, mut tui, mut upstream) = setup("unknown", LeaseOwner::Terminal);
    send(&mut tui, json!({"id": "u1", "method": "definitely/unknown", "params": {}}));
    let forwarded = read(&mut upstream).expect("unknown method reaches pinned app-server");
    assert_eq!(forwarded["id"], "u1");
    send(&mut upstream, json!({"id": "u1", "error": {"code": -32600, "message": "Invalid request: unknown variant"}}));
    let reply = read(&mut tui).expect("native error reaches TUI");
    assert_eq!(reply["error"]["code"], -32600);
    assert_eq!(reply["error"]["message"], "Invalid request: unknown variant");
    let _ = &receiver;

    handle.set_lease(LeaseOwner::Gui, 8);
    let _ = upstream
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(250)));
    send(&mut tui, json!({"id": "u2", "method": "definitely/unknown", "params": {}}));
    let reply = read(&mut tui).expect("gui-owned unknown is locally gated");
    assert_eq!(reply["error"]["code"], -32000);
    assert_eq!(reply["error"]["message"], "lease_held");
    assert!(read(&mut upstream).is_none(), "owner gate must close the upstream path");
    handle.close();
}

#[test]
fn disconnect_marks_pending_turn_unknown_without_retry() {
    let (_fixture, handle, receiver, _fence, mut tui, mut upstream) = setup("disconnect", LeaseOwner::Terminal);
    send(&mut tui, turn_start("r1", "thread-1", "pending"));
    let BridgeEvent::Admit { request_key, .. } = wait_event(&receiver, |event| matches!(event, BridgeEvent::Admit { .. }), Duration::from_secs(3)) else { unreachable!() };
    assert!(handle.admit_result(request_key, AdmitDecision::Write {
        attempt_id: "attempt-1".into(),
        origin_id: "origin-1".into(),
        context_generation: 1,
        components: empty_components("thread-1"),
    }));
    assert_eq!(read(&mut upstream).expect("turn/start")["id"], "r1");
    drop(tui);
    let unknown = wait_event(&receiver, |event| matches!(event, BridgeEvent::Unknown { .. }), Duration::from_secs(3));
    let BridgeEvent::Unknown { attempt_id, detail, .. } = unknown else { unreachable!() };
    assert_eq!(attempt_id, "attempt-1");
    assert!(detail.contains("no retry") || detail.contains("closed"));
    assert!(read_no_replay(&mut upstream).is_none(), "disconnect must not replay the turn");
    handle.close();
}

#[test]
fn resolved_elsewhere_drops_late_terminal_answer() {
    let (_fixture, handle, receiver, _fence, mut tui, mut upstream) = setup("resolved", LeaseOwner::Terminal);
    upstream.send(Message::Text(json!({
        "id": 21,
        "method": "item/commandExecution/requestApproval",
        "params": {"threadId": "thread-1", "turnId": "turn-1", "itemId": "item-1", "kind": "command", "availableDecisions": ["accept", "decline"]}
    }).to_string().into())).unwrap();
    wait_event(&receiver, |event| matches!(event, BridgeEvent::ServerRequest { .. }), Duration::from_secs(3));
    let _ = read(&mut tui).expect("terminal request");
    upstream.send(Message::Text(json!({
        "method": "serverRequest/resolved",
        "params": {"threadId": "thread-1", "requestId": 21}
    }).to_string().into())).unwrap();
    wait_event(&receiver, |event| matches!(event, BridgeEvent::ServerRequestResolved { .. }), Duration::from_secs(3));
    let _ = upstream
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(250)));
    send(&mut tui, json!({"id": 21, "result": {"decision": "accept"}}));
    assert!(read(&mut upstream).is_none(), "late answer must not be written");
    handle.close();
}

#[test]
fn mark_only_input_is_written_without_a_memo() {
    let (_fixture, handle, receiver, fence, mut tui, mut upstream) = setup("mark", LeaseOwner::Terminal);
    fence.bump_memory_epoch();
    send(&mut tui, turn_start("r1", "thread-1", "ordinary"));
    let BridgeEvent::Admit { request_key, .. } = wait_event(&receiver, |event| matches!(event, BridgeEvent::Admit { .. }), Duration::from_secs(3)) else { unreachable!() };
    let mut components = empty_components("thread-1");
    components.mark = Some(E1WithdrawalMark {
        event_id: "withdraw-1".into(),
        retired: MemRevision { source_id: "s".into(), memory_id: "m".into(), revision: 1 },
        withdrawn: MemRevision { source_id: "s".into(), memory_id: "m".into(), revision: 2 },
        condition: String::new(),
        text: "WITHDRAWAL MARK".into(),
    });
    assert!(handle.admit_result(request_key, AdmitDecision::Write {
        attempt_id: "attempt-mark".into(),
        origin_id: "origin-mark".into(),
        context_generation: 1,
        components,
    }));
    let forwarded = read(&mut upstream).expect("mark turn/start");
    assert_eq!(forwarded["params"]["input"][0]["text"], "WITHDRAWAL MARK");
    assert_eq!(forwarded["params"]["input"][1]["text"], "ordinary");
    let written = wait_event(&receiver, |event| matches!(event, BridgeEvent::Written { .. }), Duration::from_secs(3));
    let BridgeEvent::Written { components, .. } = written else { unreachable!() };
    assert!(components.mark.is_some());
    assert!(components.memo.is_none());
    send(&mut upstream, json!({"id": "r1", "result": {"turn": {"id": "turn-mark"}}}));
    let _ = read(&mut tui).expect("mark reply");
    handle.close();
}

#[test]
fn stop_requires_terminal_lease_and_forwards_exact_ids() {
    let (_fixture, handle, _receiver, _fence, mut tui, mut upstream) = setup("stop", LeaseOwner::Terminal);
    send(&mut tui, json!({"id": "stop-1", "method": "turn/interrupt", "params": {"threadId": "thread-1", "turnId": "turn-1"}}));
    let stop = read(&mut upstream).expect("owner stop reaches app-server");
    assert_eq!(stop["method"], "turn/interrupt");
    assert_eq!(stop["params"]["threadId"], "thread-1");
    assert_eq!(stop["params"]["turnId"], "turn-1");
    send(&mut upstream, json!({"id": "stop-1", "result": {}}));
    assert_eq!(read(&mut tui).expect("stop reply")["id"], "stop-1");

    handle.set_lease(LeaseOwner::Gui, 8);
    let _ = upstream
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(250)));
    send(&mut tui, json!({"id": "stop-2", "method": "turn/interrupt", "params": {"threadId": "thread-1", "turnId": "turn-1"}}));
    let denied = read(&mut tui).expect("gui-owned stop is locally rejected");
    assert_eq!(denied["error"]["code"], -32000);
    assert_eq!(denied["error"]["message"], "lease_held");
    assert!(read(&mut upstream).is_none(), "gui stop must not reach app-server");
    handle.close();
}

#[test]
fn reconnect_gets_monotonic_keys_and_old_admit_is_stale() {
    let fixture = Fixture::new("reconnect");
    let upstream_rx = spawn_upstream_n(&fixture.upstream, 2);
    let (handle, receiver, fence) = start_bridge(&fixture, LeaseOwner::Terminal, "reconnect");
    let mut first_tui = connect_tui(&fixture.bridge);
    let mut first_upstream = upstream_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    wait_event(&receiver, |event| matches!(event, BridgeEvent::Attached { .. }), Duration::from_secs(3));
    initialize_link(&mut first_tui, &mut first_upstream);
    send(&mut first_tui, turn_start("old", "thread-1", "old peer"));
    let BridgeEvent::Admit { request_key: old_key, .. } = wait_event(&receiver, |event| matches!(event, BridgeEvent::Admit { .. }), Duration::from_secs(3)) else { unreachable!() };
    drop(first_tui);
    drop(first_upstream);
    wait_event(&receiver, |event| matches!(event, BridgeEvent::Closed { .. }), Duration::from_secs(3));
    std::thread::sleep(Duration::from_millis(150));

    let mut second_tui = connect_tui_retry(&fixture.bridge);
    let mut second_upstream = upstream_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    wait_event(&receiver, |event| matches!(event, BridgeEvent::Attached { .. }), Duration::from_secs(3));
    handle.hello(9);
    handle.set_lease(LeaseOwner::Terminal, 9);
    handle.set_thread("thread-1", 2);
    fence.set_identity(1, 9, 2);
    initialize_link(&mut second_tui, &mut second_upstream);
    send(&mut second_tui, turn_start("new", "thread-1", "new peer"));
    let BridgeEvent::Admit { request_key: new_key, .. } = wait_event(&receiver, |event| matches!(event, BridgeEvent::Admit { .. }), Duration::from_secs(3)) else { unreachable!() };
    assert!(new_key > old_key, "request keys must be monotonic across reconnect");
    assert!(!handle.admit_result(old_key, AdmitDecision::Write {
        attempt_id: "old-attempt".into(),
        origin_id: "old-origin".into(),
        context_generation: 1,
        components: empty_components("thread-1"),
    }), "old admit_result must not apply to the new peer");
    assert!(handle.admit_result(new_key, AdmitDecision::Write {
        attempt_id: "new-attempt".into(),
        origin_id: "new-origin".into(),
        context_generation: 2,
        components: empty_components("thread-1"),
    }));
    let forwarded = read(&mut second_upstream).expect("new turn/start");
    assert_eq!(forwarded["id"], "new");
    send(&mut second_upstream, json!({"id": "new", "result": {"turn": {"id": "turn-new"}}}));
    wait_event(&receiver, |event| matches!(event, BridgeEvent::ExactAccepted { .. }), Duration::from_secs(3));
    let _ = read(&mut second_tui).expect("new reply");
    handle.close();
}

#[test]
fn peer_hello_does_not_replace_confirmed_input_generation() {
    let (_fixture, handle, receiver, fence, mut tui, mut upstream) =
        setup("hello-generation", LeaseOwner::Terminal);
    // Host Attached: terminal input generation 7 is confirmed, while the new
    // peer handshake sequence is 8.
    handle.update_binding(LeaseOwner::Terminal, 7, "thread-1", 1);
    handle.hello(8);
    assert_eq!(handle.lease_snapshot_for_test(), (LeaseOwner::Terminal, 7, "thread-1".into(), 1));
    assert_eq!(fence.client_generation(), 7);

    send(&mut tui, turn_start("hello-turn", "thread-1", "generation mismatch"));
    let BridgeEvent::Admit { request_key, .. } =
        wait_event(&receiver, |event| matches!(event, BridgeEvent::Admit { .. }), Duration::from_secs(3))
    else { unreachable!() };
    assert!(handle.admit_result(request_key, AdmitDecision::Write {
        attempt_id: "hello-attempt".into(),
        origin_id: "hello-origin".into(),
        context_generation: 1,
        components: empty_components("thread-1"),
    }));
    let forwarded = read(&mut upstream).expect("admitted turn reaches app-server");
    assert_eq!(forwarded["id"], "hello-turn");
    wait_event(&receiver, |event| matches!(event, BridgeEvent::Written { .. }), Duration::from_secs(3));
    send(&mut upstream, json!({"id": "hello-turn", "result": {"turn": {"id": "hello-native-turn"}}}));
    wait_event(&receiver, |event| matches!(event, BridgeEvent::ExactAccepted { .. }), Duration::from_secs(3));
    let _ = read(&mut tui).expect("exact ACK reaches TUI");

    // A terminal approval reply is still keyed by the confirmed input
    // generation, not by the peer sequence.
    upstream.send(Message::Text(json!({
        "id": 41,
        "method": "item/commandExecution/requestApproval",
        "params": {"threadId": "thread-1", "turnId": "hello-native-turn", "itemId": "item-41",
                   "kind": "command", "availableDecisions": ["accept", "decline"]}
    }).to_string().into())).unwrap();
    wait_event(&receiver, |event| matches!(event, BridgeEvent::ServerRequest { owner: PermissionOwner::Terminal, .. }), Duration::from_secs(3));
    assert_eq!(read(&mut tui).expect("terminal request")["id"], 41);
    send(&mut tui, json!({"id": 41, "result": {"decision": "accept"}}));
    assert_eq!(read(&mut upstream).expect("approval reply")["result"]["decision"], "accept");
    wait_event(&receiver, |event| matches!(event, BridgeEvent::ServerRequestResolved { .. }), Duration::from_secs(3));
    handle.close();
}

#[test]
fn peer_hello_does_not_grant_owner_gui_input_authority() {
    let (_fixture, handle, _receiver, _fence, mut tui, mut upstream) =
        setup("hello-gui", LeaseOwner::Gui);
    handle.update_binding(LeaseOwner::Gui, 8, "thread-1", 1);
    handle.hello(9);
    assert_eq!(handle.lease_snapshot_for_test(), (LeaseOwner::Gui, 8, "thread-1".into(), 1));
    send(&mut tui, turn_start("gui-turn", "thread-1", "owner is gui"));
    let reply = read(&mut tui).expect("GUI owner is read-only");
    assert_eq!(reply["error"]["code"], -32000);
    assert_eq!(reply["error"]["message"], "lease_held");
    assert!(read(&mut upstream).is_none(), "GUI-owned peer must not write");
    assert_eq!(handle.lease_snapshot_for_test(), (LeaseOwner::Gui, 8, "thread-1".into(), 1));
    handle.close();
}

#[test]
fn permission_generation_change_rejects_answer_without_wire() {
    let (_fixture, handle, receiver, _fence, mut tui, mut upstream) = setup("permission-stale", LeaseOwner::Terminal);
    handle.set_lease(LeaseOwner::Gui, 8);
    upstream.send(Message::Text(json!({
        "id": 31,
        "method": "item/commandExecution/requestApproval",
        "params": {"threadId": "thread-1", "turnId": "turn-1", "itemId": "item-31", "kind": "command", "availableDecisions": ["accept", "decline"]}
    }).to_string().into())).unwrap();
    let request = wait_event(&receiver, |event| matches!(event, BridgeEvent::ServerRequest { .. }), Duration::from_secs(3));
    let BridgeEvent::ServerRequest { request_key, .. } = request else { unreachable!() };
    assert!(read(&mut tui).is_none(), "gui-owned request is not shown in TUI");
    handle.set_lease(LeaseOwner::Gui, 9);
    assert!(!handle.permission_result(&request_key, json!({"decision": "accept"})));
    let resolved = wait_event(&receiver, |event| matches!(event, BridgeEvent::ServerRequestResolved { .. }), Duration::from_secs(2));
    let BridgeEvent::ServerRequestResolved { result, .. } = resolved else { unreachable!() };
    assert_eq!(result["status"], "stale_rejected");
    let _ = upstream
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(250)));
    assert!(read(&mut upstream).is_none(), "stale permission must not reach app-server");
    handle.close();
}

fn stale_thread_start_case(tag: &str, handback: bool) {
    let (_fixture, handle, receiver, _fence, mut tui, mut upstream) = setup(tag, LeaseOwner::Terminal);
    send(&mut tui, thread_request("s1", "thread/start", "thread-b"));
    assert_eq!(read(&mut upstream).expect("thread/start")["method"], "thread/start");
    if handback {
        handle.set_lease(LeaseOwner::Gui, 8);
    } else {
        handle.set_thread("thread-c", 2);
    }
    upstream.send(Message::Text(json!({
        "method": "thread/started",
        "params": {"thread": {"id": "thread-b"}}
    }).to_string().into())).unwrap();
    let notification = read(&mut tui).expect("thread/started forwarded to TUI");
    assert_eq!(notification["method"], "thread/started");
    assert_no_thread_changed(&receiver, Duration::from_millis(200));
    let expected = if handback { "thread-1" } else { "thread-c" };
    assert_eq!(handle.current_thread(), expected);

    send(&mut upstream, json!({"id": "s1", "result": {"thread": {"id": "thread-b"}}}));
    let reply = read(&mut tui).expect("delayed thread ACK forwarded to TUI");
    assert_eq!(reply["id"], "s1");
    assert_no_thread_changed(&receiver, Duration::from_millis(200));
    assert_eq!(handle.current_thread(), expected);
    handle.close();
}

#[test]
fn delayed_thread_start_ack_and_notification_do_not_replace_current() {
    stale_thread_start_case("stale-start-handback", true);
    stale_thread_start_case("stale-start-rebind", false);
}

#[test]
fn valid_thread_start_notification_and_ack_still_rebind() {
    let (_fixture, handle, receiver, _fence, mut tui, mut upstream) = setup("valid-start", LeaseOwner::Terminal);
    send(&mut tui, thread_request("s1", "thread/start", "thread-b"));
    let request = read(&mut upstream).expect("thread/start");
    assert_eq!(request["method"], "thread/start");
    upstream.send(Message::Text(json!({
        "method": "thread/started",
        "params": {"thread": {"id": "thread-b"}}
    }).to_string().into())).unwrap();
    let _ = read(&mut tui).expect("thread/started forwarded");
    assert_no_thread_changed(&receiver, Duration::from_millis(150));
    assert_eq!(handle.current_thread(), "thread-1");
    send(&mut upstream, json!({"id": "s1", "result": {"thread": {"id": "thread-b"}}}));
    let changed = wait_event(&receiver, |event| matches!(event, BridgeEvent::ThreadChanged { .. }), Duration::from_secs(2));
    let BridgeEvent::ThreadChanged { previous_thread_id, thread_id, .. } = changed else { unreachable!() };
    assert_eq!(previous_thread_id, "thread-1");
    assert_eq!(thread_id, "thread-b");
    assert_eq!(handle.current_thread(), "thread-b");
    let _ = read(&mut tui).expect("thread ACK forwarded");
    assert_no_thread_changed(&receiver, Duration::from_millis(150));

    send(&mut tui, thread_request("s2", "thread/start", "thread-d"));
    assert_eq!(read(&mut upstream).expect("second thread/start")["id"], "s2");
    send(&mut upstream, json!({"id": "s2", "result": {"thread": {"id": "thread-d"}}}));
    let changed = wait_event(&receiver, |event| matches!(event, BridgeEvent::ThreadChanged { .. }), Duration::from_secs(2));
    let BridgeEvent::ThreadChanged { previous_thread_id, thread_id, .. } = changed else { unreachable!() };
    assert_eq!(previous_thread_id, "thread-b");
    assert_eq!(thread_id, "thread-d");
    assert_eq!(handle.current_thread(), "thread-d");
    let _ = read(&mut tui).expect("second ACK forwarded");
    handle.close();
}

#[test]
fn unrelated_thread_started_does_not_steal_pending_start_authority() {
    let (_fixture, handle, receiver, _fence, mut tui, mut upstream) = setup("unrelated-notify", LeaseOwner::Terminal);
    send(&mut tui, thread_request("s1", "thread/start", "thread-b"));
    assert_eq!(read(&mut upstream).expect("thread/start")["method"], "thread/start");

    upstream.send(Message::Text(json!({
        "method": "thread/started",
        "params": {"thread": {"id": "thread-z"}}
    }).to_string().into())).unwrap();
    let _ = read(&mut tui).expect("unrelated notification forwarded as history");
    assert_no_thread_changed(&receiver, Duration::from_millis(200));
    assert_eq!(handle.current_thread(), "thread-1", "unrelated Z must not steal pending S");

    send(&mut upstream, json!({"id": "s1", "result": {"thread": {"id": "thread-b"}}}));
    let changed = wait_event(&receiver, |event| matches!(event, BridgeEvent::ThreadChanged { .. }), Duration::from_secs(2));
    let BridgeEvent::ThreadChanged { previous_thread_id, thread_id, .. } = changed else { unreachable!() };
    assert_eq!(previous_thread_id, "thread-1");
    assert_eq!(thread_id, "thread-b");
    assert_eq!(handle.current_thread(), "thread-b");
    let _ = read(&mut tui).expect("exact ACK forwarded");
    assert_no_thread_changed(&receiver, Duration::from_millis(150));

    // A late Z notification after the exact ACK is history only and cannot
    // roll the final binding back.
    upstream.send(Message::Text(json!({
        "method": "thread/started",
        "params": {"thread": {"id": "thread-z"}}
    }).to_string().into())).unwrap();
    let _ = read(&mut tui).expect("late notification forwarded");
    assert_no_thread_changed(&receiver, Duration::from_millis(150));
    assert_eq!(handle.current_thread(), "thread-b");
    handle.close();
}

fn resume_authorizer(allow: bool) -> ResumeAuthorizer {
    Arc::new(move |current: &str, target: &str| {
        allow && current == "thread-1" && target == "thread-b"
    })
}

#[test]
fn authorized_resume_a_to_b_reaches_native_and_rebinds_on_ack() {
    let (_fixture, handle, receiver, _fence, mut tui, mut upstream) =
        setup_with_authorizer("resume-ok", LeaseOwner::Terminal, Some(resume_authorizer(true)));
    send(&mut tui, thread_request("s1", "thread/resume", "thread-b"));
    let request = read(&mut upstream).expect("authorized resume reaches app-server");
    assert_eq!(request["method"], "thread/resume");
    assert_eq!(request["params"]["threadId"], "thread-b");
    send(&mut upstream, json!({"id": "s1", "result": {"thread": {"id": "thread-b"}}}));
    let changed = wait_event(&receiver, |event| matches!(event, BridgeEvent::ThreadChanged { .. }), Duration::from_secs(2));
    let BridgeEvent::ThreadChanged { previous_thread_id, thread_id, .. } = changed else { unreachable!() };
    assert_eq!(previous_thread_id, "thread-1");
    assert_eq!(thread_id, "thread-b");
    assert_eq!(handle.current_thread(), "thread-b");
    assert_eq!(read(&mut tui).expect("resume ACK")["result"]["thread"]["id"], "thread-b");

    send(&mut tui, turn_start("r1", "thread-b", "after resume"));
    let admit = wait_event(&receiver, |event| matches!(event, BridgeEvent::Admit { .. }), Duration::from_secs(2));
    let BridgeEvent::Admit { request_key, .. } = admit else { unreachable!() };
    assert!(handle.admit_result(request_key, AdmitDecision::Reject { code: -32000, message: "test".into() }));
    let _ = read(&mut tui).expect("rejected turn reply");
    handle.close();
}

#[test]
fn authorized_resume_still_requires_terminal_owner_and_authorizes_target() {
    let (_fixture, handle, receiver, _fence, mut tui, mut upstream) =
        setup_with_authorizer("resume-gate", LeaseOwner::Gui, Some(resume_authorizer(true)));
    send(&mut tui, thread_request("s1", "thread/resume", "thread-b"));
    let denied = read(&mut tui).expect("resume under gui lease rejected");
    assert_eq!(denied["error"]["message"], "lease_held");
    wait_event(&receiver, |event| matches!(event, BridgeEvent::Unwritten { .. }), Duration::from_secs(2));
    let _ = upstream
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(250)));
    assert!(read(&mut upstream).is_none());
    handle.close();

    let (_fixture, handle, receiver, _fence, mut tui, mut upstream) =
        setup_with_authorizer("resume-target", LeaseOwner::Terminal, Some(resume_authorizer(false)));
    send(&mut tui, thread_request("s1", "thread/resume", "thread-b"));
    let denied = read(&mut tui).expect("disallowed resume target rejected");
    assert_eq!(denied["error"]["message"], "resume_unauthorized");
    wait_event(&receiver, |event| matches!(event, BridgeEvent::Unwritten { .. }), Duration::from_secs(2));
    let _ = upstream
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(250)));
    assert!(read(&mut upstream).is_none());
    handle.close();
}

#[test]
fn delayed_resume_ack_after_handback_or_rebind_does_not_replace_current() {
    for (tag, handback) in [("stale-resume-handback", true), ("stale-resume-rebind", false)] {
        let (_fixture, handle, receiver, _fence, mut tui, mut upstream) =
            setup_with_authorizer(tag, LeaseOwner::Terminal, Some(resume_authorizer(true)));
        send(&mut tui, thread_request("s1", "thread/resume", "thread-b"));
        assert_eq!(read(&mut upstream).expect("resume reaches app-server")["id"], "s1");
        if handback {
            handle.set_lease(LeaseOwner::Gui, 8);
        } else {
            handle.set_thread("thread-c", 2);
        }
        upstream.send(Message::Text(json!({
            "method": "thread/started",
            "params": {"thread": {"id": "thread-b"}}
        }).to_string().into())).unwrap();
        let _ = read(&mut tui).expect("delayed resume notification forwarded");
        assert_no_thread_changed(&receiver, Duration::from_millis(150));
        send(&mut upstream, json!({"id": "s1", "result": {"thread": {"id": "thread-b"}}}));
        let _ = read(&mut tui).expect("delayed resume ACK forwarded");
        assert_no_thread_changed(&receiver, Duration::from_millis(200));
        assert_eq!(handle.current_thread(), if handback { "thread-1" } else { "thread-c" });
        handle.close();
    }
}

#[test]
fn close_during_pending_to_accepted_settlement_emits_exact_unknown_once() {
    let (_fixture, handle, receiver, _fence, mut tui, mut upstream) = setup("settlement", LeaseOwner::Terminal);
    send(&mut tui, turn_start("r1", "thread-1", "settle"));
    let BridgeEvent::Admit { request_key, .. } = wait_event(&receiver, |event| matches!(event, BridgeEvent::Admit { .. }), Duration::from_secs(2)) else { unreachable!() };
    assert!(handle.admit_result(request_key, AdmitDecision::Write {
        attempt_id: "attempt-settlement".into(),
        origin_id: "origin-settlement".into(),
        context_generation: 1,
        components: empty_components("thread-1"),
    }));
    wait_event(&receiver, |event| matches!(event, BridgeEvent::Written { .. }), Duration::from_secs(2));
    let _ = read(&mut upstream).expect("turn/start");

    let (reached_tx, reached_rx) = mpsc::sync_channel(1);
    let (release_tx, release_rx) = mpsc::channel();
    bridge_impl::test_hooks::install(reached_tx, release_rx);
    send(&mut upstream, json!({"id": "r1", "result": {"turn": {"id": "turn-settlement"}}}));
    reached_rx.recv_timeout(Duration::from_secs(2)).expect("settlement pause reached");

    let (close_tx, close_rx) = mpsc::channel();
    std::thread::scope(|scope| {
        let handle = &handle;
        let closer = scope.spawn(move || {
            handle.close();
            let _ = close_tx.send(());
        });
        std::thread::sleep(Duration::from_millis(100));
        release_tx.send(()).unwrap();
        closer.join().unwrap();
    });
    close_rx.recv_timeout(Duration::from_secs(2)).expect("close completed");

    let mut order = Vec::new();
    loop {
        match receiver.recv_timeout(Duration::from_secs(2)) {
            Ok(event) => {
                match &event {
                    BridgeEvent::ExactAccepted { attempt_id, .. } => order.push(format!("accepted:{attempt_id}")),
                    BridgeEvent::Unknown { attempt_id, detail, .. } => order.push(format!("unknown:{attempt_id}:{detail}")),
                    BridgeEvent::Closed { .. } => {
                        order.push("closed".into());
                        break;
                    }
                    _ => {}
                }
            }
            Err(error) => panic!("event wait failed: {error:?}"),
        }
    }
    let accepted = order.iter().position(|item| item.starts_with("accepted:attempt-settlement"));
    let unknown: Vec<_> = order.iter().filter(|item| item.starts_with("unknown:attempt-settlement")).collect();
    let closed = order.iter().position(|item| item == "closed");
    assert_eq!(unknown.len(), 1, "exactly one Unknown for the settled attempt: {order:?}");
    assert!(unknown[0].contains("no native terminal"), "{unknown:?}");
    assert!(accepted.is_some(), "accepted must be observed before close: {order:?}");
    assert!(closed.is_some(), "Closed must be observed: {order:?}");
    assert!(accepted.unwrap() < closed.unwrap(), "ExactAccepted must precede Closed: {order:?}");
    assert!(unknown.len() == 1 && order.iter().filter(|item| item.starts_with("accepted:")).count() == 1);
    bridge_impl::test_hooks::clear();
    let _ = read(&mut tui);
}

#[test]
fn canonical_context_compaction_emits_exact_observation() {
    let (_fixture, handle, receiver, _fence, mut tui, mut upstream) = setup("context-compaction", LeaseOwner::Terminal);
    let notification = json!({
        "method": "item/completed",
        "params": {
            "threadId": "thread-1",
            "turnId": "turn-1",
            "item": {
                "id": "item-ctx-1",
                "type": "contextCompaction",
                "marker": "synthetic"
            }
        }
    });
    upstream.send(Message::Text(notification.to_string().into())).unwrap();
    let raw = read(&mut tui).expect("raw context item forwarded to TUI");
    assert_eq!(raw, notification, "raw native notification must stay unchanged");
    let event = wait_event(&receiver, |event| matches!(event, BridgeEvent::ContextCompacted { .. }), Duration::from_secs(2));
    let BridgeEvent::ContextCompacted { thread_id, item_id, source } = event else { unreachable!() };
    assert_eq!(thread_id, "thread-1");
    assert_eq!(item_id, "item-ctx-1");
    assert_eq!(source, "item/completed");
    assert_no_thread_changed(&receiver, Duration::from_millis(150));
    assert_eq!(handle.current_thread(), "thread-1");
    handle.close();
}

#[test]
fn unrelated_or_legacy_compaction_does_not_emit_current_context() {
    let (_fixture, handle, receiver, _fence, mut tui, mut upstream) = setup("context-unrelated", LeaseOwner::Terminal);
    let unrelated = json!({
        "method": "item/completed",
        "params": {
            "threadId": "thread-other",
            "turnId": "turn-other",
            "item": {"id": "item-ctx-other", "type": "contextCompaction"}
        }
    });
    upstream.send(Message::Text(unrelated.to_string().into())).unwrap();
    let raw = read(&mut tui).expect("unrelated raw item forwarded");
    assert_eq!(raw, unrelated);
    assert_no_context_compacted(&receiver, Duration::from_millis(200));
    assert_no_thread_changed(&receiver, Duration::from_millis(100));

    let legacy = json!({
        "method": "thread/compacted",
        "params": {"threadId": "thread-1", "turnId": "turn-1"}
    });
    upstream.send(Message::Text(legacy.to_string().into())).unwrap();
    let raw = read(&mut tui).expect("legacy raw notification forwarded");
    assert_eq!(raw, legacy);
    assert_no_context_compacted(&receiver, Duration::from_millis(200));
    assert_no_thread_changed(&receiver, Duration::from_millis(100));
    assert_eq!(handle.current_thread(), "thread-1");
    handle.close();
}

#[test]
fn update_binding_is_atomic_without_outer_gate_deadlock() {
    let fixture = Fixture::new("update-binding");
    let (handle, _receiver, fence) = start_bridge(&fixture, LeaseOwner::Terminal, "update-binding");
    handle.update_binding(LeaseOwner::Terminal, 7, "thread-new", 3);
    let (owner, generation, thread, context) = handle.lease_snapshot_for_test();
    assert_eq!(owner, LeaseOwner::Terminal);
    assert_eq!(generation, 7);
    assert_eq!(thread, "thread-new");
    assert_eq!(context, 3);
    assert_eq!(fence.client_generation(), 7);
    assert_eq!(fence.context_generation(), 3);
    handle.close();
}

#[test]
fn compression_header_is_not_echoed() {
    let fixture = Fixture::new("compression");
    let upstream_rx = spawn_upstream(&fixture.upstream);
    let (handle, _receiver, _fence) = start_bridge(&fixture, LeaseOwner::Terminal, "compression");
    let stream = UnixStream::connect(&fixture.bridge).unwrap();
    let mut request = native_socket::HANDSHAKE_URL.into_client_request().unwrap();
    request.headers_mut().insert(
        "x-codex-app-server-compression",
        "zstd-stream-v1".parse().unwrap(),
    );
    let (mut socket, response) = tungstenite::client(request, stream).unwrap();
    assert!(response
        .headers()
        .get("x-codex-app-server-compression")
        .is_none());
    let _upstream = upstream_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    let _ = socket.close(None);
    handle.close();
}
