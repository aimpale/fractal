//! Managed native-TUI ingress for Codex app-server.
//!
//! The bridge terminates the TUI's WebSocket/JSON-RPC connection on a second
//! private AF_UNIX endpoint and re-originates it upstream to the host-owned
//! app-server. It is not a new service process.
//!
//! The module deliberately defines its own [`BridgeEvent`] lane. The host polls
//! a `queue::Receiver<BridgeEvent>` and maps the events onto existing
//! `backend::Event` / host state. No new `backend::Event` variants are needed.
//!
//! Ownership rules:
//! * the host issues the peer generation (`hello`); it identifies the
//!   connection only and never grants input authority;
//! * the host owns lease/closing/thread shared state; the confirmed input
//!   generation is published by `set_lease`/`update_binding`;
//! * `StartArgs.fence` is the same `E1Fence` the GUI actor uses, so the final
//!   write races against rule commits on one gate;
//! * the bridge never invents a turn id, a rule receipt or an approval result.

use crate::backend::{E1Fence, PermissionOption, TurnComponents};
use crate::queue;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tungstenite::{Message, WebSocket};
use uds_windows::{UnixListener, UnixStream};

pub const BRIDGE_SCHEMA: &str = "fractal.e1.native_bridge.v1";

/// The installed remote client caps a frame at 16 MiB and a message at 128 MiB;
/// app-server caps a decompressed message at 64 MiB. Keep the existing 64 MiB
/// ceiling instead of introducing a narrower arbitrary limit.
pub const DEFAULT_MAX_MESSAGE_BYTES: usize = 64 * 1024 * 1024;

const READ_SLICE: Duration = Duration::from_millis(60);
const ACCEPT_POLL: Duration = Duration::from_millis(10);
const SECOND_CONNECTION_GRACE: Duration = Duration::from_secs(2);
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_ADMISSION_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_CLOSING_GRACE: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeaseOwner {
    Gui,
    Terminal,
}

impl LeaseOwner {
    fn as_u8(self) -> u8 {
        match self {
            Self::Gui => 0,
            Self::Terminal => 1,
        }
    }

    fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Terminal,
            _ => Self::Gui,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionOwner {
    Gui,
    Terminal,
}

/// Host-owned authorization for resuming a thread other than the currently
/// bound one. Arguments are `(current_thread, requested_thread)`. The bridge
/// cannot know host owner/scope/native permissions, so a host that allows such
/// a resume supplies this callback; without it a different target is rejected.
pub type ResumeAuthorizer = Arc<dyn Fn(&str, &str) -> bool + Send + Sync>;

/// Shared host/bridge lease view. Only lease/closing/thread state lives here.
/// Memory and owner-epoch authority stay in `E1Fence`.
#[derive(Clone, Debug, Default)]
pub struct BridgeLease {
    owner: Arc<AtomicU8>,
    generation: Arc<AtomicU64>,
    context_generation: Arc<AtomicU64>,
    thread_id: Arc<RwLock<String>>,
    closing: Arc<AtomicBool>,
}

impl BridgeLease {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn owner(&self) -> LeaseOwner {
        LeaseOwner::from_u8(self.owner.load(Ordering::SeqCst))
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    pub fn context_generation(&self) -> u64 {
        self.context_generation.load(Ordering::SeqCst)
    }

    pub fn thread_id(&self) -> String {
        self.thread_id
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    pub fn is_closing(&self) -> bool {
        self.closing.load(Ordering::SeqCst)
    }
}

pub struct StartArgs {
    pub home: PathBuf,
    pub epoch: u64,
    pub session_id: String,
    pub upstream: PathBuf,
    /// Test/reuse hook. Production leaves this `None` and the bridge reserves
    /// its endpoint through the existing `native_socket` path/ACL code.
    pub endpoint: Option<PathBuf>,
    pub events: queue::Sender<BridgeEvent>,
    /// The same fence the host/GUI actor uses. Its gate is the final-write
    /// boundary; this module does not create a second memory/owner authority.
    pub fence: E1Fence,
    pub lease: BridgeLease,
    pub max_message_bytes: usize,
    pub connect_timeout: Duration,
    pub handshake_timeout: Duration,
    pub admission_timeout: Duration,
    pub closing_grace: Duration,
}

impl StartArgs {
    pub fn new(
        home: PathBuf,
        epoch: u64,
        session_id: String,
        upstream: PathBuf,
        events: queue::Sender<BridgeEvent>,
        fence: E1Fence,
        lease: BridgeLease,
    ) -> Self {
        Self {
            home,
            epoch,
            session_id,
            upstream,
            endpoint: None,
            events,
            fence,
            lease,
            max_message_bytes: DEFAULT_MAX_MESSAGE_BYTES,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            handshake_timeout: DEFAULT_HANDSHAKE_TIMEOUT,
            admission_timeout: DEFAULT_ADMISSION_TIMEOUT,
            closing_grace: DEFAULT_CLOSING_GRACE,
        }
    }
}

#[derive(Clone, Debug)]
pub enum AdmitDecision {
    Write {
        attempt_id: String,
        origin_id: String,
        context_generation: u64,
        /// `memo`, `mark` and `thread_id` are authoritative from the host. The
        /// bridge overwrites `input_sha256`/`input_bytes` with the text it
        /// actually writes.
        components: TurnComponents,
    },
    Reject {
        code: i64,
        message: String,
    },
}

#[derive(Clone, Debug, Serialize)]
pub enum BridgeEvent {
    Attached {
        connection_seq: u64,
        session_id: String,
    },
    Admit {
        request_key: u64,
        method: String,
        native_request_id: Value,
        params: Value,
    },
    Written {
        request_key: u64,
        method: String,
        attempt_id: String,
        origin_id: String,
        native_request_id: Value,
        thread_id: String,
        input_sha256: String,
        input_bytes: u64,
        frame_sha256: String,
        frame_bytes: u64,
        components: TurnComponents,
        memo_omitted: Option<String>,
    },
    Unwritten {
        request_key: Option<u64>,
        method: String,
        attempt_id: Option<String>,
        origin_id: Option<String>,
        native_request_id: Option<Value>,
        reason: String,
    },
    Unknown {
        request_key: u64,
        method: String,
        attempt_id: String,
        origin_id: String,
        native_request_id: Value,
        detail: String,
    },
    ExactAccepted {
        request_key: u64,
        method: String,
        attempt_id: String,
        origin_id: String,
        native_request_id: Value,
        thread_id: String,
        turn_id: String,
        components: TurnComponents,
        input_sha256: String,
        input_bytes: u64,
        frame_sha256: String,
        frame_bytes: u64,
    },
    SteerAccepted {
        request_key: u64,
        attempt_id: String,
        origin_id: String,
        native_request_id: Value,
        thread_id: String,
        turn_id: String,
        input_sha256: String,
        input_bytes: u64,
        frame_sha256: String,
        frame_bytes: u64,
    },
    NativeTerminal {
        attempt_id: Option<String>,
        thread_id: String,
        turn_id: String,
        status: String,
        detail: String,
    },
    ServerRequest {
        request_key: String,
        native_request_id: Value,
        method: String,
        params: Value,
        thread_id: Option<String>,
        turn_id: Option<String>,
        owner: PermissionOwner,
        options: Vec<PermissionOption>,
    },
    ServerRequestResolved {
        request_key: String,
        native_request_id: Value,
        owner: PermissionOwner,
        result: Value,
    },
    ThreadChanged {
        previous_thread_id: String,
        thread_id: String,
        source: String,
    },
    /// Observed canonical Codex 0.170 context compaction item. This is a
    /// read-only observation for the host's context authority; the bridge does
    /// not change owner, binding or generation and does not cache/dedupe it.
    ContextCompacted {
        thread_id: String,
        item_id: String,
        source: String,
    },
    Closed {
        connection_seq: u64,
        session_id: String,
        reason: String,
    },
}

pub struct BridgeHandle {
    shared: Arc<Shared>,
    endpoint: PathBuf,
    endpoint_url: String,
    listener: Mutex<Option<JoinHandle<()>>>,
}

impl BridgeHandle {
    pub fn endpoint(&self) -> &Path {
        &self.endpoint
    }

    pub fn endpoint_url(&self) -> &str {
        &self.endpoint_url
    }

    #[cfg(test)]
    pub fn current_thread(&self) -> String {
        self.shared.lease.thread_id()
    }

    #[cfg(test)]
    pub fn current_context_generation(&self) -> u64 {
        self.shared.lease.context_generation()
    }

    #[cfg(test)]
    pub fn lease_snapshot_for_test(&self) -> (LeaseOwner, u64, String, u64) {
        (
            self.shared.lease.owner(),
            self.shared.lease.generation(),
            self.shared.lease.thread_id(),
            self.shared.lease.context_generation(),
        )
    }

    pub fn hello(&self, client_generation: u64) {
        // Handshake generation is not input ownership. update_binding publishes
        // the lease/fence generation separately under the shared gate.
        if let Some(connection) = self.current() {
            connection.hello(client_generation);
        } else {
            *self
                .shared
                .pending_hello
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = Some(client_generation);
        }
    }

    pub fn admit_result(&self, request_key: u64, decision: AdmitDecision) -> bool {
        let waiter = self
            .current()
            .and_then(|connection| {
                connection
                    .pending_admits
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .remove(&request_key)
            });
        match waiter {
            Some(sender) => sender.send(decision).is_ok(),
            None => false,
        }
    }

    pub fn permission_result(&self, key: &str, result: Value) -> bool {
        self.current()
            .is_some_and(|connection| connection.resolve_permission(key, result))
    }

    pub fn set_lease(&self, owner: LeaseOwner, generation: u64) {
        let gate = self.shared.fence.gate();
        let _gate = gate.lock().unwrap_or_else(|error| error.into_inner());
        self.shared.lease.owner.store(owner.as_u8(), Ordering::SeqCst);
        self.shared.lease.generation.store(generation, Ordering::SeqCst);
    }

    /// API3: publish owner/generation/thread/context atomically under the one
    /// E1Fence gate. Host callers must not hold that gate themselves.
    pub fn update_binding(
        &self,
        owner: LeaseOwner,
        generation: u64,
        thread_id: &str,
        context_generation: u64,
    ) {
        let gate = self.shared.fence.gate();
        let _gate = gate.lock().unwrap_or_else(|error| error.into_inner());
        self.shared.lease.owner.store(owner.as_u8(), Ordering::SeqCst);
        self.shared.lease.generation.store(generation, Ordering::SeqCst);
        *self
            .shared
            .lease
            .thread_id
            .write()
            .unwrap_or_else(|error| error.into_inner()) = thread_id.to_string();
        self.shared
            .lease
            .context_generation
            .store(context_generation, Ordering::SeqCst);
        self.shared.fence.set_identity(self.shared.epoch, generation, context_generation);
    }

    pub fn set_thread(&self, thread_id: &str, context_generation: u64) {
        let gate = self.shared.fence.gate();
        let _gate = gate.lock().unwrap_or_else(|error| error.into_inner());
        *self
            .shared
            .lease
            .thread_id
            .write()
            .unwrap_or_else(|error| error.into_inner()) = thread_id.to_string();
        self.shared
            .lease
            .context_generation
            .store(context_generation, Ordering::SeqCst);
    }

    pub fn set_closing(&self, reason: &str) {
        self.shared.lease.closing.store(true, Ordering::SeqCst);
        if let Some(connection) = self.current() {
            connection.begin_closing(reason);
        }
    }

    pub fn close(&self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        let current = self
            .shared
            .current
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        if let Some(connection) = current {
            connection.close("host closed the bridge");
        }
        if let Some(listener) = self
            .listener
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
        {
            let _ = listener.join();
        }
    }

    fn current(&self) -> Option<Arc<Connection>> {
        self.shared
            .current
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }
}

impl Drop for BridgeHandle {
    fn drop(&mut self) {
        self.close();
    }
}

pub fn start(args: StartArgs) -> Result<BridgeHandle, String> {
    start_with_resume_authorizer(args, None)
}

/// Same public `StartArgs` and `BridgeHandle` as [`start`], plus the host
/// authorizer required to resume a different authorized thread. This is an
/// additive entry point; existing `start` callers keep compiling.
pub fn start_with_resume_authorizer(
    args: StartArgs,
    resume_authorizer: Option<ResumeAuthorizer>,
) -> Result<BridgeHandle, String> {
    let endpoint = match args.endpoint.clone() {
        Some(path) => path,
        None => crate::native_socket::prepare_socket_for(&args.home, args.epoch)?,
    };
    let listener = match UnixListener::bind(&endpoint) {
        Ok(listener) => listener,
        Err(error) => {
            if args.endpoint.is_none() {
                crate::native_socket::release_socket(&endpoint);
            }
            return Err(format!("native bridge bind {}: {error}", endpoint.display()));
        }
    };
    if let Err(error) = listener.set_nonblocking(true) {
        if args.endpoint.is_none() {
            crate::native_socket::release_socket(&endpoint);
        }
        return Err(format!("native bridge nonblocking listener: {error}"));
    }
    let endpoint_url = crate::native_socket::socket_url(&endpoint);
    let shared = Arc::new(Shared {
        epoch: args.epoch,
        events: args.events,
        fence: args.fence,
        lease: args.lease,
        upstream: args.upstream,
        endpoint: endpoint.clone(),
        stop: AtomicBool::new(false),
        active: AtomicBool::new(false),
        current: Mutex::new(None),
        pending_hello: Mutex::new(None),
        next_connection_seq: AtomicU64::new(0),
        closing_timer_started: AtomicBool::new(false),
        max_message_bytes: args.max_message_bytes.max(1024),
        connect_timeout: args.connect_timeout,
        handshake_timeout: args.handshake_timeout,
        admission_timeout: args.admission_timeout,
        closing_grace: args.closing_grace,
        session_id: args.session_id,
        home: args.home,
        next_request_key: AtomicU64::new(0),
        resume_authorizer,
    });
    let loop_shared = shared.clone();
    let join = thread::Builder::new()
        .name("native-bridge-accept".into())
        .spawn(move || accept_loop(listener, loop_shared))
        .map_err(|error| format!("native bridge listener thread: {error}"))?;
    Ok(BridgeHandle {
        shared,
        endpoint,
        endpoint_url,
        listener: Mutex::new(Some(join)),
    })
}

struct Shared {
    epoch: u64,
    events: queue::Sender<BridgeEvent>,
    fence: E1Fence,
    lease: BridgeLease,
    upstream: PathBuf,
    endpoint: PathBuf,
    stop: AtomicBool,
    active: AtomicBool,
    current: Mutex<Option<Arc<Connection>>>,
    pending_hello: Mutex<Option<u64>>,
    next_connection_seq: AtomicU64,
    closing_timer_started: AtomicBool,
    max_message_bytes: usize,
    connect_timeout: Duration,
    handshake_timeout: Duration,
    admission_timeout: Duration,
    closing_grace: Duration,
    session_id: String,
    home: PathBuf,
    /// One monotonic key space for every connection. A reconnect never reuses
    /// a request key, so an old `admit_result` cannot match a new peer.
    next_request_key: AtomicU64,
    resume_authorizer: Option<ResumeAuthorizer>,
}

impl Shared {
    fn emit(&self, event: BridgeEvent) -> bool {
        self.events.send(event).is_ok()
    }

    fn terminal_allowed(&self) -> bool {
        !self.lease.is_closing() && self.lease.owner() == LeaseOwner::Terminal
    }
}

enum PendingClient {
    Start {
        request_key: u64,
        method: String,
        attempt_id: String,
        origin_id: String,
        native_request_id: Value,
        thread_id: String,
        components: TurnComponents,
        input_sha256: String,
        input_bytes: u64,
        frame_sha256: String,
        frame_bytes: u64,
    },
    Steer {
        request_key: u64,
        attempt_id: String,
        origin_id: String,
        native_request_id: Value,
        thread_id: String,
        input_sha256: String,
        input_bytes: u64,
        frame_sha256: String,
        frame_bytes: u64,
    },
    Thread {
        native_request_id: Value,
        method: String,
        authority: ThreadAuthority,
    },
}

#[derive(Clone)]
struct ThreadAuthority {
    connection_seq: u64,
    generation: u64,
    context_generation: u64,
    previous_thread_id: String,
    method: String,
}

#[derive(Clone)]
struct PendingPermission {
    request_key: String,
    native_request_id: Value,
    owner: PermissionOwner,
    connection_seq: u64,
    generation: u64,
}

#[derive(Clone)]
struct ActiveTurn {
    request_key: u64,
    method: String,
    attempt_id: String,
    origin_id: String,
    native_request_id: Value,
    thread_id: String,
    turn_id: String,
}

struct Connection {
    seq: u64,
    shared: Arc<Shared>,
    tui: TuiWs,
    upstream: crate::native_socket::SharedWs,
    hello_lock: Mutex<bool>,
    hello_cv: Condvar,
    pending_admits: Mutex<HashMap<u64, SyncSender<AdmitDecision>>>,
    pending_client: Mutex<HashMap<String, PendingClient>>,
    pending_permissions: Mutex<HashMap<String, PendingPermission>>,
    turn_attempts: Mutex<HashMap<String, String>>,
    active_turns: Mutex<Vec<ActiveTurn>>,
    /// Peer handshake sequence from `hello`. It is connection metadata only;
    /// confirmed input authority lives in `shared.lease.generation`.
    peer_generation: AtomicU64,
    closed: AtomicBool,
    closing_interrupted: AtomicBool,
    bridge_request_ids: Mutex<HashSet<String>>,
    /// Serializes close/drain with pending → accepted bookkeeping. No I/O is
    /// performed while holding it except short non-blocking event sends.
    settlement: Mutex<()>,
}

fn accept_loop(listener: UnixListener, shared: Arc<Shared>) {
    while !shared.stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _address)) => {
                if shared.active.swap(true, Ordering::SeqCst) {
                    reject_second(stream);
                    continue;
                }
                let connection_shared = shared.clone();
                let seq = connection_shared.next_connection_seq.fetch_add(1, Ordering::SeqCst) + 1;
                let _ = thread::Builder::new()
                    .name(format!("native-bridge-{seq}"))
                    .spawn(move || run_connection(stream, seq, connection_shared));
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(ACCEPT_POLL);
            }
            Err(_) => break,
        }
    }
    let current = shared
        .current
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .take();
    if let Some(connection) = current {
        connection.close("bridge listener stopped");
    }
    crate::native_socket::release_socket(&shared.endpoint);
}

fn reject_second(stream: UnixStream) {
    let _ = stream.set_read_timeout(Some(SECOND_CONNECTION_GRACE));
    let _ = stream.set_write_timeout(Some(SECOND_CONNECTION_GRACE));
    if let Ok(mut socket) = tungstenite::accept(stream) {
        let _ = socket.send(Message::Close(Some(tungstenite::protocol::CloseFrame {
            code: tungstenite::protocol::frame::coding::CloseCode::Again,
            reason: "native terminal already attached".into(),
        })));
    }
}

fn run_connection(stream: UnixStream, seq: u64, shared: Arc<Shared>) {
    let tui = match TuiWs::accept(stream, shared.handshake_timeout) {
        Ok(tui) => tui,
        Err(reason) => {
            let _ = shared.emit(BridgeEvent::Closed {
                connection_seq: seq,
                session_id: shared.session_id.clone(),
                reason,
            });
            shared.active.store(false, Ordering::SeqCst);
            return;
        }
    };
    let upstream = match crate::native_socket::SharedWs::connect(&shared.upstream, shared.connect_timeout) {
        Ok(upstream) => upstream,
        Err(reason) => {
            tui.close();
            let _ = shared.emit(BridgeEvent::Closed {
                connection_seq: seq,
                session_id: shared.session_id.clone(),
                reason: format!("upstream attach failed: {reason}"),
            });
            shared.active.store(false, Ordering::SeqCst);
            return;
        }
    };
    let connection = Arc::new(Connection::new(seq, shared.clone(), tui, upstream));
    *shared
        .current
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = Some(connection.clone());
    if let Some(generation) = shared
        .pending_hello
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .take()
    {
        connection.hello(generation);
    }
    if !shared.emit(BridgeEvent::Attached {
        connection_seq: seq,
        session_id: shared.session_id.clone(),
    }) {
        connection.close("event receiver closed");
        shared.active.store(false, Ordering::SeqCst);
        return;
    }
    let reader = connection.clone();
    let writer = connection.clone();
    let reader_thread = thread::Builder::new()
        .name(format!("native-bridge-{seq}-tui"))
        .spawn(move || pump_tui(reader));
    let writer_thread = thread::Builder::new()
        .name(format!("native-bridge-{seq}-upstream"))
        .spawn(move || pump_upstream(writer));
    if let Ok(handle) = reader_thread {
        let _ = handle.join();
    }
    if let Ok(handle) = writer_thread {
        let _ = handle.join();
    }
    connection.close("connection ended");
    shared.active.store(false, Ordering::SeqCst);
}

impl Connection {
    fn new(
        seq: u64,
        shared: Arc<Shared>,
        tui: TuiWs,
        upstream: crate::native_socket::SharedWs,
    ) -> Self {
        Self {
            seq,
            shared,
            tui,
            upstream,
            hello_lock: Mutex::new(false),
            hello_cv: Condvar::new(),
            pending_admits: Mutex::new(HashMap::new()),
            pending_client: Mutex::new(HashMap::new()),
            pending_permissions: Mutex::new(HashMap::new()),
            turn_attempts: Mutex::new(HashMap::new()),
            active_turns: Mutex::new(Vec::new()),
            peer_generation: AtomicU64::new(0),
            closed: AtomicBool::new(false),
            closing_interrupted: AtomicBool::new(false),
            bridge_request_ids: Mutex::new(HashSet::new()),
            settlement: Mutex::new(()),
        }
    }

    fn hello(&self, peer_generation: u64) {
        // A handshake identifies the peer connection, not input authority.
        // Only host `set_lease`/`update_binding` publish the lease generation.
        if self.closed.load(Ordering::SeqCst) {
            return;
        }
        self.peer_generation.store(peer_generation, Ordering::SeqCst);
        *self
            .hello_lock
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = true;
        self.hello_cv.notify_all();
    }

    fn peer_generation(&self) -> u64 {
        self.peer_generation.load(Ordering::SeqCst)
    }

    fn next_request_key(&self) -> u64 {
        self.shared
            .next_request_key
            .fetch_add(1, Ordering::SeqCst)
            .saturating_add(1)
    }

    fn permission_key(&self, id: &Value) -> String {
        format!("{}:{}", self.seq, id_key(id))
    }

    /// Must be called with `shared.fence.gate()` held. The actual write follows
    /// in the same critical section; a lease/generation/address change after
    /// this check therefore cannot overtake the wire write.
    fn effect_check_locked(&self, method: &str, params: &Value) -> Result<(), String> {
        if self.closed.load(Ordering::SeqCst) {
            return Err("connection_closed".into());
        }
        if self.shared.lease.is_closing() {
            return Err("closing".into());
        }
        if self.shared.lease.owner() != LeaseOwner::Terminal {
            return Err("lease_held".into());
        }
        // The connection's peer/hello sequence is not input authority. The
        // host-published lease generation is the confirmed client generation.
        if self.shared.lease.generation() == 0 {
            return Err("stale_generation".into());
        }
        if let Some(thread_id) = params
            .get("threadId")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
        {
            let current = self.shared.lease.thread_id();
            if method == "thread/resume" && thread_id != current {
                // A resume target is not the currently bound address. The host
                // owns owner/scope/native-permission authorization; this
                // callback must approve the exact target. Without it the
                // request stays locally rejected rather than becoming a
                // blanket allow.
                let Some(authorize) = self.shared.resume_authorizer.as_ref() else {
                    return Err("resume_unauthorized".into());
                };
                if !authorize(&current, thread_id) {
                    return Err("resume_unauthorized".into());
                }
            } else if thread_id != current {
                return Err("stale_thread".into());
            }
        }
        Ok(())
    }

    /// Run one effectful wire write under the shared final gate. Rejection is a
    /// local JSON-RPC error plus Unwritten; nothing reaches app-server.
    fn with_effect<T>(
        &self,
        method: &str,
        params: &Value,
        id: Option<&Value>,
        write: impl FnOnce(&Self) -> Result<T, String>,
    ) -> Result<Option<T>, String> {
        let gate = self.shared.fence.gate();
        let guard = gate.lock().unwrap_or_else(|error| error.into_inner());
        if let Err(reason) = self.effect_check_locked(method, params) {
            drop(guard);
            if let Some(id) = id {
                self.reject(id, -32000, &reason);
            }
            self.unwritten(None, method, None, None, id.cloned(), reason);
            return Ok(None);
        }
        write(self).map(Some)
    }

    fn wait_hello(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut ready = self
            .hello_lock
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        while !*ready {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (next, _) = self
                .hello_cv
                .wait_timeout(ready, remaining)
                .unwrap_or_else(|error| error.into_inner());
            ready = next;
        }
        true
    }

    fn emit(&self, event: BridgeEvent) -> bool {
        self.shared.emit(event)
    }

    fn close(&self, reason: &str) {
        let settlement = self
            .settlement
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        self.tui.stop();
        self.upstream.stop();
        let pending: Vec<PendingClient> = {
            let mut map = self
                .pending_client
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            map.drain().map(|(_, value)| value).collect()
        };
        for pending in pending {
            match pending {
                PendingClient::Start {
                    request_key,
                    method,
                    attempt_id,
                    origin_id,
                    native_request_id,
                    ..
                } => {
                    let _ = self.emit(BridgeEvent::Unknown {
                        request_key,
                        method,
                        attempt_id,
                        origin_id,
                        native_request_id,
                        detail: format!("bridge connection closed before native response: {reason}"),
                    });
                }
                PendingClient::Steer {
                    request_key,
                    attempt_id,
                    origin_id,
                    native_request_id,
                    ..
                } => {
                    let _ = self.emit(BridgeEvent::Unknown {
                        request_key,
                        method: "turn/steer".into(),
                        attempt_id,
                        origin_id,
                        native_request_id,
                        detail: format!("bridge connection closed before native response: {reason}"),
                    });
                }
                PendingClient::Thread { native_request_id, method, .. } => {
                    let _ = self.emit(BridgeEvent::Unwritten {
                        request_key: None,
                        method,
                        attempt_id: None,
                        origin_id: None,
                        native_request_id: Some(native_request_id),
                        reason: format!("bridge connection closed before thread response: {reason}"),
                    });
                }
            }
        }
        let active: Vec<ActiveTurn> = self
            .active_turns
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .drain(..)
            .collect();
        for turn in active {
            // An accepted turn that has no exact native terminal at close is
            // not completed. Keep its exact stored address and report Unknown.
            let _ = self.emit(BridgeEvent::Unknown {
                request_key: turn.request_key,
                method: turn.method,
                attempt_id: turn.attempt_id,
                origin_id: turn.origin_id,
                native_request_id: turn.native_request_id,
                detail: format!(
                    "accepted active turn {}/{} has no native terminal at close: {reason}; outcome unknown",
                    turn.thread_id, turn.turn_id
                ),
            });
        }
        self.pending_admits
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
        self.pending_permissions
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
        {
            let mut current = self
                .shared
                .current
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if current
                .as_ref()
                .is_some_and(|connection| std::ptr::eq(Arc::as_ptr(connection), self as *const Connection))
            {
                *current = None;
            }
        }
        let _ = self.emit(BridgeEvent::Closed {
            connection_seq: self.seq,
            session_id: self.shared.session_id.clone(),
            reason: reason.to_string(),
        });
        drop(settlement);
        self.tui.close();
    }

    fn begin_closing(&self, _reason: &str) {
        self.shared.lease.closing.store(true, Ordering::SeqCst);
        self.interrupt_active();
        if self
            .shared
            .closing_timer_started
            .swap(true, Ordering::SeqCst)
        {
            return;
        }
        let shared = self.shared.clone();
        let seq = self.seq;
        let grace = shared.closing_grace;
        let _ = thread::Builder::new()
            .name(format!("native-bridge-{seq}-closing"))
            .spawn(move || {
                thread::sleep(grace);
                let current = shared
                    .current
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .clone();
                if let Some(connection) = current {
                    connection.close("closing deadline reached");
                }
            });
    }

    fn interrupt_active(&self) {
        if self.closing_interrupted.swap(true, Ordering::SeqCst) {
            return;
        }
        let turns = self
            .active_turns
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        for turn in turns {
            let id = format!(
                "bridge-interrupt-{}",
                self.next_request_key()
            );
            self.bridge_request_ids
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .insert(id.clone());
            let message = json!({
                "id": id,
                "method": "turn/interrupt",
                "params": {"threadId": turn.thread_id, "turnId": turn.turn_id},
            });
            let _ = self.upstream.send_text(&message.to_string());
        }
    }

    fn terminal_owner(&self) -> bool {
        self.shared.terminal_allowed()
    }

    fn reject(&self, id: &Value, code: i64, message: &str) {
        let _ = self.tui.send_json(&json!({
            "id": id.clone(),
            "error": {"code": code, "message": message},
        }));
    }

    fn unwritten(
        &self,
        request_key: Option<u64>,
        method: &str,
        attempt_id: Option<String>,
        origin_id: Option<String>,
        native_request_id: Option<Value>,
        reason: impl Into<String>,
    ) {
        let _ = self.emit(BridgeEvent::Unwritten {
            request_key,
            method: method.to_string(),
            attempt_id,
            origin_id,
            native_request_id,
            reason: reason.into(),
        });
    }

    fn handle_client_value(&self, value: Value) -> Result<(), String> {
        let Some(object) = value.as_object() else {
            return Err("invalid JSON-RPC value from TUI".into());
        };
        let method = object
            .get("method")
            .and_then(Value::as_str)
            .map(str::to_string);
        if let Some(method) = method {
            let id = object.get("id").cloned();
            let params = object.get("params").cloned().unwrap_or(Value::Null);
            return self.handle_client_request(id, &method, params, value);
        }
        if object.contains_key("id") && (object.contains_key("result") || object.contains_key("error")) {
            return self.handle_client_response(value);
        }
        Err("invalid JSON-RPC value from TUI".into())
    }

    fn handle_client_request(
        &self,
        id: Option<Value>,
        method: &str,
        params: Value,
        original: Value,
    ) -> Result<(), String> {
        let is_terminal = self.terminal_owner();
        match method {
            "initialize" | "initialized" => self.forward_upstream(&original),
            "turn/start" | "turn/steer" => {
                let Some(id) = id else {
                    return Err(format!("{method} is a request without an id"));
                };
                if !is_terminal {
                    let reason = if self.shared.lease.is_closing() {
                        "closing"
                    } else {
                        "lease_held"
                    };
                    self.reject(&id, -32000, reason);
                    self.unwritten(None, method, None, None, Some(id), reason);
                    return Ok(());
                }
                self.admit_turn(id, method, params, original)
            }
            "thread/start" | "thread/resume" => {
                let Some(id) = id else {
                    return Err(format!("{method} is a request without an id"));
                };
                if !is_terminal {
                    let reason = if self.shared.lease.is_closing() {
                        "closing"
                    } else {
                        "lease_held"
                    };
                    self.reject(&id, -32000, reason);
                    self.unwritten(None, method, None, None, Some(id), reason);
                    return Ok(());
                }
                let key = id_key(&id);
                let native_id = id.clone();
                let method_owned = method.to_string();
                let _ = self.with_effect(method, &params, Some(&id), |this| {
                    let thread_request = PendingClient::Thread {
                        native_request_id: native_id,
                        method: method_owned.clone(),
                        authority: ThreadAuthority {
                            connection_seq: this.seq,
                            generation: this.shared.lease.generation(),
                            context_generation: this.shared.lease.context_generation(),
                            previous_thread_id: this.shared.lease.thread_id(),
                            method: method_owned,
                        },
                    };
                    this.pending_client
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .insert(key, thread_request);
                    this.forward_upstream(&original)
                })?;
                Ok(())
            }
            "turn/interrupt" => {
                let Some(id) = id else {
                    return Err("turn/interrupt is a request without an id".into());
                };
                let _ = self.with_effect(method, &params, Some(&id), |this| {
                    this.forward_upstream(&original)
                })?;
                Ok(())
            }
            _ if read_only_method(method) => self.forward_upstream(&original),
            _ => {
                // Known and unknown effectful methods keep their native shape.
                // Unknown methods reach pinned app-server, whose real error is
                // returned unchanged. The owner/generation/address check and
                // the write are one critical section, so a lease change cannot
                // overtake the wire write.
                let _ = self.with_effect(method, &params, id.as_ref(), |this| {
                    this.forward_upstream(&original)
                })?;
                Ok(())
            }
        }
    }

    fn forward_upstream(&self, value: &Value) -> Result<(), String> {
        let text = serde_json::to_string(value).map_err(|error| error.to_string())?;
        let result = self.upstream.send_text(&text);
        result
    }

    fn admit_turn(
        &self,
        id: Value,
        method: &str,
        params: Value,
        original: Value,
    ) -> Result<(), String> {
        let thread_id = params
            .get("threadId")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let Some(thread_id) = thread_id else {
            self.reject(&id, -32600, "turn/start or turn/steer requires threadId");
            self.unwritten(None, method, None, None, Some(id), "missing threadId");
            return Ok(());
        };
        if self.shared.lease.thread_id() != thread_id {
            self.reject(&id, -32000, "stale_thread");
            self.unwritten(None, method, None, None, Some(id), "actual thread differs from lease");
            return Ok(());
        }
        if !params.get("input").is_some_and(Value::is_array) {
            self.reject(&id, -32600, "turn input must be an array");
            self.unwritten(None, method, None, None, Some(id), "turn input is not an array");
            return Ok(());
        }
        let request_key = self.next_request_key();
        let (sender, receiver) = mpsc::sync_channel(1);
        self.pending_admits
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(request_key, sender);
        let generation_at_admit = self.shared.lease.generation();
        if !self.emit(BridgeEvent::Admit {
            request_key,
            method: method.to_string(),
            native_request_id: id.clone(),
            params: params.clone(),
        }) {
            self.pending_admits
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .remove(&request_key);
            return Err("bridge event receiver closed".into());
        }
        let decision = match receiver.recv_timeout(self.shared.admission_timeout) {
            Ok(decision) => decision,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.pending_admits
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .remove(&request_key);
                self.reject(&id, -32000, "admission_timeout");
                self.unwritten(Some(request_key), method, None, None, Some(id), "host admission timed out");
                return Ok(());
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                self.reject(&id, -32000, "admission_unavailable");
                self.unwritten(Some(request_key), method, None, None, Some(id), "host admission channel closed");
                return Ok(());
            }
        };
        match decision {
            AdmitDecision::Reject { code, message } => {
                self.reject(&id, code, &message);
                self.unwritten(Some(request_key), method, None, None, Some(id), message);
                Ok(())
            }
            AdmitDecision::Write {
                attempt_id,
                origin_id,
                context_generation,
                components,
            } => self.final_write(
                request_key,
                method,
                &id,
                &thread_id,
                generation_at_admit,
                attempt_id,
                origin_id,
                context_generation,
                components,
                &params,
                original,
            ),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn final_write(
        &self,
        request_key: u64,
        method: &str,
        id: &Value,
        thread_id: &str,
        generation_at_admit: u64,
        attempt_id: String,
        origin_id: String,
        context_generation: u64,
        mut components: TurnComponents,
        params: &Value,
        original: Value,
    ) -> Result<(), String> {
        let gate = self.shared.fence.gate();
        let _gate = gate.lock().unwrap_or_else(|error| error.into_inner());
        if self.shared.lease.is_closing() {
            self.reject(id, -32000, "closing");
            self.unwritten(Some(request_key), method, Some(attempt_id), Some(origin_id), Some(id.clone()), "closing");
            return Ok(());
        }
        if self.shared.lease.owner() != LeaseOwner::Terminal {
            self.reject(id, -32000, "lease_held");
            self.unwritten(Some(request_key), method, Some(attempt_id), Some(origin_id), Some(id.clone()), "lease changed after admission");
            return Ok(());
        }
        if generation_at_admit == 0 || self.shared.lease.generation() != generation_at_admit {
            self.reject(id, -32000, "stale_generation");
            self.unwritten(Some(request_key), method, Some(attempt_id), Some(origin_id), Some(id.clone()), "input generation changed after admission");
            return Ok(());
        }
        if self.shared.lease.thread_id() != thread_id || components.thread_id != thread_id {
            self.reject(id, -32000, "stale_thread");
            self.unwritten(Some(request_key), method, Some(attempt_id), Some(origin_id), Some(id.clone()), "actual thread changed before write");
            return Ok(());
        }
        let fence_client = self.shared.fence.client_generation();
        if fence_client != 0 && fence_client != generation_at_admit {
            self.reject(id, -32000, "stale_generation");
            self.unwritten(Some(request_key), method, Some(attempt_id), Some(origin_id), Some(id.clone()), "E1 fence client generation changed before write");
            return Ok(());
        }
        let fence_context = self.shared.fence.context_generation();
        if fence_context != 0 && fence_context != context_generation {
            self.reject(id, -32000, "stale_context");
            self.unwritten(Some(request_key), method, Some(attempt_id), Some(origin_id), Some(id.clone()), "E1 fence context generation changed before write");
            return Ok(());
        }
        let mut memo_omitted = None;
        if method == "turn/steer" {
            // A steer never carries a second memo, even if a host helper
            // returned one by mistake.
            if components.memo.is_some() {
                memo_omitted = Some("steer carries no second memo".to_string());
                components.memo = None;
            }
        } else if let Some(memo) = components.memo.as_ref() {
            if let Err(reason) = self.shared.fence.check(memo) {
                memo_omitted = Some(reason);
                components.memo = None;
            }
        }
        let memo_text = components.memo.as_ref().map(|memo| memo.text.as_str());
        let mark_text = components.mark.as_ref().map(|mark| mark.text.as_str());
        let composition = match compose_input(
            params.get("input").unwrap_or(&Value::Null),
            memo_text,
            mark_text,
        ) {
            Ok(composition) => composition,
            Err(reason) => {
                self.reject(id, -32600, &reason);
                self.unwritten(
                    Some(request_key),
                    method,
                    Some(attempt_id),
                    Some(origin_id),
                    Some(id.clone()),
                    reason,
                );
                return Ok(());
            }
        };
        components.thread_id = thread_id.to_string();
        components.input_sha256 = composition.text_sha256.clone();
        components.input_bytes = composition.text_bytes;
        self.shared
            .lease
            .context_generation
            .store(context_generation, Ordering::SeqCst);
        // Opt-in only: handoff::e1_observe is a no-op unless FRACTAL_E1_OBSERVE
        // is explicitly enabled. It records the native original input, the
        // composed input and the exact identity before any generation.
        crate::handoff::e1_observe(
            &self.shared.home,
            "native-bridge-turn",
            json!({
                "request_key": request_key,
                "method": method,
                "native_request_id": id,
                "attempt_id": attempt_id,
                "origin_id": origin_id,
                "thread_id": thread_id,
                "original_input": params.get("input").cloned().unwrap_or(Value::Null),
                "composed_input": composition.input.clone(),
                "input_sha256": composition.text_sha256.clone(),
                "input_bytes": composition.text_bytes,
                "frame_sha256": composition.frame_sha256.clone(),
                "frame_bytes": composition.frame_bytes,
            }),
        );
        let mut outgoing = original;
        let Some(object) = outgoing.as_object_mut() else {
            self.reject(id, -32600, "invalid turn request");
            return Ok(());
        };
        let Some(params_object) = object.get_mut("params").and_then(Value::as_object_mut) else {
            self.reject(id, -32600, "invalid turn params");
            return Ok(());
        };
        params_object.insert("input".into(), composition.input.clone());
        let key = id_key(id);
        let pending = if method == "turn/steer" {
            PendingClient::Steer {
                request_key,
                attempt_id: attempt_id.clone(),
                origin_id: origin_id.clone(),
                native_request_id: id.clone(),
                thread_id: thread_id.to_string(),
                input_sha256: composition.text_sha256.clone(),
                input_bytes: composition.text_bytes,
                frame_sha256: composition.frame_sha256.clone(),
                frame_bytes: composition.frame_bytes,
            }
        } else {
            PendingClient::Start {
                request_key,
                method: method.to_string(),
                attempt_id: attempt_id.clone(),
                origin_id: origin_id.clone(),
                native_request_id: id.clone(),
                thread_id: thread_id.to_string(),
                components: components.clone(),
                input_sha256: composition.text_sha256.clone(),
                input_bytes: composition.text_bytes,
                frame_sha256: composition.frame_sha256.clone(),
                frame_bytes: composition.frame_bytes,
            }
        };
        {
            let mut pending_map = self
                .pending_client
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if pending_map.contains_key(&key) {
                self.reject(id, -32600, "duplicate native request id");
                return Ok(());
            }
            pending_map.insert(key.clone(), pending);
        }
        let text = serde_json::to_string(&outgoing).map_err(|error| error.to_string())?;
        match self.upstream.send_text(&text) {
            Ok(()) => {
                if !self.emit(BridgeEvent::Written {
                    request_key,
                    method: method.to_string(),
                    attempt_id,
                    origin_id,
                    native_request_id: id.clone(),
                    thread_id: thread_id.to_string(),
                    input_sha256: composition.text_sha256,
                    input_bytes: composition.text_bytes,
                    frame_sha256: composition.frame_sha256,
                    frame_bytes: composition.frame_bytes,
                    components,
                    memo_omitted,
                }) {
                    return Err("bridge event receiver closed after native write".into());
                }
                Ok(())
            }
            Err(error) => {
                self.pending_client
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .remove(&key);
                self.reject(id, -32000, "transport_unknown");
                let _ = self.emit(BridgeEvent::Unknown {
                    request_key,
                    method: method.to_string(),
                    attempt_id,
                    origin_id,
                    native_request_id: id.clone(),
                    detail: format!("possibly written; no retry: {error}"),
                });
                Ok(())
            }
        }
    }

    fn handle_client_response(&self, value: Value) -> Result<(), String> {
        let Some(id) = value.get("id") else {
            return Ok(());
        };
        let key = self.permission_key(id);
        let gate = self.shared.fence.gate();
        let _gate = gate.lock().unwrap_or_else(|error| error.into_inner());
        let pending = self
            .pending_permissions
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&key);
        let Some(pending) = pending else {
            // A response to a request this connection did not route is stale;
            // never forward it as a synthetic decision.
            return Ok(());
        };
        let current = pending.owner == PermissionOwner::Terminal
            && pending.connection_seq == self.seq
            && self.shared.lease.generation() == pending.generation
            && self.shared.lease.owner() == LeaseOwner::Terminal
            && !self.shared.lease.is_closing()
            && !self.closed.load(Ordering::SeqCst);
        let result = value
            .get("result")
            .or_else(|| value.get("error"))
            .cloned()
            .unwrap_or(Value::Null);
        if !current {
            let _ = self.emit(BridgeEvent::ServerRequestResolved {
                request_key: pending.request_key,
                native_request_id: pending.native_request_id,
                owner: pending.owner,
                result: json!({"status": "stale_rejected"}),
            });
            return Ok(());
        }
        let text = serde_json::to_string(&value).map_err(|error| error.to_string())?;
        self.upstream.send_text(&text)?;
        let _ = self.emit(BridgeEvent::ServerRequestResolved {
            request_key: pending.request_key,
            native_request_id: pending.native_request_id,
            owner: PermissionOwner::Terminal,
            result,
        });
        Ok(())
    }

    fn resolve_permission(&self, key: &str, result: Value) -> bool {
        let gate = self.shared.fence.gate();
        let _gate = gate.lock().unwrap_or_else(|error| error.into_inner());
        let pending = self
            .pending_permissions
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(key);
        let Some(pending) = pending else {
            return false;
        };
        let current = pending.owner == PermissionOwner::Gui
            && pending.connection_seq == self.seq
            && self.shared.lease.generation() == pending.generation
            && self.shared.lease.owner() == LeaseOwner::Gui
            && !self.shared.lease.is_closing()
            && !self.closed.load(Ordering::SeqCst);
        if !current {
            let _ = self.emit(BridgeEvent::ServerRequestResolved {
                request_key: pending.request_key,
                native_request_id: pending.native_request_id,
                owner: pending.owner,
                result: json!({"status": "stale_rejected"}),
            });
            return false;
        }
        let message = json!({"id": pending.native_request_id.clone(), "result": result.clone()});
        if self.upstream.send_text(&message.to_string()).is_err() {
            return false;
        }
        let _ = self.emit(BridgeEvent::ServerRequestResolved {
            request_key: pending.request_key,
            native_request_id: pending.native_request_id,
            owner: PermissionOwner::Gui,
            result,
        });
        true
    }

    fn handle_upstream_value(&self, value: Value) -> Result<(), String> {
        let Some(object) = value.as_object() else {
            return Err("invalid JSON-RPC value from app-server".into());
        };
        if object.get("method").and_then(Value::as_str).is_some() {
            if object.contains_key("id") && !object.contains_key("result") && !object.contains_key("error") {
                self.handle_server_request(&value)?;
            } else {
                self.handle_notification(&value)?;
            }
            return Ok(());
        }
        if object.contains_key("id") {
            return self.handle_upstream_response(value);
        }
        Err("invalid JSON-RPC value from app-server".into())
    }

    fn handle_upstream_response(&self, value: Value) -> Result<(), String> {
        let settlement = self
            .settlement
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let Some(id) = value.get("id").cloned() else {
            return Err("response without id".into());
        };
        let key = id_key(&id);
        if self
            .bridge_request_ids
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&key)
        {
            // The bridge-interrupt response is not a TUI request response.
            return Ok(());
        }
        let pending = self
            .pending_client
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&key);
        if let Some(pending) = pending {
            match pending {
                PendingClient::Start {
                    request_key,
                    method,
                    attempt_id,
                    origin_id,
                    native_request_id,
                    thread_id,
                    components,
                    input_sha256,
                    input_bytes,
                    frame_sha256,
                    frame_bytes,
                } => {
                    #[cfg(test)]
                    test_hooks::pause_settlement();
                    let turn_id = value
                        .pointer("/result/turn/id")
                        .and_then(Value::as_str)
                        .filter(|value| !value.is_empty())
                        .map(str::to_string);
                    match turn_id {
                        Some(turn_id) => {
                            self.turn_attempts
                                .lock()
                                .unwrap_or_else(|error| error.into_inner())
                                .insert(turn_key(&thread_id, &turn_id), attempt_id.clone());
                            self.active_turns
                                .lock()
                                .unwrap_or_else(|error| error.into_inner())
                                .push(ActiveTurn {
                                    request_key,
                                    method: method.clone(),
                                    attempt_id: attempt_id.clone(),
                                    origin_id: origin_id.clone(),
                                    native_request_id: native_request_id.clone(),
                                    thread_id: thread_id.clone(),
                                    turn_id: turn_id.clone(),
                                });
                            let _ = self.emit(BridgeEvent::ExactAccepted {
                                request_key,
                                method,
                                attempt_id,
                                origin_id,
                                native_request_id,
                                thread_id,
                                turn_id,
                                components,
                                input_sha256,
                                input_bytes,
                                frame_sha256,
                                frame_bytes,
                            });
                        }
                        None => {
                            let _ = self.emit(BridgeEvent::Unknown {
                                request_key,
                                method,
                                attempt_id,
                                origin_id,
                                native_request_id,
                                detail: "turn/start response carried no exact turn id; possibly submitted, no retry"
                                    .into(),
                            });
                        }
                    }
                }
                PendingClient::Steer {
                    request_key,
                    attempt_id,
                    origin_id,
                    native_request_id,
                    thread_id,
                    input_sha256,
                    input_bytes,
                    frame_sha256,
                    frame_bytes,
                } => {
                    let turn_id = value
                        .pointer("/result/turnId")
                        .and_then(Value::as_str)
                        .filter(|value| !value.is_empty())
                        .map(str::to_string);
                    match turn_id {
                        Some(turn_id) => {
                            let _ = self.emit(BridgeEvent::SteerAccepted {
                                request_key,
                                attempt_id,
                                origin_id,
                                native_request_id,
                                thread_id,
                                turn_id,
                                input_sha256,
                                input_bytes,
                                frame_sha256,
                                frame_bytes,
                            });
                        }
                        None => {
                            let _ = self.emit(BridgeEvent::Unknown {
                                request_key,
                                method: "turn/steer".into(),
                                attempt_id,
                                origin_id,
                                native_request_id,
                                detail: "turn/steer response carried no turnId; possibly submitted, no retry"
                                    .into(),
                            });
                        }
                    }
                }
                PendingClient::Thread {
                    native_request_id,
                    method,
                    authority,
                } => {
                    let thread_id = value
                        .pointer("/result/thread/id")
                        .and_then(Value::as_str)
                        .filter(|value| !value.is_empty())
                        .map(str::to_string);
                    if let Some(thread_id) = thread_id {
                        self.apply_thread_authorized(&authority, &thread_id, "response");
                    } else {
                        let _ = self.emit(BridgeEvent::Unwritten {
                            request_key: None,
                            method,
                            attempt_id: None,
                            origin_id: None,
                            native_request_id: Some(native_request_id),
                            reason: format!(
                                "thread response carried no exact thread id (previous {})",
                                authority.previous_thread_id
                            ),
                        });
                    }
                }
            }
        }
        drop(settlement);
        let result = self.tui.send_json(&value);
        result
    }

    fn handle_server_request(&self, value: &Value) -> Result<(), String> {
        let id = value.get("id").cloned().unwrap_or(Value::Null);
        let method = value
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let params = value.get("params").cloned().unwrap_or(Value::Null);
        let thread_id = params.get("threadId").and_then(Value::as_str).map(str::to_string);
        let turn_id = params.get("turnId").and_then(Value::as_str).map(str::to_string);
        let request_key = self.permission_key(&id);
        if self
            .pending_permissions
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .contains_key(&request_key)
        {
            return Ok(());
        }
        let owner = if self.terminal_owner() {
            PermissionOwner::Terminal
        } else {
            PermissionOwner::Gui
        };
        let known = known_server_request(&method);
        if owner == PermissionOwner::Gui && !known {
            let _ = self.upstream.send_text(
                &json!({
                    "id": id,
                    "error": {"code": -32601, "message": format!("unsupported remote app-server request `{method}`")},
                })
                .to_string(),
            );
            return Ok(());
        }
        let options = permission_options(&method, &params);
        self.pending_permissions
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(
                request_key.clone(),
                PendingPermission {
                    request_key: request_key.clone(),
                    native_request_id: id.clone(),
                    owner,
                    connection_seq: self.seq,
                    generation: self.shared.lease.generation(),
                },
            );
        if !self.emit(BridgeEvent::ServerRequest {
            request_key,
            native_request_id: id,
            method: method.clone(),
            params,
            thread_id,
            turn_id,
            owner,
            options,
        }) {
            return Err("bridge event receiver closed".into());
        }
        if owner == PermissionOwner::Terminal {
            self.tui.send_json(value)?;
        }
        Ok(())
    }

    fn handle_notification(&self, value: &Value) -> Result<(), String> {
        let method = value.get("method").and_then(Value::as_str).unwrap_or("");
        let params = value.get("params").cloned().unwrap_or(Value::Null);
        match method {
            "item/completed" => {
                // Canonical 0.170 context-compaction observation only. The
                // raw notification is forwarded unchanged below. Legacy
                // `thread/compacted`, unrelated threads and non-canonical item
                // shapes never produce a second ContextCompacted event.
                let thread_id = params
                    .get("threadId")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty());
                let item = params.get("item");
                let item_type = item.and_then(|item| item.get("type")).and_then(Value::as_str);
                let item_id = item
                    .and_then(|item| item.get("id"))
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty());
                if let (Some(thread_id), Some("contextCompaction"), Some(item_id)) =
                    (thread_id, item_type, item_id)
                {
                    let gate = self.shared.fence.gate();
                    let _gate = gate.lock().unwrap_or_else(|error| error.into_inner());
                    // Current owned thread only; this is an observation and
                    // must not rebind or otherwise mutate authority.
                    if !self.closed.load(Ordering::SeqCst)
                        && self.shared.lease.thread_id() == thread_id
                    {
                        let _ = self.emit(BridgeEvent::ContextCompacted {
                            thread_id: thread_id.to_string(),
                            item_id: item_id.to_string(),
                            source: "item/completed".to_string(),
                        });
                    }
                }
            }
            "turn/completed" => {
                let thread_id = params.get("threadId").and_then(Value::as_str).unwrap_or("").to_string();
                let turn_id = params
                    .pointer("/turn/id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let status = match params
                    .pointer("/turn/status")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                {
                    known @ ("completed" | "failed" | "interrupted" | "cancelled") => known.to_string(),
                    _ => "unknown".to_string(),
                };
                let detail = if params.pointer("/turn/error").is_some_and(|error| !error.is_null()) {
                    "native turn error; details excluded".to_string()
                } else {
                    String::new()
                };
                let attempt_id = if turn_id.is_empty() {
                    None
                } else {
                    self.turn_attempts
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .remove(&turn_key(&thread_id, &turn_id))
                };
                if !turn_id.is_empty() {
                    self.active_turns
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .retain(|active| {
                            !(active.thread_id == thread_id && active.turn_id == turn_id)
                        });
                    let _ = self.emit(BridgeEvent::NativeTerminal {
                        attempt_id,
                        thread_id,
                        turn_id,
                        status,
                        detail,
                    });
                }
            }
            "thread/started" => {
                // Native history only. A thread/started notification does not
                // carry the request id of the operation that created it, so it
                // cannot establish current binding authority. The exact
                // thread/start response ACK is the only path that rebinds the
                // shared lease; an unrelated/late notification therefore
                // cannot borrow a pending start authority.
            }
            "serverRequest/resolved" => {
                let request_id = params.get("requestId").cloned().unwrap_or(Value::Null);
                let key = self.permission_key(&request_id);
                let removed = self
                    .pending_permissions
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .remove(&key);
                if let Some(entry) = removed {
                    let _ = self.emit(BridgeEvent::ServerRequestResolved {
                        request_key: entry.request_key,
                        native_request_id: entry.native_request_id,
                        owner: entry.owner,
                        result: json!({"status": "resolved_elsewhere"}),
                    });
                }
            }
            _ => {}
        }
        self.tui.send_json(value)
    }

    /// The exact authority captured when thread/start or thread/resume was
    /// authorized. A delayed ACK/notification may mutate the current binding
    /// only while all of it is still true.
    fn thread_authority_current_locked(&self, authority: &ThreadAuthority) -> bool {
        authority.connection_seq == self.seq
            && self.shared.lease.generation() == authority.generation
            && self.shared.lease.context_generation() == authority.context_generation
            && self.shared.lease.thread_id() == authority.previous_thread_id
            && self.shared.lease.owner() == LeaseOwner::Terminal
            && !self.shared.lease.is_closing()
            && !self.closed.load(Ordering::SeqCst)
    }

    fn apply_thread_authorized(
        &self,
        authority: &ThreadAuthority,
        thread_id: &str,
        source: &str,
    ) -> bool {
        if thread_id.is_empty() {
            return false;
        }
        let gate = self.shared.fence.gate();
        let _gate = gate.lock().unwrap_or_else(|error| error.into_inner());
        if !self.thread_authority_current_locked(authority) {
            // Keep the native response/notification as history; it must not
            // become current authority for another tab/generation.
            crate::handoff::e1_observe(
                &self.shared.home,
                "native-bridge-thread-stale",
                json!({
                    "connection_seq": self.seq,
                    "method": authority.method,
                    "request_generation": authority.generation,
                    "current_generation": self.shared.lease.generation(),
                    "current_peer_generation": self.peer_generation(),
                    "request_context_generation": authority.context_generation,
                    "current_context_generation": self.shared.lease.context_generation(),
                    "request_previous_thread_id": authority.previous_thread_id,
                    "current_thread_id": self.shared.lease.thread_id(),
                    "observed_thread_id": thread_id,
                    "source": source,
                }),
            );
            return false;
        }
        let previous = self.shared.lease.thread_id();
        if previous == thread_id {
            return false;
        }
        *self
            .shared
            .lease
            .thread_id
            .write()
            .unwrap_or_else(|error| error.into_inner()) = thread_id.to_string();
        let _ = self.emit(BridgeEvent::ThreadChanged {
            previous_thread_id: previous,
            thread_id: thread_id.to_string(),
            source: source.to_string(),
        });
        true
    }
}

/// Test-only barrier for the close vs pending → accepted settlement window.
/// It is compiled only into the synthetic test harness, not the library.
#[cfg(test)]
pub mod test_hooks {
    use std::sync::mpsc::{Receiver, SyncSender};
    use std::sync::Mutex;

    struct Barrier {
        reached: SyncSender<()>,
        release: Mutex<Receiver<()>>,
    }

    static BARRIER: Mutex<Option<Barrier>> = Mutex::new(None);

    pub fn install(reached: SyncSender<()>, release: Receiver<()>) {
        *BARRIER.lock().unwrap_or_else(|error| error.into_inner()) = Some(Barrier {
            reached,
            release: Mutex::new(release),
        });
    }

    pub fn pause_settlement() {
        let barrier = BARRIER
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        if let Some(barrier) = barrier {
            let _ = barrier.reached.send(());
            let _ = barrier
                .release
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .recv();
        }
    }

    pub fn clear() {
        *BARRIER.lock().unwrap_or_else(|error| error.into_inner()) = None;
    }
}

fn pump_tui(connection: Arc<Connection>) {
    if !connection.wait_hello(connection.shared.handshake_timeout) {
        connection.close("peer generation handshake timed out");
        return;
    }
    loop {
        if connection.closed.load(Ordering::SeqCst) || connection.shared.stop.load(Ordering::SeqCst) {
            break;
        }
        match connection.tui.read_value(connection.shared.max_message_bytes) {
            Ok(Some(value)) => {
                if let Err(reason) = connection.handle_client_value(value) {
                    connection.close(&reason);
                    break;
                }
            }
            Ok(None) => {}
            Err(reason) => {
                connection.close(&reason);
                break;
            }
        }
    }
}

fn pump_upstream(connection: Arc<Connection>) {
    loop {
        if connection.closed.load(Ordering::SeqCst) || connection.shared.stop.load(Ordering::SeqCst) {
            break;
        }
        match connection.upstream.read_value() {
            Ok(Some(value)) => {
                if serde_json::to_vec(&value).map(|bytes| bytes.len()).unwrap_or(usize::MAX)
                    > connection.shared.max_message_bytes
                {
                    connection.close("upstream message exceeds bridge limit");
                    break;
                }
                if let Err(reason) = connection.handle_upstream_value(value) {
                    connection.close(&reason);
                    break;
                }
            }
            Ok(None) => {}
            Err(reason) => {
                connection.close(&reason);
                break;
            }
        }
    }
}

struct TuiWs {
    socket: Arc<Mutex<WebSocket<UnixStream>>>,
    stop: Arc<AtomicBool>,
}

impl TuiWs {
    fn accept(stream: UnixStream, handshake_timeout: Duration) -> Result<Self, String> {
        let _ = stream.set_read_timeout(Some(handshake_timeout));
        let _ = stream.set_write_timeout(Some(handshake_timeout));
        let socket = tungstenite::accept(stream)
            .map_err(|error| format!("native bridge websocket accept: {error}"))?;
        let _ = socket
            .get_ref()
            .set_read_timeout(Some(READ_SLICE));
        let _ = socket
            .get_ref()
            .set_write_timeout(Some(handshake_timeout));
        Ok(Self {
            socket: Arc::new(Mutex::new(socket)),
            stop: Arc::new(AtomicBool::new(false)),
        })
    }

    fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    fn close(&self) {
        self.stop();
        let mut socket = self.socket.lock().unwrap_or_else(|error| error.into_inner());
        let _ = socket.close(None);
    }

    fn send_json(&self, value: &Value) -> Result<(), String> {
        let text = serde_json::to_string(value).map_err(|error| error.to_string())?;
        let mut socket = self.socket.lock().unwrap_or_else(|error| error.into_inner());
        if self.stop.load(Ordering::SeqCst) {
            return Err("native bridge websocket stopped".into());
        }
        socket
            .send(Message::Text(text.into()))
            .map_err(|error| format!("native bridge websocket write: {error}"))
    }

    fn read_value(&self, max_bytes: usize) -> Result<Option<Value>, String> {
        let mut socket = self.socket.lock().unwrap_or_else(|error| error.into_inner());
        if self.stop.load(Ordering::SeqCst) {
            return Err("native bridge websocket stopped".into());
        }
        loop {
            match socket.read() {
                Ok(Message::Text(text)) => {
                    if text.len() > max_bytes {
                        return Err("native bridge TUI message exceeds limit".into());
                    }
                    return serde_json::from_str(&text)
                        .map(Some)
                        .map_err(|error| format!("invalid JSON-RPC from TUI: {error}"));
                }
                Ok(Message::Binary(_)) => {
                    return Err("native bridge TUI sent an unsupported binary frame".into())
                }
                Ok(Message::Ping(_)) | Ok(Message::Pong(_)) | Ok(Message::Frame(_)) => continue,
                Ok(Message::Close(frame)) => {
                    let reason = frame
                        .map(|frame| frame.reason.to_string())
                        .unwrap_or_default();
                    return Err(format!("native bridge TUI closed: {reason}"));
                }
                Err(error) if is_timeout(&error) => return Ok(None),
                Err(error) => return Err(format!("native bridge TUI read: {error}")),
            }
        }
    }
}

fn is_timeout(error: &tungstenite::Error) -> bool {
    match error {
        tungstenite::Error::Io(error) => {
            matches!(
                error.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            ) || error.raw_os_error() == Some(10060)
        }
        _ => false,
    }
}

struct Composition {
    input: Value,
    text_sha256: String,
    text_bytes: u64,
    frame_sha256: String,
    frame_bytes: u64,
}

fn compose_input(original: &Value, memo: Option<&str>, mark: Option<&str>) -> Result<Composition, String> {
    let mut input = original
        .as_array()
        .cloned()
        .ok_or_else(|| "turn input must be an array".to_string())?;
    let prefix = join_blocks([memo, mark]);
    // The original native items are kept byte-for-byte as Values: their
    // text_elements, image/file metadata and attachment fields are untouched.
    // The E1 blocks are a separate text item prepended to the array.
    if !prefix.is_empty() {
        input.insert(
            0,
            json!({"type": "text", "text": prefix, "text_elements": []}),
        );
    }
    let mut text_parts = Vec::new();
    for item in &input {
        if item.get("type").and_then(Value::as_str) == Some("text") {
            if let Some(text) = item.get("text").and_then(Value::as_str) {
                if !text.is_empty() {
                    text_parts.push(text.to_string());
                }
            }
        }
    }
    let actual_text = if text_parts.is_empty() {
        prefix
    } else {
        text_parts.join("\n\n")
    };
    let frame = serde_json::to_vec(&Value::Array(input.clone()))
        .map_err(|error| format!("turn input serialization: {error}"))?;
    Ok(Composition {
        input: Value::Array(input),
        text_sha256: sha256_hex(actual_text.as_bytes()),
        text_bytes: actual_text.len() as u64,
        frame_sha256: sha256_hex(&frame),
        frame_bytes: frame.len() as u64,
    })
}

fn join_blocks<const N: usize>(parts: [Option<&str>; N]) -> String {
    parts
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut text = String::with_capacity(64);
    for byte in digest {
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

fn id_key(id: &Value) -> String {
    match id {
        Value::String(text) => format!("s:{text}"),
        Value::Number(number) => format!("n:{number}"),
        other => format!("j:{other}"),
    }
}

fn turn_key(thread_id: &str, turn_id: &str) -> String {
    format!("{thread_id}/{turn_id}")
}

fn read_only_method(method: &str) -> bool {
    matches!(
        method,
        "initialize"
            | "initialized"
            | "account/read"
            | "account/rateLimits/read"
            | "model/list"
            | "modelProvider/list"
            | "modelProvider/capabilities/read"
            | "config/read"
            | "configRequirements/read"
            | "skills/list"
            | "hooks/list"
            | "thread/read"
            | "thread/turns/list"
            | "thread/items/list"
            | "thread/items/read"
            | "thread/loaded/list"
            | "thread/list"
            | "thread/timeline/list"
            | "getConversationSummary"
            | "gitDiffToRemote"
            | "collaborationMode/list"
            | "permissionProfile/list"
            | "experimentalFeature/list"
            | "windowsSandbox/readiness"
            | "mcpServerStatus/list"
            | "plugin/list"
            | "plugin/search"
            | "plugin/installed"
            | "app/list"
            | "app/read"
            | "app/installed"
            | "fuzzyFileSearch"
            | "fuzzyFileSearch/sessionStart"
            | "fuzzyFileSearch/sessionUpdate"
            | "fuzzyFileSearch/sessionStop"
    )
}

fn known_server_request(method: &str) -> bool {
    matches!(
        method,
        "item/commandExecution/requestApproval"
            | "item/fileChange/requestApproval"
            | "item/permissions/requestApproval"
            | "item/tool/requestUserInput"
            | "mcpServer/elicitation/request"
            | "account/chatgptAuthTokens/refresh"
            | "attestation/generate"
            | "currentTime/read"
            | "applyPatchApproval"
            | "execCommandApproval"
    )
}

fn permission_options(method: &str, params: &Value) -> Vec<PermissionOption> {
    match method {
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
            let defaults: &[&str] = if method == "item/commandExecution/requestApproval" {
                match params.get("kind") {
                    None => &["accept", "acceptForSession", "decline", "cancel"],
                    Some(Value::String(kind))
                        if matches!(kind.as_str(), "command" | "writeStdin") =>
                    {
                        &["accept", "acceptForSession", "decline", "cancel"]
                    }
                    Some(Value::String(kind)) if kind == "humanCommand" => {
                        &["accept", "decline", "cancel"]
                    }
                    _ => return Vec::new(),
                }
            } else {
                &["accept", "acceptForSession", "decline", "cancel"]
            };
            let decisions: Vec<&str> = match params.get("availableDecisions") {
                None | Some(Value::Null) => defaults.to_vec(),
                Some(Value::Array(decisions)) => {
                    decisions.iter().filter_map(Value::as_str).collect()
                }
                _ => return Vec::new(),
            };
            let mut options = Vec::new();
            for decision in decisions {
                if !defaults.contains(&decision)
                    || options.iter().any(|option: &PermissionOption| option.id == decision)
                {
                    continue;
                }
                let (label, kind) = match decision {
                    "accept" => ("Р Р°Р·СЂРµС€РёС‚СЊ РѕРґРёРЅ СЂР°Р·", "allow_once"),
                    "acceptForSession" => ("Р Р°Р·СЂРµС€РёС‚СЊ РЅР° СЃРµСЃСЃРёСЋ", "allow_always"),
                    "decline" if method == "item/fileChange/requestApproval" => {
                        ("РћС‚РєР»РѕРЅРёС‚СЊ РёР·РјРµРЅРµРЅРёРµ С„Р°Р№Р»РѕРІ", "reject_once")
                    }
                    "decline" => ("РћС‚РєР»РѕРЅРёС‚СЊ РєРѕРјР°РЅРґСѓ", "reject_once"),
                    "cancel" => ("РћС‚РјРµРЅРёС‚СЊ С‚РµРєСѓС‰РёР№ С…РѕРґ", "cancel_turn"),
                    _ => continue,
                };
                options.push(PermissionOption {
                    id: decision.into(),
                    label: label.into(),
                    kind: kind.into(),
                });
            }
            options
        }
        "item/permissions/requestApproval" => vec![
            PermissionOption {
                id: "grant".into(),
                label: "Р Р°Р·СЂРµС€РёС‚СЊ Р·Р°РїСЂРѕС€РµРЅРЅРѕРµ".into(),
                kind: "allow_once".into(),
            },
            PermissionOption {
                id: "deny".into(),
                label: "РћС‚РєР»РѕРЅРёС‚СЊ".into(),
                kind: "reject_once".into(),
            },
        ],
        _ => Vec::new(),
    }
}
