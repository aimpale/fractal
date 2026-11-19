//! One-process-per-provider adapters for Codex app-server and ACP (Grok/dsh).
//!
//! Verified against the installed CLIs on this Windows host on 2026-11-12:
//! Codex CLI 0.167.1 app-server, Grok Build 1.0.77 `agent stdio`, and
//! DeepSeek Harness 0.2.2-rc.1 `--profile acp`. The adapters only speak each
//! CLI's own protocol; they do not create a second model loop or read auth.
//!
//! The backend owns its child processes and stdin. A reader thread per child
//! forwards newline-delimited JSON to the owner thread; the UI only sees typed
//! events and never blocks on a child.

use crate::diagnostics::{
    self, safe_provider, Diagnostic, Kind as DiagKind, Source as DiagSource, Stage as DiagStage,
};
use crate::model::{choose_effort, Choice, ModelChoice};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command as ProcessCommand, Stdio};
use fractal_control::process::{NativeProcessSpec, OwnedProcess};
use fractal_control::transport::BoundedWriter;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// One stdout record is bounded before parsing. A larger record is drained and
/// reported as an explicit protocol rejection; it is not a delivered RPC.
const STDOUT_RECORD_LIMIT: usize = 16 * 1024 * 1024;
/// stderr is untrusted service text; only counts leave the reader.
const STDERR_RECORD_LIMIT: usize = 16 * 1024;
/// Native lanes are nonblocking and bound records plus serialized bytes. Their
/// reserved terminal fault slot prevents overflow from becoming fake completion.
/// Reader faults only. Full coalesces/drops with an honest counter and does
/// not stall native RPC delivery.
const DIAG_WIRE_CAPACITY: usize = 16;
/// How many wire records the owner applies before it must service a command.
const DRAIN_BUDGET: usize = 64;
const READER_REPORT_INTERVAL: Duration = Duration::from_millis(250);
/// After stdout EOF, wait this long so stderr can enqueue its final counters,
/// then retire the connection even if the stderr handle is still open.
/// stderr EOF does not start this timer.
const READER_CLOSE_GRACE: Duration = Duration::from_millis(150);

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Debug, serde::Serialize)]
pub struct ToolEvidence {
    pub command: String,
    pub success: bool,
    pub exit_code: Option<i32>,
    pub output: String,
    pub source: String,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct PermissionOption {
    pub id: String,
    pub label: String,
    pub kind: String,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct PermissionRequest {
    pub id: String,
    pub title: String,
    pub detail: String,
    pub options: Vec<PermissionOption>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub enum Event {
    Prepared { provider: String, stage: String },
    ConnectionEpoch(u64),
    Status(String),
    Catalog {
        provider: String,
        models: Vec<ModelChoice>,
        efforts: Vec<Choice>,
        current_model: String,
        current_effort: String,
        /// `current_*` came from a native current value, not from the request.
        observed: bool,
    },
    /// Advertised ACP commands for this binding. `unknown` is not an empty menu.
    Commands {
        status: String,
        commands: Vec<OfferedCommand>,
    },
    /// Advertised session modes. An empty route means set_mode is not supported.
    Modes {
        current_id: String,
        available: Vec<OfferedMode>,
        route: String,
    },
    ModeCurrent {
        id: String,
    },
    ModePending(bool),
    /// A requested native override superseded the previous echo, but there is
    /// no current-value confirmation yet. Never label the request effective.
    ConfigUnconfirmed { model:bool, effort:bool },
    /// Cooperative writable scope observed from a native response. A label
    /// without `confirmed_limited` stays an unknown writer.
    Scope {
        policy: String,
        roots: Vec<String>,
        confirmed_limited: bool,
        read_only: bool,
        reason: String,
    },
    Binding {
        executable: String,
        profile: String,
    },
    /// The host-owned private socket endpoint for the native TUI handoff.
    Socket {
        endpoint: String,
    },
    Efforts {
        model: String,
        efforts: Vec<Choice>,
        default_effort: String,
    },
    SessionReady {
        native_id: String,
    },
    AssistantStart {
        id: String,
    },
    /// Native moderation.display policy for one item. Missing/null policy is
    /// emitted as show with empty raw; malformed/unknown keeps the native raw.
    AssistantDisplay {
        id: String,
        mode: String,
        raw: Option<String>,
    },
    AssistantDelta {
        id: String,
        delta: String,
    },
    AssistantDone {
        id: String,
        text: String,
    },
    /// Observed native context compaction for the current thread. The host
    /// deduplicates by thread+item across GUI/bridge subscriptions.
    ContextCompacted {
        thread_id: String,
        item_id: String,
        source: String,
    },
    Tool {
        evidence: Option<ToolEvidence>,
        id: String,
        title: String,
        detail: String,
        status: String,
    },
    Notice(String),
    Error(String),
    /// Exact writer observation emitted at the successful ordinary serialization
    /// point, before any later native status/ACK can be confused with it.
    WriterObserved {
        stage: String,
        attempt_id: String,
        thread_id: String,
        components: Option<TurnComponents>,
    },
    TurnStarted {
        turn_id: String,
        attempt_id: String,
    },
    /// Exact response to the pending `turn/start`, carrying the components that
    /// survived the final fence and were actually serialized to native.
    TurnAccepted {
        turn_id: String,
        attempt_id: String,
        components: Option<TurnComponents>,
    },
    /// The ordinary input was definitely not written (for example, no native
    /// thread was available before serialization). This is not an unknown
    /// outcome and may release a staged mark.
    TurnUnwritten {
        attempt_id: String,
        reason: String,
        memo_packet_id: Option<String>,
        mark_event_id: Option<String>,
    },
    /// An E1 block was deliberately omitted before the write, for example
    /// because the native thread changed. The ordinary text continues.
    E1Omission {
        attempt_id: String,
        reason: String,
        expected_thread_id: Option<String>,
        actual_thread_id: Option<String>,
        packet_id: Option<String>,
        mark_event_id: Option<String>,
    },
    TurnDone {
        attempt_id: String,
        status: String,
        detail: String,
    },
    StopPending {
        attempt_id: String,
    },
    StopUnknown {
        attempt_id: String,
    },
    Permission(PermissionRequest),
    PermissionResolved {
        id: String,
    },
    Context {
        used: u64,
        size: u64,
    },
    Capabilities {
        provider: String,
        capabilities: Value,
    },
    /// Constructed by tests and by any caller that still injects a diagnostic
    /// through the event channel. Production delivery uses the bounded bus.
    #[allow(dead_code)]
    Diagnostic(Diagnostic),
    Disconnected(String),
    Retired { attempt_id: String, confirmed: bool },
    NativeTerminal { attempt_id: String, status: String, native_turn_id: Option<String> },
    /// Read-only native account observation for provider.status. No account ID,
    /// email, token or profile contents are carried.
    ProviderAccount {
        provider: String,
        auth: String,
        reason: Option<String>,
        source: String,
        observed_at: u64,
        connection_epoch: u64,
    },
    OwnedActivity { baseline: Option<u32>, active: Option<u32> },
    ToolActivity { id: Option<String>, pending: bool },
}

#[derive(Clone, Debug)]
pub enum Command {
    Prepare { provider: String, cwd: String },
    Bind { model: String, effort: String, resume: Option<String> },
    Connect {
        provider: String,
        cwd: String,
        model: String,
        effort: String,
        resume: Option<String>,
    },
    Prompt {
        attempt_id: String,
        text: String,
        model: String,
        effort: String,
        expected_mode: String,
    },
    SlashPrompt {
        attempt_id: String,
        text: String,
        reference: String,
        model: String,
        effort: String,
        expected_mode: String,
    },
    /// The sealed E1 memo. The actor composes it with `text` only after the
    /// fence check at `turn/start` serialization; a stale memo is dropped whole.
    PromptWithMemo {
        attempt_id: String,
        text: String,
        memo: crate::handoff::E1Admission,
        fence: E1Fence,
        mark: Option<fractal_mem::E1WithdrawalMark>,
        expected_thread_id: String,
        gate: Arc<Mutex<()>>,
        model: String,
        effort: String,
        expected_mode: String,
    },
    /// Every production ordinary GUI/TUI write: one identity/fence even when
    /// memo and mark are both absent.
    PromptInput {
        attempt_id: String,
        text: String,
        memo: Option<crate::handoff::E1Admission>,
        mark: Option<fractal_mem::E1WithdrawalMark>,
        fence: E1Fence,
        input: InputIdentity,
        model: String,
        effort: String,
        expected_mode: String,
    },
    /// A withdrawal mark without an admitted memo. The mark is metadata for the
    /// exact ACK; its text is composed by the actor.
    PromptWithMark {
        attempt_id: String,
        text: String,
        mark: fractal_mem::E1WithdrawalMark,
        expected_thread_id: String,
        gate: Arc<Mutex<()>>,
        model: String,
        effort: String,
        expected_mode: String,
    },
    Cancel {
        attempt_id: String,
    },
    SetConfig {
        model: String,
        effort: String,
    },
    ModelSelected {
        model: String,
    },
    Permission {
        id: String,
        option: String,
    },
    SetMode {
        mode_id: String,
    },
    Disconnect,
    Retire { attempt_id: String },
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct OfferedCommand {
    pub id: String,
    pub name: String,
    pub description: String,
    pub input_hint: Option<String>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct OfferedMode {
    pub id: String,
    pub name: String,
    pub description: String,
}

pub fn event_channel() -> (crate::queue::Sender<Event>, crate::queue::Receiver<Event>) {
    crate::queue::channel(2048, 32 * 1024 * 1024, crate::queue::serialized_cost,
        |_| Event::Disconnected("native event queue overflow; partial state unknown, no replay".into()))
}

#[derive(Debug, Default)]
struct E1FenceState {
    owner_epoch: AtomicU64,
    client_generation: AtomicU64,
    context_generation: AtomicU64,
}

/// A small local fence shared by the host and the native actor. The host sets
/// the identity for the accepted input and bumps `memory_epoch` on every rule
/// commit/withdraw; the actor re-checks the sealed admission at the actual
/// `turn/start` serialization. This is the short final admission boundary.
#[derive(Clone, Debug)]
pub struct E1Fence {
    state: Arc<E1FenceState>,
    /// Owner-wide memory epoch. Every tab of the same authority shares this
    /// value, so a withdrawal in one tab invalidates a memo queued in another.
    memory_epoch: Arc<AtomicU64>,
    /// Irreversible Closing fence. Once set, no queued ordinary input may write.
    closing: Arc<AtomicBool>,
    /// Serializes a rule commit + epoch publication with the actor's final
    /// fence check + input serialization + bounded transport write.
    gate: Arc<Mutex<()>>,
    home: Option<PathBuf>,
}

/// Identity captured for every ordinary GUI/TUI write. It is deliberately
/// independent from optional memo/mark preparation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputIdentity {
    pub attempt_id: String,
    pub owner_epoch: u64,
    pub client_generation: u64,
    pub context_generation: u64,
    pub connection_id: String,
    pub thread_id: String,
}

impl E1Fence {
    pub fn new(home: Option<PathBuf>) -> Self {
        Self::with_epoch_gate(
            home,
            Arc::new(AtomicU64::new(0)),
            Arc::new(Mutex::new(())),
        )
    }

    pub fn with_epoch(home: Option<PathBuf>, memory_epoch: Arc<AtomicU64>) -> Self {
        Self::with_epoch_gate(home, memory_epoch, Arc::new(Mutex::new(())))
    }

    pub fn with_epoch_gate(
        home: Option<PathBuf>,
        memory_epoch: Arc<AtomicU64>,
        gate: Arc<Mutex<()>>,
    ) -> Self {
        Self {
            state: Arc::new(E1FenceState::default()),
            memory_epoch,
            closing: Arc::new(AtomicBool::new(false)),
            gate,
            home,
        }
    }

    pub fn set_closing(&self) {
        self.closing.store(true, Ordering::SeqCst);
    }

    pub fn is_closing(&self) -> bool {
        self.closing.load(Ordering::SeqCst)
    }

    /// Final write fence for every GUI/TUI ordinary input. Memory epoch is
    /// intentionally not part of this check: optional memo can be dropped
    /// while the ordinary input still belongs to its owner.
    pub fn check_input(&self, input: &InputIdentity) -> Result<(), String> {
        if self.is_closing() {
            return Err("input owner is Closing".into());
        }
        if input.attempt_id.trim().is_empty() {
            return Err("input attempt is missing".into());
        }
        if self.state.owner_epoch.load(Ordering::SeqCst) != input.owner_epoch {
            return Err("owner epoch changed after input admission".into());
        }
        if self.state.client_generation.load(Ordering::SeqCst) != input.client_generation {
            return Err("input generation changed after admission".into());
        }
        if self.state.context_generation.load(Ordering::SeqCst) != input.context_generation {
            return Err("context generation changed after admission".into());
        }
        Ok(())
    }

    pub fn gate(&self) -> Arc<Mutex<()>> {
        self.gate.clone()
    }

    pub fn set_identity(&self, owner_epoch: u64, client_generation: u64, context_generation: u64) {
        self.state.owner_epoch.store(owner_epoch, Ordering::SeqCst);
        self.state.client_generation.store(client_generation, Ordering::SeqCst);
        self.state.context_generation.store(context_generation, Ordering::SeqCst);
    }

    pub fn set_context_generation(&self, context_generation: u64) {
        self.state.context_generation.store(context_generation, Ordering::SeqCst);
    }

    /// The client that owned the accepted ordinary input has gone before the
    /// actor wrote the turn. A queued memo must no longer be admitted; the
    /// ordinary turn itself may still be written.
    pub fn invalidate_client(&self) {
        self.state.client_generation.store(0, Ordering::SeqCst);
    }

    pub fn client_generation(&self) -> u64 {
        self.state.client_generation.load(Ordering::SeqCst)
    }

    pub fn context_generation(&self) -> u64 {
        self.state.context_generation.load(Ordering::SeqCst)
    }

    pub fn bump_memory_epoch(&self) -> u64 {
        self.memory_epoch.fetch_add(1, Ordering::SeqCst).saturating_add(1)
    }

    pub fn memory_epoch(&self) -> u64 {
        self.memory_epoch.load(Ordering::SeqCst)
    }

    /// Fail closed unless the exact admitted identity is still current at the
    /// moment the actor serializes `turn/start`.
    pub fn check(&self, admission: &crate::handoff::E1Admission) -> Result<(), String> {
        if self.state.owner_epoch.load(Ordering::SeqCst) != admission.owner_epoch {
            return Err("owner epoch changed after admission".into());
        }
        if self.state.client_generation.load(Ordering::SeqCst) != admission.client_generation {
            return Err("client generation changed after admission".into());
        }
        if self.state.context_generation.load(Ordering::SeqCst) != admission.context_generation {
            return Err("context generation changed after admission".into());
        }
        if self.memory_epoch.load(Ordering::SeqCst) != admission.memory_epoch {
            return Err("memory revision changed or rule withdrawn after admission".into());
        }
        Ok(())
    }

    pub fn observe(&self, stage: &str, fields: Value) {
        if let Some(home) = &self.home {
            crate::handoff::e1_observe(home, stage, fields);
        }
    }
}

pub struct Backend {
    closed: AtomicBool,
    tx: SyncSender<Command>,
    join: Mutex<Option<JoinHandle<()>>>,
    diagnostics: Mutex<diagnostics::DiagInbox>,
}

impl Backend {
    #[cfg(test)]
    pub fn test_channel() -> (Self, Receiver<Command>) {
        let (tx, rx) = mpsc::sync_channel(32);
        let (_diag_tx, diag_rx) = diagnostics::diag_bus(1);
        (
            Self {
                closed: AtomicBool::new(false),
                tx,
                join: Mutex::new(None),
                diagnostics: Mutex::new(diag_rx),
            },
            rx,
        )
    }
    pub fn spawn(home: PathBuf, event_tx: crate::queue::Sender<Event>) -> Self {
        let (tx, rx) = mpsc::sync_channel(32);
        let (diag_tx, diag_rx) = diagnostics::diag_bus(diagnostics::UI_DIAG_CAPACITY);
        let join = thread::spawn(move || run(home, event_tx, rx, diag_tx));
        Self {
            closed: AtomicBool::new(false),
            tx,
            join: Mutex::new(Some(join)),
            diagnostics: Mutex::new(diag_rx),
        }
    }

    /// Diagnostics queued since the previous poll. Never blocks, and never
    /// removes native RPC events from the UI channel.
    pub fn poll_diagnostics(&self) -> diagnostics::DiagBatch {
        self.diagnostics
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .poll()
    }

    pub fn send(&self, cmd: Command) -> bool {
        !self.closed.load(Ordering::SeqCst) && self.tx.try_send(cmd).is_ok()
    }

    pub fn shutdown(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let _ = self.tx.try_send(Command::Disconnect);
        let join = self.join.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(join) = join {
            let deadline = Instant::now() + Duration::from_millis(500);
            while !join.is_finished() && Instant::now() < deadline { thread::sleep(Duration::from_millis(5)); }
            if join.is_finished() { let _ = join.join(); }
        }
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[derive(serde::Serialize)]
enum Wire {
    Json(u64, Value),
    /// A stdout record that exceeded the record limit. It is a protocol fact,
    /// not a diagnostic that may be dropped: the owner must end the open wait.
    Rejected { epoch: u64, bytes: u64 },
    /// A reader-side fact. It contains counters only; no native bytes.
    ReaderFault {
        epoch: u64,
        source: DiagSource,
        lines: u64,
        invalid_json: u64,
        invalid_utf8: u64,
        oversized: u64,
        bytes: u64,
        read_error: bool,
    },
    Closed(u64),
}

fn wire_channel() -> (crate::queue::Sender<Wire>, crate::queue::Receiver<Wire>) {
    crate::queue::channel(2048, 32 * 1024 * 1024, crate::queue::serialized_cost, |wire| {
        let epoch = match wire {
            Wire::Json(epoch, _) | Wire::Closed(epoch) => *epoch,
            Wire::Rejected { epoch, .. } | Wire::ReaderFault { epoch, .. } => *epoch,
        };
        Wire::Rejected { epoch, bytes: 32 * 1024 * 1024 }
    })
}

trait WireInbox { fn next_wire(&self) -> Result<Wire, mpsc::TryRecvError>; }
impl WireInbox for Receiver<Wire> {
    fn next_wire(&self) -> Result<Wire, mpsc::TryRecvError> { self.try_recv() }
}
impl WireInbox for crate::queue::Receiver<Wire> {
    fn next_wire(&self) -> Result<Wire, mpsc::TryRecvError> { self.try_recv() }
}

/// Measured adapter boundaries for one connection. All marks are optional:
/// an absent mark is reported as unknown, never as zero.
#[derive(Default)]
struct Timing {
    init_at: Option<Instant>,
    catalog_at: Option<Instant>,
    turn_at: Option<Instant>,
}

struct Proc {
    baseline_processes: Option<u32>,
    last_processes: Option<u32>,
    activity_checked: Instant,
    prepare_only: bool,
    prepared: bool,
    epoch: u64,
    child: OwnedProcess,
    stdin: BoundedWriter,
    closed: bool,
    spawned_at: Instant,
    spawn_ms: u64,
    dropped: Arc<AtomicU64>,
    /// Present only for the socket transport: this backend owns the exact
    /// socket file and the directory it created.
    socket_path: Option<PathBuf>,
    socket_endpoint: Option<String>,
    #[cfg(windows)]
    ws_writer: Option<Arc<Mutex<WsWriter>>>,
    #[cfg(windows)]
    ws_reader: Option<JoinHandle<()>>,
    ws_stop: Option<Arc<AtomicBool>>,
}

impl Proc {
    fn retire(&mut self) -> bool {
        self.closed=true;
        if let Some(stop) = &self.ws_stop { stop.store(true, Ordering::SeqCst); }
        #[cfg(windows)]
        if let Some(reader) = self.ws_reader.take() { let _ = reader.join(); }
        #[cfg(windows)]
        { self.ws_writer = None; }
        self.stdin.close();
        if self.child.kill_tree().is_err(){return false;}
        let deadline=Instant::now()+Duration::from_secs(2);
        loop {
            match self.child.active_process_count(){Ok(0)=>break,Err(_)=>return false,_=>{}}
            if Instant::now()>=deadline{return false;}
            thread::sleep(Duration::from_millis(10));
        }
        self.release_socket();
        true
    }
    fn observe_activity(&mut self,tx:&crate::queue::Sender<Event>,baseline:bool) {
        let active=self.child.active_process_count().ok();
        if baseline {self.baseline_processes=active.filter(|v|*v>0);}
        if baseline || active!=self.last_processes {
            let _=tx.send(Event::OwnedActivity{baseline:self.baseline_processes,active});
        }
        self.last_processes=active;self.activity_checked=Instant::now();
    }
    fn write(&mut self, msg: &Value) -> Result<(), String> {
        let mut text = serde_json::to_string(msg).map_err(|e| e.to_string())?;
        text.push('\n');
        #[cfg(windows)]
        if let Some(writer) = &self.ws_writer {
            // The socket write is synchronous: Ok means the frame was written,
            // not merely queued. The final E1 fence check happened immediately
            // before this call on the same actor.
            let mut writer = writer.lock().unwrap_or_else(|error| error.into_inner());
            return writer
                .send_line(text.trim_end_matches('\n'))
                .map_err(|error| format!("socket possibly sent; no retry: {error}"));
        }
        self.stdin.write(text.into_bytes(), Duration::from_secs(2))
            .map_err(|e| format!("stdin possibly sent; no retry: {e}"))
    }

    fn try_exit_code(&mut self) -> Option<i32> {
        // Both readers reached EOF. Give the OS a short bounded moment to make
        // the exit status observable; if it is still unknown, report only EOF.
        let deadline = Instant::now() + Duration::from_millis(100);
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => return status.code(),
                Ok(None) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(2));
                }
                _ => return None,
            }
        }
    }

    fn kill(&mut self) {
        if self.closed { return; }
        self.closed = true;
        if let Some(stop) = &self.ws_stop { stop.store(true, Ordering::SeqCst); }
        #[cfg(windows)]
        if let Some(reader) = self.ws_reader.take() { let _ = reader.join(); }
        #[cfg(windows)]
        { self.ws_writer = None; }
        self.stdin.close();
        let _ = self.child.kill_tree();
        self.release_socket();
    }

    fn release_socket(&mut self) {
        #[cfg(windows)]
        if let Some(path) = self.socket_path.take() {
            // Exact file, then the directory only if it is empty. A foreign
            // file in a reused path is never deleted.
            crate::native_socket::release_socket(&path);
        }
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        self.kill();
    }
}

enum Live {
    Codex(Codex),
    Acp(Acp),
}

impl Live {
    fn epoch(&self) -> u64 {
        match self {
            Live::Codex(c) => c.proc.epoch,
            Live::Acp(a) => a.proc.epoch,
        }
    }

    fn provider(&self) -> &str {
        match self {
            Live::Codex(_) => "codex",
            Live::Acp(a) => &a.provider,
        }
    }

    fn dropped(&self) -> &Arc<AtomicU64> {
        match self {
            Live::Codex(c) => &c.proc.dropped,
            Live::Acp(a) => &a.proc.dropped,
        }
    }

    fn turn_active(&self) -> bool {
        match self {
            Live::Codex(c) => c.busy || c.current_attempt.is_some(),
            Live::Acp(a) => a.busy || a.current_attempt.is_some(),
        }
    }

    fn kill(&mut self) {
        match self {
            Live::Codex(c) => c.proc.kill(),
            Live::Acp(a) => a.proc.kill(),
        }
    }
}

struct DiagEmitter {
    started: Instant,
    seq: u64,
    bus: diagnostics::DiagSender,
    #[cfg(test)]
    inbox: Option<diagnostics::DiagInbox>,
}

impl DiagEmitter {
    #[cfg(test)]
    fn new() -> Self {
        let (bus, inbox) = diagnostics::diag_bus(diagnostics::UI_DIAG_CAPACITY);
        Self {
            started: Instant::now(),
            seq: 0,
            bus,
            inbox: Some(inbox),
        }
    }

    fn from_bus(bus: diagnostics::DiagSender) -> Self {
        Self {
            started: Instant::now(),
            seq: 0,
            bus,
            #[cfg(test)]
            inbox: None,
        }
    }

    #[cfg(test)]
    fn drain(&mut self) -> Vec<Diagnostic> {
        self.inbox
            .as_ref()
            .map(|inbox| inbox.poll().events)
            .unwrap_or_default()
    }

    fn emit(&mut self, _tx: &crate::queue::Sender<Event>, mut event: Diagnostic) {
        event.schema = diagnostics::SCHEMA;
        event.seq = self.seq;
        self.seq = self.seq.wrapping_add(1);
        event.at_ms = self.started.elapsed().as_millis().min(u64::MAX as u128) as u64;
        event.provider = safe_provider(&event.provider);
        // Bounded and non-blocking. Native events stay on `tx`; a slow or
        // absent diagnostic consumer must not stall the backend.
        self.bus.push(event);
    }

    fn stage(
        &mut self,
        tx: &crate::queue::Sender<Event>,
        provider: &str,
        epoch: u64,
        stage: DiagStage,
        duration: Duration,
        attempt: Option<String>,
        completed: bool,
    ) {
        let event = diagnostics::stage_sample(provider, epoch, stage, duration, attempt, completed);
        self.emit(tx, event);
    }

    fn loss(&mut self, tx: &crate::queue::Sender<Event>, provider: &str, epoch: u64, lost: u64) {
        if lost == 0 {
            return;
        }
        let mut event = Diagnostic::new(provider, epoch);
        event.source = DiagSource::Unknown;
        event.set_kind(DiagKind::QueueLoss);
        event.lost = Some(lost);
        self.emit(tx, event);
    }
}

enum Pending {
    CodexInit,
    CodexAccount,
    CodexModels,
    CodexThread,
    CodexTurn,
    CodexInterrupt,
    AcpInit,
    AcpNew,
    AcpResume,
    AcpPrompt,
    AcpSetConfig,
    AcpSetMode,
}

/// Diagnostic identity is captured in the existing pending RPC entry before
/// writing stdin. Looking at current_attempt when a delayed reply arrives can
/// assign an old interrupt/configuration response to a newer attempt.
struct PendingRequest {
    kind: Pending,
    epoch: u64,
    attempt: Option<String>,
    /// Actual components of the `turn/start` request that was serialized.
    /// This is empty for non-turn RPCs and is the only source for exact ACK.
    components: Option<TurnComponents>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct TurnComponents {
    /// Memo that survived the final fence at the actual write.
    pub memo: Option<crate::handoff::E1Admission>,
    /// Withdrawal mark included in the actual input text.
    pub mark: Option<fractal_mem::E1WithdrawalMark>,
    /// Actual native thread that received the serialized request.
    pub thread_id: String,
    pub input_sha256: String,
    pub input_bytes: u64,
}

impl PendingRequest {
    fn capture(kind: Pending, epoch: u64, current_attempt: Option<String>) -> Self {
        Self::capture_with_components(kind, epoch, current_attempt, None)
    }

    fn capture_with_components(
        kind: Pending,
        epoch: u64,
        current_attempt: Option<String>,
        components: Option<TurnComponents>,
    ) -> Self {
        let attempt = if pending_stage(&kind) == DiagStage::Turn {
            current_attempt.filter(|attempt| !attempt.is_empty())
        } else {
            None
        };
        Self { kind, epoch, attempt, components }
    }
}

enum PermissionKind {
    CodexCommand { allowed: Vec<String> },
    CodexPermission { params: Value },
    Acp,
}

struct PermissionEntry {
    id: Value,
    kind: PermissionKind,
    method: String,
}

struct Codex {
    proc: Proc,
    cwd: String,
    next_id: i64,
    pending: HashMap<i64, PendingRequest>,
    thread_id: Option<String>,
    turn_id: Option<String>,
    current_attempt: Option<String>,
    busy: bool,
    cancel_pending: bool,
    cancel_deadline: Option<Instant>,
    selected_model: String,
    selected_effort: String,
    actual_model: String,
    actual_effort: String,
    resume: Option<String>,
    resume_attempted: bool,
    resume_fallback_done: bool,
    models: Vec<ModelChoice>,
    model_efforts: HashMap<String, Vec<Choice>>,
    permissions: HashMap<String, PermissionEntry>,
    timing: Timing,
    /// Captured by the next `turn/start` request and moved into its pending RPC.
    turn_components: Option<TurnComponents>,
}

struct Acp {
    proc: Proc,
    provider: String,
    cwd: String,
    next_id: i64,
    pending: HashMap<i64, PendingRequest>,
    session_id: Option<String>,
    current_attempt: Option<String>,
    busy: bool,
    cancel_pending: bool,
    cancel_deadline: Option<Instant>,
    selected_model: String,
    selected_effort: String,
    actual_model: String,
    actual_effort: String,
    resume: Option<String>,
    resume_id: Option<String>,
    models: Vec<ModelChoice>,
    efforts: Vec<Choice>,
    model_config_id: String,
    effort_config_id: String,
    config_options_present: bool,
    mode_config_id: String,
    actual_mode: String,
    mode_choices: Vec<OfferedMode>,
    mode_route: String,
    inflight_mode: Option<(i64,String,String)>,
    expected_mode: String,
    pending_prompt: Option<String>,
    pending_reference: Option<String>,
    pending_configs: VecDeque<(String, String)>,
    inflight_config: Option<(String, String)>,
    permissions: HashMap<String, PermissionEntry>,
    assistant_counter: u64,
    current_assistant: Option<String>,
    thought_counter: u64,
    current_thought: Option<String>,
    current_thought_text: String,
    tool_titles: HashMap<String, String>,
    timing: Timing,
}

fn close_live(l: &mut Live) {
    if let Live::Acp(a) = l {
        if let Some(session_id) = a.session_id.clone() {
            let id = a.next_id;
            a.next_id += 1;
            let _ = a.proc.write(&acp_message(json!({
                "id": id,
                "method": "session/close",
                "params": {"sessionId": session_id}
            })));
            // dsh flushes persistence during session/close; give it a bounded
            // moment before the process tree is terminated.
            thread::sleep(Duration::from_millis(750));
        }
    }
}

fn run(
    home: PathBuf,
    event_tx: crate::queue::Sender<Event>,
    rx: Receiver<Command>,
    diag_bus: diagnostics::DiagSender,
) {
    let (proto_tx, proto_rx) = wire_channel();
    let (diag_tx, diag_rx) = mpsc::sync_channel::<Wire>(DIAG_WIRE_CAPACITY);
    owner_loop(
        home,
        event_tx,
        rx,
        proto_tx,
        proto_rx,
        diag_tx,
        diag_rx,
        DiagEmitter::from_bus(diag_bus),
        None,
        0,
        Duration::ZERO,
    );
}

/// Owner thread. Protocol and diagnostic wires are drained in bounded batches
/// so a sustained reader cannot postpone Command/Stop. `pause_each` is zero in
/// production; tests use it to hold the owner on each protocol record.
fn owner_loop(
    home: PathBuf,
    event_tx: crate::queue::Sender<Event>,
    rx: Receiver<Command>,
    proto_tx: crate::queue::Sender<Wire>,
    proto_rx: crate::queue::Receiver<Wire>,
    diag_tx: SyncSender<Wire>,
    diag_rx: Receiver<Wire>,
    mut diag: DiagEmitter,
    mut live: Option<Live>,
    mut generation: u64,
    pause_each: Duration,
) {
    loop {
        let writer_fault = live.as_ref().is_some_and(|l| match l {
            Live::Codex(c) => c.proc.stdin.fault.get().is_some(),
            Live::Acp(a) => a.proc.stdin.fault.get().is_some(),
        });
        if event_tx.is_closed() || writer_fault {
            if let Some(mut connection) = live.take() {
                close_turn_unknown(&mut connection, &event_tx, &mut diag);
                connection.kill();
            }
            let _ = event_tx.send(Event::Disconnected("native writer/viewer lane closed; partial outcome unknown, no replay".into()));
            return;
        }
        // Diagnostic loss is counted per connection. An old epoch's counter is
        // not attributed to the new connection. Protocol records are not part
        // of this counter: they wait instead of being dropped.
        if let Some(l) = live.as_ref() {
            let lost = l.dropped().swap(0, Ordering::SeqCst);
            if lost > 0 {
                let provider = l.provider().to_string();
                let epoch = l.epoch();
                diag.loss(&event_tx, &provider, epoch, lost);
            }
        }
        // Diagnostics first so a final stderr/invalid-stdout counter queued
        // during the stdout grace is applied before Closed retires `live`.
        let diag_n = drain_wires(
            &diag_rx,
            DRAIN_BUDGET,
            &mut live,
            &mut diag,
            &event_tx,
            Duration::ZERO,
        );
        let proto_n = drain_wires(
            &proto_rx,
            DRAIN_BUDGET,
            &mut live,
            &mut diag,
            &event_tx,
            pause_each,
        );

        if let Some(l) = live.as_mut() {
            let deadline = match l {
                Live::Codex(c) => c.cancel_deadline,
                Live::Acp(a) => a.cancel_deadline,
            };
            if let Some(d) = deadline {
                if Instant::now() >= d {
                    let attempt_id = match l {
                        Live::Codex(c) => {
                            c.cancel_deadline = None;
                            c.current_attempt.clone().unwrap_or_default()
                        }
                        Live::Acp(a) => {
                            a.cancel_deadline = None;
                            a.current_attempt.clone().unwrap_or_default()
                        }
                    };
                    let _ = event_tx.send(Event::StopUnknown { attempt_id });
                }
            }
        }

        let saturated = proto_n == DRAIN_BUDGET || diag_n == DRAIN_BUDGET;
        if let Some(actor)=live.as_mut() {
            let proc=match actor {Live::Codex(c)=>&mut c.proc,Live::Acp(a)=>&mut a.proc};
            if proc.activity_checked.elapsed()>=Duration::from_millis(200){proc.observe_activity(&event_tx,false);}
        }
        let wait = if saturated {
            Duration::ZERO
        } else {
            Duration::from_millis(25)
        };
        match rx.recv_timeout(wait) {
            Ok(Command::Disconnect) => {
                if let Some(mut l) = live.take() {
                    close_live(&mut l);
                    l.kill();
                }
                return;
            }
            Ok(cmd) => {
                let (cmd,prepare_only)=match cmd {
                    Command::Prepare{provider,cwd}=>(Command::Connect{provider,cwd,model:String::new(),effort:String::new(),resume:None},true),
                    other=>(other,false),
                };

                if let Command::Connect {
                    provider,
                    cwd,
                    model,
                    effort,
                    resume,
                } = cmd
                {
                    if let Some(mut old) = live.take() {
                        close_live(&mut old);
                        old.kill();
                    }
                    generation = generation.wrapping_add(1);
                    let _ = event_tx.send(Event::ConnectionEpoch(generation));
                    let dropped_readers = Arc::new(AtomicU64::new(0));
                    match start_live(
                        &provider,
                        &cwd,
                        &model,
                        &effort,
                        resume,
                        generation,
                        &home,
                        &proto_tx,
                        &diag_tx,
                        &dropped_readers,
                        &event_tx,
                        &mut diag,
                    ) {
                        Ok(mut l) => {
                            match &mut l {Live::Codex(c)=>c.proc.prepare_only=prepare_only,Live::Acp(a)=>a.proc.prepare_only=prepare_only}
                            live=Some(l);
                        },
                        Err(e) => {
                            let _ = event_tx.send(Event::Error(e));
                        }
                    }
                } else if let Some(l) = live.as_mut() {
                    handle_command(l, cmd, &event_tx, &mut diag);
                } else {
                    match cmd {
                        Command::Retire{attempt_id}=>{
                            // No owned process remains in this backend instance.
                            let _=event_tx.send(Event::Retired{attempt_id,confirmed:true});
                        }
                        Command::Prompt { attempt_id, .. } => {
                            let _ = event_tx.send(Event::Error(
                                "подключение не установлено; ход не отправлен".into(),
                            ));
                            let _ = event_tx.send(Event::TurnDone {
                                attempt_id,
                                status: "failed".into(),
                                detail: "нет подключения".into(),
                            });
                        }
                        Command::Cancel { .. } => {
                            let _ = event_tx.send(Event::Notice("нет активного хода".into()));
                        }
                        _ => {}
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                if let Some(mut l) = live.take() {
                    close_live(&mut l);
                    l.kill();
                }
                return;
            }
        }
    }
}

fn drain_wires(
    rx: &impl WireInbox,
    budget: usize,
    live: &mut Option<Live>,
    diag: &mut DiagEmitter,
    event_tx: &crate::queue::Sender<Event>,
    pause_each: Duration,
) -> usize {
    let mut drained = 0;
    while drained < budget {
        match rx.next_wire() {
            Ok(wire) => {
                handle_wire(live, wire, diag, event_tx);
                drained += 1;
                if !pause_each.is_zero() {
                    thread::sleep(pause_each);
                }
            }
            Err(_) => break,
        }
    }
    drained
}

/// Apply one reader fact to the current connection. Old-epoch facts are
/// ignored; they can never change the new connection's state.
fn handle_wire(
    live: &mut Option<Live>,
    wire: Wire,
    diag: &mut DiagEmitter,
    event_tx: &crate::queue::Sender<Event>,
) {
    match wire {
        Wire::Json(epoch, value) => {
            if let Some(l) = live.as_mut() {
                if l.epoch() == epoch {
                    handle_json(l, value, event_tx, diag);
                }
            }
        }
        Wire::Rejected { epoch, bytes } => {
            let Some(l) = live.as_mut() else { return };
            if l.epoch() != epoch {
                return;
            }
            resolve_rejected(l, bytes, event_tx, diag);
            // Refuse this connection rather than letting an unobserved native
            // operation continue after its attempt and Stop target were lost.
            // Later frames from this epoch cannot report a complete result.
            *live = None;
        }
        Wire::ReaderFault {
            epoch,
            source,
            lines,
            invalid_json,
            invalid_utf8,
            oversized,
            bytes,
            read_error,
        } => {
            let Some(l) = live.as_ref() else { return };
            if l.epoch() != epoch {
                return;
            }
            let provider = l.provider().to_string();
            if read_error {
                let mut event = Diagnostic::new(&provider, epoch);
                event.stage = if l.turn_active() {
                    DiagStage::Turn
                } else {
                    DiagStage::Unknown
                };
                event.source = source;
                event.set_kind(DiagKind::ReadFailed);
                diag.emit(event_tx, event);
            }
            if source == DiagSource::Stdout
                && (invalid_json > 0 || invalid_utf8 > 0 || oversized > 0)
            {
                let mut event = Diagnostic::new(&provider, epoch);
                event.stage = DiagStage::Unknown;
                event.source = DiagSource::Stdout;
                event.set_kind(DiagKind::ProtocolInvalid);
                event.lines = Some(invalid_json.saturating_add(invalid_utf8).saturating_add(oversized));
                event.bytes = Some(bytes);
                diag.emit(event_tx, event);
            }
            if source == DiagSource::Stderr && (lines > 0 || bytes > 0) {
                let mut event = Diagnostic::new(&provider, epoch);
                event.stage = DiagStage::Unknown;
                event.source = DiagSource::Stderr;
                event.set_kind(DiagKind::ServiceOutput);
                event.lines = Some(lines);
                event.bytes = Some(bytes);
                diag.emit(event_tx, event);
            }
        }
        Wire::Closed(epoch) => {
            let Some(l) = live.as_mut() else { return };
            if l.epoch() != epoch {
                return;
            }
            let provider = l.provider().to_string();
            let stage = if l.turn_active() {
                DiagStage::Turn
            } else {
                DiagStage::Unknown
            };
            let exit = match l {
                Live::Codex(c) => c.proc.try_exit_code(),
                Live::Acp(a) => a.proc.try_exit_code(),
            };
            let mut eof = Diagnostic::new(&provider, epoch);
            eof.stage = stage;
            eof.source = DiagSource::Eof;
            eof.set_kind(DiagKind::Eof);
            diag.emit(event_tx, eof);
            if let Some(code) = exit {
                let mut exit_event = Diagnostic::new(&provider, epoch);
                exit_event.stage = DiagStage::Unknown;
                exit_event.source = DiagSource::Exit;
                exit_event.set_kind(DiagKind::Exit);
                exit_event.code = Some(code);
                diag.emit(event_tx, exit_event);
            }
            let _ = event_tx.send(Event::Disconnected(
                "процесс подключения завершился".into(),
            ));
            *live = None;
        }
    }
}

fn start_live(
    provider: &str,
    cwd: &str,
    model: &str,
    effort: &str,
    resume: Option<String>,
    epoch: u64,
    home: &Path,
    proto_tx: &crate::queue::Sender<Wire>,
    diag_tx: &SyncSender<Wire>,
    dropped_readers: &Arc<AtomicU64>,
    event_tx: &crate::queue::Sender<Event>,
    diag: &mut DiagEmitter,
) -> Result<Live, String> {
    let p = provider.to_ascii_lowercase();
    let _ = event_tx.send(Event::Status(format!("Запуск {p}…")));
    let proc = match spawn_proc(&p, cwd, epoch, home, proto_tx, diag_tx, dropped_readers) {
        Ok(proc) => proc,
        Err(error) => {
            let mut event = Diagnostic::new(&p, epoch);
            event.stage = DiagStage::Spawn;
            event.source = DiagSource::Spawn;
            event.set_kind(DiagKind::SpawnFailed);
            diag.emit(event_tx, event);
            return Err(error);
        }
    };
    if let Some(endpoint) = proc.socket_endpoint.clone() {
        let _ = event_tx.send(Event::Socket { endpoint });
    }
    diag.stage(
        event_tx,
        &p,
        epoch,
        DiagStage::Spawn,
        Duration::from_millis(proc.spawn_ms),
        None,
        true,
    );
    match p.as_str() {
        "codex" => {
            let mut c = Codex {
                proc,
                cwd: cwd.to_string(),
                next_id: 1,
                pending: HashMap::new(),
                thread_id: None,
                turn_id: None,
                current_attempt: None,
                busy: false,
                cancel_pending: false,
                cancel_deadline: None,
                selected_model: model.to_string(),
                selected_effort: effort.to_string(),
                actual_model: String::new(),
                actual_effort: String::new(),
                resume,
                resume_attempted: false,
                resume_fallback_done: false,
                models: Vec::new(),
                model_efforts: HashMap::new(),
                permissions: HashMap::new(),
                timing: Timing::default(),
                turn_components: None,
            };
            let params = json!({
                "clientInfo": {
                    "name": "fractal-window-prototype",
                    "title": null,
                    "version": env!("CARGO_PKG_VERSION")
                },
                "capabilities": null
            });
            send_codex_request(&mut c, "initialize", params, Pending::CodexInit)?;
            Ok(Live::Codex(c))
        }
        "grok" | "dsh" => {
            let mut a = Acp {
                proc,
                provider: p.clone(),
                cwd: cwd.to_string(),
                next_id: 1,
                pending: HashMap::new(),
                session_id: None,
                current_attempt: None,
                busy: false,
                cancel_pending: false,
                cancel_deadline: None,
                selected_model: model.to_string(),
                selected_effort: effort.to_string(),
                actual_model: String::new(),
                actual_effort: String::new(),
                resume_id: resume.clone(),
                resume,
                models: Vec::new(),
                efforts: Vec::new(),
                model_config_id: "model".into(),
                effort_config_id: "reasoning_effort".into(),
                config_options_present:false,mode_config_id:String::new(),actual_mode:String::new(),mode_choices:Vec::new(),mode_route:String::new(),inflight_mode:None,expected_mode:String::new(),
                pending_prompt: None,
                pending_reference: None,
                pending_configs: VecDeque::new(),
                inflight_config: None,
                permissions: HashMap::new(),
                assistant_counter: 0,
                current_assistant: None,
                thought_counter: 0,
                current_thought: None,
                current_thought_text: String::new(),
                tool_titles: HashMap::new(),
                timing: Timing::default(),
            };
            let params = json!({
                "protocolVersion": 1,
                "clientCapabilities": {
                    "fs": {"readTextFile": false, "writeTextFile": false},
                    "terminal": false
                },
                "clientInfo": {
                    "name": "fractal-window-prototype",
                    "version": env!("CARGO_PKG_VERSION")
                }
            });
            send_acp_request(&mut a, "initialize", params, Pending::AcpInit)?;
            Ok(Live::Acp(a))
        }
        _ => Err(format!("неизвестный провайдер: {provider}")),
    }
}

fn parse_launch_arg(args: &[String], name: &str) -> Option<String> {
    let prefix = format!("{name}=");
    for (i, arg) in args.iter().enumerate() {
        if let Some(value) = arg.strip_prefix(&prefix) {
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
        if arg == name {
            return args.get(i + 1).cloned();
        }
    }
    None
}

fn codex_profile_from(
    args: &[String],
    fractal_home: Option<&str>,
    inherited_home: Option<&str>,
) -> String {
    parse_launch_arg(args, "--codex-home")
        .filter(|value| !value.is_empty())
        .or_else(|| fractal_home.filter(|value| !value.is_empty()).map(str::to_string))
        .or_else(|| inherited_home.filter(|value| !value.is_empty()).map(str::to_string))
        .unwrap_or_else(|| "default".into())
}

fn codex_profile(args: &[String]) -> String {
    let fractal = std::env::var("FRACTAL_CODEX_HOME").ok();
    let inherited = std::env::var("CODEX_HOME").ok();
    codex_profile_from(args, fractal.as_deref(), inherited.as_deref())
}

fn codex_executable() -> String {
    if let Ok(executable) = std::env::var("FRACTAL_CODEX_EXE") {
        if !executable.is_empty() {
            return executable;
        }
    }
    if let Some(found) = crate::install::find_executable("codex.exe") {
        return found.to_string_lossy().into_owned();
    }
    let fallback = std::env::var("FRACTAL_CODEX_CMD").unwrap_or_default();
    if !fallback.is_empty() && Path::new(&fallback).is_file() {
        return fallback;
    }
    if let Some(found) = crate::install::find_executable("codex.cmd") {
        return found.to_string_lossy().into_owned();
    }
    String::new()
}

fn grok_executable() -> String {
    std::env::var("FRACTAL_GROK_EXE")
        .ok()
        .filter(|value| !value.is_empty())
        .or_else(|| crate::install::find_executable("grok.exe").map(|p| p.to_string_lossy().into_owned()))
        .unwrap_or_default()
}

fn dsh_executable() -> String {
    std::env::var("FRACTAL_DSH_CMD")
        .ok()
        .filter(|value| !value.is_empty())
        .or_else(|| {
            crate::install::find_executable("dsh.cmd")
                .or_else(|| crate::install::find_executable("dsh.exe"))
                .map(|p| p.to_string_lossy().into_owned())
        })
        .unwrap_or_default()
}

// Select the native profile only for the Codex child. The child gets an
// explicit profile only for argv/FRACTAL_CODEX_HOME; inherited CODEX_HOME is
// left untouched. Mutating the parent env or other providers is forbidden.
fn configure_codex_home(
    cmd: &mut ProcessCommand, provider: &str, args: &[String], configured: Option<OsString>,
) {
    if provider != "codex" { return; }
    let home = parse_launch_arg(args, "--codex-home")
        .filter(|value| !value.is_empty())
        .map(OsString::from)
        .or_else(|| configured.filter(|value| !value.is_empty()));
    if let Some(home) = home {
        cmd.env("CODEX_HOME", home);
    }
}

/// One launch identity selector for spawn, binding and provider.status. The
/// profile order is argv `--codex-home` > `FRACTAL_CODEX_HOME` > inherited
/// `CODEX_HOME` > `default`; Codex executable fallback is shared too.
pub fn provider_identity_with_args(provider: &str, args: &[String]) -> (String, String) {
    match provider {
        "codex" => (codex_executable(), codex_profile(args)),
        "grok" => {
            (grok_executable(), "none".into())
        }
        "dsh" => {
            (dsh_executable(), "acp".into())
        }
        _ => (String::new(), String::new()),
    }
}

/// Executable path and profile selector for this host lifetime. The profile
/// value is the selector string, never profile or auth contents.
pub fn provider_identity(provider: &str) -> (String, String) {
    provider_identity_with_args(provider, &std::env::args().collect::<Vec<_>>())
}

/// Actual executable/profile a read-only provider.status observation refers to.
pub fn provider_status_identity(provider: &str) -> (String, String) {
    provider_identity(provider)
}

/// Prepare-only fact for a provider that has no independent warm stage.
/// Checking the executable does not spawn it and does not create a session.
pub fn prepare_only_cause(provider: &str) -> String {
    if !crate::model::PROVIDERS.contains(&provider) {
        return format!("{provider}:unsupported-provider");
    }
    let (exe, profile) = provider_identity(provider);
    if exe.is_empty() || !Path::new(&exe).is_file() {
        return "prepare-only: executable missing; no session created; auth unknown".into();
    }
    format!("prepare-only-unsupported: connect would create a native session; executable present; profile {profile}; no model turn; auth unknown")
}

fn spawn_proc(
    provider: &str,
    cwd: &str,
    epoch: u64,
    home: &Path,
    proto_tx: &crate::queue::Sender<Wire>,
    diag_tx: &SyncSender<Wire>,
    dropped_readers: &Arc<AtomicU64>,
) -> Result<Proc, String> {
    let socket_mode = std::env::var("FRACTAL_CODEX_SOCKET")
        .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let mut cmd = match provider {
        "codex" => {
            let exe = codex_executable();
            if !Path::new(&exe).is_file() {
                return Err(format!("Codex CLI не найден: {exe}"));
            }
            let mut c = ProcessCommand::new(exe);
            if socket_mode { c.arg("app-server"); }
            else { c.args(["app-server", "--listen", "stdio://"]); }
            c
        }
        "grok" => {
            let exe = grok_executable();
            if !Path::new(&exe).is_file() {
                return Err(format!("Grok CLI не найден: {exe}; set FRACTAL_GROK_EXE or install grok on PATH"));
            }
            let mut c = ProcessCommand::new(exe);
            c.args(["agent", "--no-leader", "stdio"]);
            c
        }
        "dsh" => {
            let script = dsh_executable();
            if !Path::new(&script).is_file() {
                return Err(format!("dsh CLI не найден: {script}; set FRACTAL_DSH_CMD or install dsh on PATH"));
            }
            let mut c = ProcessCommand::new("cmd.exe");
            c.arg("/c").arg(&script).args(["--profile", "acp"]);
            if std::env::var_os("DSH_HOME").is_none() {
                if let Some(home) = crate::install::find_dir("dsh-home") {
                    c.env("DSH_HOME", home);
                }
            }
            c
        }
        _ => return Err(format!("неизвестный провайдер: {provider}")),
    };

    configure_codex_home(&mut cmd, provider, &std::env::args().collect::<Vec<_>>(),
        std::env::var_os("FRACTAL_CODEX_HOME"));
    cmd.current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    #[cfg(windows)]
    if provider == "codex" && socket_mode {
        return spawn_codex_socket(cmd, provider, cwd, epoch, home, proto_tx, diag_tx, dropped_readers);
    }
    spawn_command(cmd, provider, cwd, epoch, home, proto_tx, diag_tx, dropped_readers)
}

/// Spawn an already configured command and attach the two bounded readers.
/// Kept separate from provider selection so synthetic tests exercise the same
/// reader/owner path with their own harmless stdio peer.
fn spawn_command(
    cmd: ProcessCommand,
    provider: &str,
    cwd: &str,
    epoch: u64,
    home: &Path,
    proto_tx: &crate::queue::Sender<Wire>,
    diag_tx: &SyncSender<Wire>,
    dropped_readers: &Arc<AtomicU64>,
) -> Result<Proc, String> {
    let started = Instant::now();
    let program = resolve_image(cmd.get_program())?;
    let cwd_path = cmd.get_current_dir().map(PathBuf::from)
        .unwrap_or(std::env::current_dir().map_err(|e| e.to_string())?);
    let mut spec = NativeProcessSpec::new(program,
        std::fs::canonicalize(cwd_path).map_err(|e| format!("native cwd: {e}"))?);
    spec.args(cmd.get_args());
    for (key, value) in cmd.get_envs() {
        if let Some(value) = value { spec.env(key, value); }
        else { spec.env_remove(key); }
    }
    let mut child = OwnedProcess::spawn(&spec, provider)
        .map_err(|e| format!("не удалось запустить {provider}: {e}"))?;
    let spawn_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
    let Some(stdout) = child.take_stdout() else {
        return Err("no stdout".into());
    };
    let Some(stderr) = child.take_stderr() else {
        return Err("no stderr".into());
    };
    let Some(stdin) = child.take_stdin() else {
        return Err("no stdin".into());
    };

    // The common host never duplicates raw native stderr/auth/reasoning into
    // a transcript log, including when a legacy debug environment is inherited.
    let log = None;

    let stdout_tx = proto_tx.clone();
    let stdout_diag = diag_tx.clone();
    let stdout_dropped = dropped_readers.clone();
    thread::spawn(move || {
        pump_stdout(stdout, epoch, &stdout_tx, &stdout_diag, &stdout_dropped);
        // stdout EOF ends the native protocol. The grace waits for stderr's
        // final counters, not for the stderr handle to close.
        finish_stdout(epoch, stdout_tx);
    });
    let stderr_diag = diag_tx.clone();
    let stderr_dropped = dropped_readers.clone();
    thread::spawn(move || {
        pump_stderr(stderr, epoch, &stderr_diag, &stderr_dropped, log);
        // stderr EOF is not the end of the native protocol. Do not send Closed
        // and do not retire or kill the child from this reader.
    });

    Ok(Proc {
        prepare_only:false,prepared:false,baseline_processes:None,last_processes:None,activity_checked:Instant::now(),
        epoch,
        child,
        stdin: BoundedWriter::spawn_with_limit(stdin, crate::attachments::NATIVE_STDIN_FRAME_BYTES),
        closed: false,
        spawned_at: Instant::now(),
        spawn_ms,
        dropped: dropped_readers.clone(),
        socket_path: None,
        #[cfg(windows)] ws_writer: None,
        #[cfg(windows)] ws_reader: None,
        socket_endpoint: None,
        ws_stop: None,
    })
}

/// The exact Codex app-server on a private Windows AF_UNIX socket. The WS
/// reader and writer share one connection; the reader holds the lock only for
/// a bounded idle timeout, so writes are never permanently starved.
#[cfg(windows)]
struct WsWriter {
    shared: crate::native_socket::SharedWs,
    buffer: Vec<u8>,
}

#[cfg(windows)]
impl WsWriter {
    fn send_line(&mut self, text: &str) -> Result<(), String> {
        self.shared.send_text(text)
    }
}

#[cfg(windows)]
impl std::io::Write for WsWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.buffer.extend_from_slice(buf);
        while let Some(position) = self.buffer.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=position).collect();
            let text = std::str::from_utf8(&line[..line.len() - 1])
                .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
            self.shared.send_text(text).map_err(std::io::Error::other)?;
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(windows)]
fn spawn_codex_socket(
    cmd: ProcessCommand,
    provider: &str,
    cwd: &str,
    epoch: u64,
    home: &Path,
    proto_tx: &crate::queue::Sender<Wire>,
    diag_tx: &SyncSender<Wire>,
    dropped_readers: &Arc<AtomicU64>,
) -> Result<Proc, String> {
    use crate::native_socket::{self, SharedWs};
    let started = Instant::now();
    let socket_path = native_socket::prepare_socket_for(home, epoch)?;
    let url = native_socket::socket_url(&socket_path);
    let fail_cleanup = |child: &mut fractal_control::process::OwnedProcess| {
        let _ = child.kill_tree();
        native_socket::release_socket(&socket_path);
    };
    let program = resolve_image(cmd.get_program())?;
    let cwd_path = cmd
        .get_current_dir()
        .map(PathBuf::from)
        .unwrap_or(std::env::current_dir().map_err(|error| error.to_string())?);
    let mut spec = NativeProcessSpec::new(
        program,
        std::fs::canonicalize(cwd_path).map_err(|error| format!("native cwd: {error}"))?,
    );
    spec.args(["app-server".to_string(), "--listen".to_string(), url.clone()]);
    for (key, value) in cmd.get_envs() {
        if let Some(value) = value { spec.env(key, value); }
        else { spec.env_remove(key); }
    }
    let mut child = OwnedProcess::spawn(&spec, provider)
        .map_err(|error| format!("не удалось запустить {provider}: {error}"))?;
    let spawn_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
    if let Some(mut stdout) = child.take_stdout() {
        thread::spawn(move || {
            let mut buffer = [0_u8; 4096];
            while stdout.read(&mut buffer).map(|read| read > 0).unwrap_or(false) {}
        });
    }
    if let Some(stderr) = child.take_stderr() {
        let stderr_diag = diag_tx.clone();
        let stderr_dropped = dropped_readers.clone();
        thread::spawn(move || {
            pump_stderr(stderr, epoch, &stderr_diag, &stderr_dropped, None);
        });
    }
    let _ = child.take_stdin();

    let deadline = Instant::now() + Duration::from_secs(10);
    while !socket_path.exists() {
        if child.try_wait().ok().flatten().is_some() {
            fail_cleanup(&mut child);
            return Err("codex app-server exited before publishing its socket".into());
        }
        if Instant::now() >= deadline {
            fail_cleanup(&mut child);
            return Err(format!("socket not published within 10s: {}", socket_path.display()));
        }
        thread::sleep(Duration::from_millis(25));
    }
    let shared = loop {
        match SharedWs::connect(&socket_path, Duration::from_millis(60)) {
            Ok(shared) => break shared,
            Err(error) if Instant::now() < deadline => {
                let _ = error;
                thread::sleep(Duration::from_millis(25));
            }
            Err(error) => {
                fail_cleanup(&mut child);
                return Err(format!("websocket attach failed: {error}"));
            }
        }
    };
    let stop = Arc::new(AtomicBool::new(false));
    let reader = shared.clone();
    let reader_stop = stop.clone();
    let proto = proto_tx.clone();
    let reader_handle = thread::spawn(move || loop {
        if reader_stop.load(Ordering::SeqCst) { break; }
        match reader.read_value() {
            Ok(Some(value)) => {
                if proto.send(Wire::Json(epoch, value)).is_err() { break; }
            }
            Ok(None) => {}
            Err(_) => {
                let _ = proto.send(Wire::Closed(epoch));
                break;
            }
        }
    });
    let writer = Arc::new(Mutex::new(WsWriter { shared: shared.clone(), buffer: Vec::new() }));
    // Confirm the WS client can actually receive before declaring the binding
    // ready; the first `initialize` follows through the same framed transport.
    Ok(Proc {
        prepare_only: false,
        prepared: false,
        baseline_processes: None,
        last_processes: None,
        activity_checked: Instant::now(),
        epoch,
        child,
        stdin: BoundedWriter::spawn_with_limit(
            WsWriter { shared: shared.clone(), buffer: Vec::new() },
            1024 * 1024,
        ),
        closed: false,
        spawned_at: Instant::now(),
        spawn_ms,
        dropped: dropped_readers.clone(),
        socket_path: Some(socket_path),
        socket_endpoint: Some(url),
        ws_writer: Some(writer),
        ws_reader: Some(reader_handle),
        ws_stop: Some(stop),
    })
}

fn resolve_image(program: &std::ffi::OsStr) -> Result<PathBuf, String> {
    let path = PathBuf::from(program);
    if path.is_absolute() && path.is_file() { return Ok(path); }
    if path.components().count() > 1 {
        return std::fs::canonicalize(path).map_err(|e| format!("native image: {e}"));
    }
    for dir in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
        for suffix in ["", ".exe", ".cmd", ".bat"] {
            let candidate = dir.join(format!("{}{suffix}", program.to_string_lossy()));
            if candidate.is_file() { return std::fs::canonicalize(candidate).map_err(|e| format!("native image: {e}")); }
        }
    }
    Err("native executable was not found on PATH".into())
}

fn finish_stdout(epoch: u64, tx: crate::queue::Sender<Wire>) {
    thread::spawn(move || {
        thread::sleep(READER_CLOSE_GRACE);
        // Closed is lifecycle, not a droppable diagnostic.
        // If the owner is gone the send fails and this thread exits.
        let _ = tx.send(Wire::Closed(epoch));
    });
}

/// Preserve the native protocol path without introducing a pipe/queue wait cycle.
fn send_proto(tx: &crate::queue::Sender<Wire>, wire: Wire) -> bool {
    tx.send(wire).is_ok()
}

/// Diagnostic records may be dropped. The drop is counted; the reader does not
/// block, so a full diagnostic queue cannot stall native RPC.
fn send_diag(tx: &SyncSender<Wire>, wire: Wire, dropped: &AtomicU64) -> bool {
    match tx.try_send(wire) {
        Ok(()) => true,
        Err(mpsc::TrySendError::Full(_)) => {
            dropped.fetch_add(1, Ordering::SeqCst);
            false
        }
        Err(mpsc::TrySendError::Disconnected(_)) => false,
    }
}

enum LineEvent<'a> {
    Line(&'a [u8]),
    Oversized { bytes: u64 },
}

/// Fixed-capacity newline accumulator. It never grows past `limit`; a line
/// that exceeds the limit is drained without being retained.
struct LineBuffer {
    buf: Vec<u8>,
    limit: usize,
    discarding: bool,
    discarded: u64,
}

impl LineBuffer {
    fn new(limit: usize) -> Self {
        Self {
            buf: Vec::with_capacity(limit.min(8192)),
            limit,
            discarding: false,
            discarded: 0,
        }
    }

    fn feed<F>(&mut self, data: &[u8], mut on_event: F)
    where
        F: for<'a> FnMut(LineEvent<'a>),
    {
        for &byte in data {
            if byte == b'\n' {
                if self.discarding {
                    on_event(LineEvent::Oversized { bytes: self.discarded });
                    self.discarding = false;
                    self.discarded = 0;
                } else {
                    let mut end = self.buf.len();
                    if end > 0 && self.buf[end - 1] == b'\r' {
                        end -= 1;
                    }
                    on_event(LineEvent::Line(&self.buf[..end]));
                    self.buf.clear();
                }
            } else if self.discarding {
                self.discarded = self.discarded.saturating_add(1);
            } else if self.buf.len() < self.limit {
                self.buf.push(byte);
            } else {
                // Drop the already accumulated prefix too: keeping a partial
                // oversized line has no diagnostic value. Count the prefix and
                // the overflowing byte honestly.
                let prefix = self.buf.len() as u64;
                self.buf.clear();
                self.discarding = true;
                self.discarded = prefix.saturating_add(1);
            }
        }
    }

    fn finish<F>(&mut self, mut on_event: F)
    where
        F: for<'a> FnMut(LineEvent<'a>),
    {
        if self.discarding {
            on_event(LineEvent::Oversized { bytes: self.discarded });
            self.discarding = false;
            self.discarded = 0;
        } else if !self.buf.is_empty() {
            let mut end = self.buf.len();
            if end > 0 && self.buf[end - 1] == b'\r' {
                end -= 1;
            }
            on_event(LineEvent::Line(&self.buf[..end]));
        }
        self.buf.clear();
    }
}

#[derive(Default)]
struct ReaderFaults {
    lines: u64,
    invalid_json: u64,
    invalid_utf8: u64,
    oversized: u64,
    bytes: u64,
    read_error: bool,
}

impl ReaderFaults {
    fn any(&self) -> bool {
        self.lines > 0 || self.bytes > 0 || self.read_error
    }

    fn wire(&self, epoch: u64, source: DiagSource) -> Wire {
        Wire::ReaderFault {
            epoch,
            source,
            lines: self.lines,
            invalid_json: self.invalid_json,
            invalid_utf8: self.invalid_utf8,
            oversized: self.oversized,
            bytes: self.bytes,
            read_error: self.read_error,
        }
    }

    fn reset(&mut self) {
        *self = Self::default();
    }
}

fn report_faults(
    tx: &SyncSender<Wire>,
    dropped: &AtomicU64,
    epoch: u64,
    source: DiagSource,
    faults: &mut ReaderFaults,
    last_report: &mut Instant,
    force: bool,
) {
    if !faults.any() {
        return;
    }
    let due = force || last_report.elapsed() >= READER_REPORT_INTERVAL;
    if !due {
        return;
    }
    let wire = faults.wire(epoch, source);
    let sent = send_diag(tx, wire, dropped);
    if sent {
        faults.reset();
        *last_report = Instant::now();
    }
}

fn pump_stdout<R: Read>(
    mut reader: R,
    epoch: u64,
    proto: &crate::queue::Sender<Wire>,
    diag: &SyncSender<Wire>,
    dropped: &AtomicU64,
) {
    let mut line = LineBuffer::new(STDOUT_RECORD_LIMIT);
    let mut faults = ReaderFaults::default();
    let mut last_report = Instant::now();
    let mut buf = [0u8; 16 * 1024];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                line.feed(&buf[..n], |event| match event {
                    LineEvent::Line(bytes) => {
                        let text = std::str::from_utf8(bytes).ok();
                        let Some(text) = text else {
                            faults.lines = faults.lines.saturating_add(1);
                            faults.invalid_utf8 = faults.invalid_utf8.saturating_add(1);
                            faults.bytes = faults.bytes.saturating_add(bytes.len() as u64);
                            return;
                        };
                        let text = text.trim();
                        if text.is_empty() {
                            return;
                        }
                        match serde_json::from_str::<Value>(text) {
                            Ok(value) => {
                                let _ = send_proto(proto, Wire::Json(epoch, value));
                            }
                            Err(_) => {
                                faults.lines = faults.lines.saturating_add(1);
                                faults.invalid_json = faults.invalid_json.saturating_add(1);
                                faults.bytes = faults.bytes.saturating_add(bytes.len() as u64);
                            }
                        }
                    }
                    LineEvent::Oversized { bytes } => {
                        // The record is drained and explicitly rejected. The
                        // owner ends any open wait instead of leaving it pending.
                        let _ = send_proto(proto, Wire::Rejected { epoch, bytes });
                    }
                });
                report_faults(diag, dropped, epoch, DiagSource::Stdout, &mut faults,
                    &mut last_report, false);
            }
            Err(_) => {
                faults.read_error = true;
                break;
            }
        }
    }
    line.finish(|event| match event {
        LineEvent::Line(bytes) => {
            if let Ok(text) = std::str::from_utf8(bytes) {
                let text = text.trim();
                if !text.is_empty() {
                    if let Ok(value) = serde_json::from_str::<Value>(text) {
                        let _ = send_proto(proto, Wire::Json(epoch, value));
                    } else {
                        faults.lines = faults.lines.saturating_add(1);
                        faults.invalid_json = faults.invalid_json.saturating_add(1);
                        faults.bytes = faults.bytes.saturating_add(bytes.len() as u64);
                    }
                }
            } else {
                faults.lines = faults.lines.saturating_add(1);
                faults.invalid_utf8 = faults.invalid_utf8.saturating_add(1);
                faults.bytes = faults.bytes.saturating_add(bytes.len() as u64);
            }
        }
        LineEvent::Oversized { bytes } => {
            let _ = send_proto(proto, Wire::Rejected { epoch, bytes });
        }
    });
    report_faults(diag, dropped, epoch, DiagSource::Stdout, &mut faults, &mut last_report, true);
}

fn pump_stderr<R: Read>(
    mut reader: R,
    epoch: u64,
    diag: &SyncSender<Wire>,
    dropped: &AtomicU64,
    mut debug_log: Option<std::fs::File>,
) {
    let mut line = LineBuffer::new(STDERR_RECORD_LIMIT);
    let mut faults = ReaderFaults::default();
    let mut last_report = Instant::now();
    let mut buf = [0u8; 16 * 1024];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                line.feed(&buf[..n], |event| match event {
                    LineEvent::Line(bytes) => {
                        faults.lines = faults.lines.saturating_add(1);
                        faults.bytes = faults.bytes.saturating_add(bytes.len() as u64);
                        if let Some(f) = debug_log.as_mut() {
                            let _ = f.write_all(bytes);
                            let _ = f.write_all(b"\n");
                            let _ = f.flush();
                        }
                    }
                    LineEvent::Oversized { bytes } => {
                        faults.lines = faults.lines.saturating_add(1);
                        faults.oversized = faults.oversized.saturating_add(1);
                        faults.bytes = faults.bytes.saturating_add(bytes);
                    }
                });
                report_faults(diag, dropped, epoch, DiagSource::Stderr, &mut faults,
                    &mut last_report, false);
            }
            Err(_) => {
                faults.read_error = true;
                break;
            }
        }
    }
    line.finish(|event| match event {
        LineEvent::Line(bytes) => {
            faults.lines = faults.lines.saturating_add(1);
            faults.bytes = faults.bytes.saturating_add(bytes.len() as u64);
            if let Some(f) = debug_log.as_mut() {
                let _ = f.write_all(bytes);
                let _ = f.write_all(b"\n");
                let _ = f.flush();
            }
        }
        LineEvent::Oversized { bytes } => {
            faults.lines = faults.lines.saturating_add(1);
            faults.oversized = faults.oversized.saturating_add(1);
            faults.bytes = faults.bytes.saturating_add(bytes);
        }
    });
    report_faults(diag, dropped, epoch, DiagSource::Stderr, &mut faults, &mut last_report, true);
}

fn codex_message(msg: Value) -> Value {
    // Codex 0.167.1 uses a JSON-RPC-shaped envelope without the jsonrpc key.
    msg
}

fn acp_message(msg: Value) -> Value {
    let mut msg = msg;
    if let Value::Object(ref mut map) = msg {
        map.insert("jsonrpc".into(), json!("2.0"));
    }
    msg
}

fn send_codex_request(
    c: &mut Codex,
    method: &str,
    params: Value,
    pending: Pending,
) -> Result<(), String> {
    let id = c.next_id;
    c.next_id += 1;
    let components = c.turn_components.take();
    c.pending.insert(id, PendingRequest::capture_with_components(
        pending,
        c.proc.epoch,
        c.current_attempt.clone(),
        components,
    ));
    c.proc
        .write(&codex_message(json!({"id": id, "method": method, "params": params})))
}

fn send_codex_notification(c: &mut Codex, method: &str, params: Option<Value>) -> Result<(), String> {
    let mut msg = json!({"method": method});
    if let Some(p) = params {
        msg["params"] = p;
    }
    c.proc.write(&codex_message(msg))
}

fn send_acp_request(
    a: &mut Acp,
    method: &str,
    params: Value,
    pending: Pending,
) -> Result<(), String> {
    let id = a.next_id;
    a.next_id += 1;
    a.pending.insert(id, PendingRequest::capture(pending, a.proc.epoch, a.current_attempt.clone()));
    a.proc
        .write(&acp_message(json!({"id": id, "method": method, "params": params})))
}

fn send_acp_notification(a: &mut Acp, method: &str, params: Value) -> Result<(), String> {
    a.proc
        .write(&acp_message(json!({"method": method, "params": params})))
}

/// Compose independently optional E1 blocks with the ordinary request text.
/// A skipped memo or mark leaves the other block and the user text intact.
pub(crate) fn compose_turn_input(memo: Option<&str>, mark: Option<&str>, text: &str) -> String {
    let mut parts = Vec::new();
    if let Some(memo) = memo.filter(|value| !value.is_empty()) {
        parts.push(memo);
    }
    if let Some(mark) = mark.filter(|value| !value.is_empty()) {
        parts.push(mark);
    }
    if !text.is_empty() {
        parts.push(text);
    }
    parts.join("\n\n")
}

/// Validate the serialized turn against its actual carrier before a native
/// write is attempted. Stdio includes the newline; WebSocket sends JSON text.
pub(crate) fn admit_codex_input(
    frame: &crate::attachments::CodexStdioFrame<'_>,
    socket: bool,
) -> Result<usize, String> {
    if !socket {
        return crate::attachments::admit_codex_stdio_frame(frame);
    }
    #[cfg(windows)]
    {
        let line = crate::attachments::codex_stdio_frame(frame)?;
        let bytes = line.len() - 1;
        let config = tungstenite::protocol::WebSocketConfig::default();
        let limit = config.max_frame_size.unwrap_or(usize::MAX)
            .min(crate::native_bridge::DEFAULT_MAX_MESSAGE_BYTES);
        if bytes > limit {
            return Err(format!("Composed turn is {bytes} bytes; the local socket frame limit is {limit}."));
        }
        Ok(bytes)
    }
    #[cfg(not(windows))]
    { Err("This build has no native Codex socket route.".into()) }
}

fn e1_digest(text: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(text.as_bytes());
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn turn_failed(tx: &crate::queue::Sender<Event>, attempt_id: &str, detail: impl Into<String>) {
    let _ = tx.send(Event::TurnDone {
        attempt_id: attempt_id.to_string(),
        status: "failed".into(),
        detail: detail.into(),
    });
}

fn emit_write_failed(
    tx: &crate::queue::Sender<Event>,
    diag: &mut DiagEmitter,
    provider: &str,
    epoch: u64,
    stage: DiagStage,
    attempt: Option<String>,
) {
    let mut event = Diagnostic::new(provider, epoch);
    event.stage = stage;
    event.source = DiagSource::Stdin;
    event.attempt = attempt;
    event.set_kind(DiagKind::WriteFailed);
    diag.emit(tx, event);
}

fn handle_command(l: &mut Live, cmd: Command, tx: &crate::queue::Sender<Event>, diag: &mut DiagEmitter) {
    // The sealed memo is extracted before the ordinary router so every existing
    // command arm keeps its shape. Only the Codex prompt arm uses it.
    let mut e1_memo: Option<(crate::handoff::E1Admission, E1Fence)> = None;
    let mut e1_mark: Option<fractal_mem::E1WithdrawalMark> = None;
    let mut e1_expected_thread: Option<String> = None;
    let mut e1_gate: Option<Arc<Mutex<()>>> = None;
    let mut e1_input: Option<InputIdentity> = None;
    let mut e1_fence: Option<E1Fence> = None;
    let cmd = match cmd {
        Command::PromptInput { attempt_id, text, memo, mark, fence, input, model, effort, expected_mode } => {
            e1_memo = memo.map(|memo| (memo, fence.clone()));
            e1_mark = mark;
            e1_expected_thread = Some(input.thread_id.clone());
            e1_gate = Some(fence.gate());
            e1_input = Some(input);
            e1_fence = Some(fence);
            Command::Prompt { attempt_id, text, model, effort, expected_mode }
        }
        Command::PromptWithMemo { attempt_id, text, memo, fence, mark, expected_thread_id, gate, model, effort, expected_mode } => {
            e1_memo = Some((memo, fence));
            e1_mark = mark;
            e1_expected_thread = Some(expected_thread_id);
            e1_gate = Some(gate);
            Command::Prompt { attempt_id, text, model, effort, expected_mode }
        }
        Command::PromptWithMark { attempt_id, text, mark, expected_thread_id, gate, model, effort, expected_mode } => {
            e1_mark = Some(mark);
            e1_expected_thread = Some(expected_thread_id);
            e1_gate = Some(gate);
            Command::Prompt { attempt_id, text, model, effort, expected_mode }
        }
        other => other,
    };
    if let Command::Bind{model,effort,resume}=cmd {
        match l {
            Live::Codex(c)=>{
                if !c.proc.prepare_only {let _=tx.send(Event::Error("actor already has a native binding".into()));return;}
                c.selected_model=model;c.selected_effort=effort;c.resume=resume;c.proc.prepare_only=false;
                if c.proc.prepared {begin_codex_session(c,tx);}
            }
            Live::Acp(a)=>{
                if !a.proc.prepare_only {let _=tx.send(Event::Error("actor already has a native binding".into()));return;}
                a.selected_model=model;a.selected_effort=effort;a.resume_id=resume.clone();a.resume=resume;a.proc.prepare_only=false;
                if a.proc.prepared {begin_acp_session(a,tx);}
            }
        }
        return;
    }
    if let Command::Retire{attempt_id}=cmd {
        let confirmed=match l { Live::Codex(c)=>c.proc.retire(), Live::Acp(a)=>a.proc.retire() };
        let _=tx.send(Event::Retired{attempt_id,confirmed});
        return;
    }
    let cmd=match cmd {
        Command::SlashPrompt{attempt_id,text,reference,model,effort,expected_mode}=>{
            if let Live::Acp(a)=l { a.pending_reference=Some(reference); }
            else { turn_failed(tx,&attempt_id,"this native route has no advertised slash prompt path"); return; }
            Command::Prompt{attempt_id,text,model,effort,expected_mode}
        }
        command @ Command::Prompt{..}=>{ if let Live::Acp(a)=l { a.pending_reference=None; } command }
        command=>command,
    };
    match (l, cmd) {
        (
            Live::Codex(c),
            Command::Prompt {
                attempt_id,
                text,
                model,
                effort,
                expected_mode:_,
            },
        ) => {
            if c.busy {
                let _ = tx.send(Event::Error(
                    "ход уже идёт; ввод сохранён, дождитесь завершения или нажмите Stop".into(),
                ));
                return;
            }
            let Some(thread_id) = c.thread_id.clone() else {
                let _ = tx.send(Event::TurnUnwritten {
                    attempt_id: attempt_id.clone(),
                    reason: "no native thread before turn/start".into(),
                    memo_packet_id: e1_memo.as_ref().map(|(admission, _)| admission.packet_id.clone()),
                    mark_event_id: e1_mark.as_ref().map(|mark| mark.event_id.clone()),
                });
                turn_failed(tx, &attempt_id, "сессия Codex не готова");
                return;
            };
            let effort = c
                .models
                .iter()
                .find(|m| m.id == model)
                .map(|m| choose_effort(&m.efforts, &effort))
                .unwrap_or(effort);
            c.selected_model = model.clone();
            c.selected_effort = effort.clone();
            c.current_attempt = Some(attempt_id.clone());
            c.cancel_pending = false;
            let model_unconfirmed=!model.is_empty()&&model!=c.actual_model;
            let effort_unconfirmed=!effort.is_empty()&&effort!=c.actual_effort;
            if model_unconfirmed {c.actual_model.clear();}
            if effort_unconfirmed {c.actual_effort.clear();}
            if model_unconfirmed||effort_unconfirmed {
                let _=tx.send(Event::ConfigUnconfirmed{model:model_unconfirmed,effort:effort_unconfirmed});
            }
            // The actor owns the final block composition. Memo and mark are
            // independent optional blocks, so a stale memo does not drop a
            // valid mark and vice versa. The gate covers the final fence check,
            // serialization and bounded stdin write. It is released before any
            // RPC response is awaited.
            let gate_guard = e1_gate.as_ref().map(|gate| gate.lock().unwrap());
            if let (Some(input), Some(fence)) = (&e1_input, &e1_fence) {
                let fence_error = fence.check_input(input).err().or_else(|| {
                    (c.thread_id.as_deref() != Some(input.thread_id.as_str()))
                        .then(|| "native thread changed after input admission".to_string())
                });
                if let Some(reason) = fence_error {
                    let _ = tx.send(Event::TurnUnwritten {
                        attempt_id: attempt_id.clone(),
                        reason,
                        memo_packet_id: e1_memo.as_ref().map(|(admission, _)| admission.packet_id.clone()),
                        mark_event_id: e1_mark.as_ref().map(|mark| mark.event_id.clone()),
                    });
                    return;
                }
            }
            let expected_thread = e1_expected_thread.take();
            let thread_matches = expected_thread.as_deref()
                .is_none_or(|expected| Some(expected) == c.thread_id.as_deref());
            if !thread_matches {
                let packet_id = e1_memo.as_ref().map(|(admission, _)| admission.packet_id.clone());
                let mark_event_id = e1_mark.as_ref().map(|mark| mark.event_id.clone());
                let _ = tx.send(Event::E1Omission {
                    attempt_id: attempt_id.clone(),
                    reason: "native thread changed before turn/start".into(),
                    expected_thread_id: expected_thread.clone(),
                    actual_thread_id: c.thread_id.clone(),
                    packet_id: packet_id.clone(),
                    mark_event_id: mark_event_id.clone(),
                });
                e1_memo = None;
                e1_mark = None;
            }
            let memo = e1_memo.take();
            let written_mark = e1_mark.take();
            let mut admitted = None;
            if let Some((admission, fence)) = memo {
                match fence.check(&admission) {
                    Ok(()) => {
                        admitted = Some((admission, fence));
                    }
                    Err(reason) => {
                        let _ = tx.send(Event::Notice(format!(
                            "Память: памятка не подана, отправлен обычный текст ({reason})"
                        )));
                        fence.observe(
                            "memo-dropped",
                            json!({
                                "attempt_id": attempt_id.clone(),
                                "reason": reason,
                                "packet_id": admission.packet_id,
                                "revision_key": admission.revision_key,
                            }),
                        );
                    }
                }
            }
            let input_text = compose_turn_input(
                admitted.as_ref().map(|(admission, _)| admission.text.as_str()),
                written_mark.as_ref().map(|mark| mark.text.as_str()),
                &text,
            );
            let input_bytes = input_text.len() as u64;
            let input_sha256 = e1_digest(&input_text);
            #[cfg(windows)]
            let socket = c.proc.ws_writer.is_some();
            #[cfg(not(windows))]
            let socket = false;
            let admitted_size = u64::try_from(c.next_id)
                .map_err(|_| "Native request sequence exhausted.".to_string())
                .and_then(|id| admit_codex_input(&crate::attachments::CodexStdioFrame {
                id,
                thread_id: &thread_id,
                model: &model,
                effort: &effort,
                input_text: &input_text,
            }, socket));
            if let Err(reason) = admitted_size {
                c.current_attempt = None;
                let _ = tx.send(Event::TurnUnwritten {
                    attempt_id: attempt_id.clone(),
                    reason: reason.clone(),
                    memo_packet_id: admitted.as_ref().map(|(memo, _)| memo.packet_id.clone()),
                    mark_event_id: written_mark.as_ref().map(|mark| mark.event_id.clone()),
                });
                turn_failed(tx, &attempt_id, reason);
                return;
            }
            let params = json!({
                "threadId": thread_id.clone(),
                "input": [{"type": "text", "text": input_text, "text_elements": []}],
                "model": model,
                "effort": effort
            });
            c.turn_components = Some(TurnComponents {
                memo: admitted.as_ref().map(|(admission, _)| admission.clone()),
                mark: written_mark,
                thread_id: thread_id.clone(),
                input_sha256: input_sha256.clone(),
                input_bytes,
            });
            let sent_at = Instant::now();
            // send_codex_request consumes turn_components; keep the immutable
            // actual address/composition for both success and uncertain write.
            let writer_thread = thread_id.clone();
            let writer_components = c.turn_components.clone();
            let sent = send_codex_request(c, "turn/start", params, Pending::CodexTurn);
            drop(gate_guard);
            if let Some((admission, fence)) = &admitted {
                let stage = if sent.is_ok() { "written" } else { "possibly-submitted" };
                fence.observe(
                    stage,
                    json!({
                        "attempt_id": admission.attempt_id.clone(),
                        "thread_id": thread_id,
                        "input_bytes": input_bytes,
                        "input_sha256": input_sha256,
                        "packet_id": admission.packet_id.clone(),
                        "revision_key": admission.revision_key.clone(),
                        "origin_id": admission.origin_id.clone(),
                        "owner_epoch": admission.owner_epoch,
                        "client_generation": admission.client_generation,
                        "context_generation": admission.context_generation,
                        "memory_epoch": admission.memory_epoch,
                        "error": sent.as_ref().err().map(|error| error.to_string()),
                    }),
                );
            }
            if let Err(e) = sent {
                c.current_attempt = None;
                let _ = tx.send(Event::WriterObserved {
                    stage: "possibly-submitted".into(),
                    attempt_id: attempt_id.clone(),
                    thread_id: writer_thread,
                    components: writer_components,
                });
                emit_write_failed(tx, diag, "codex", c.proc.epoch, DiagStage::Turn,
                    Some(attempt_id.clone()));
                let _ = tx.send(Event::TurnDone { attempt_id:attempt_id.clone(), status:"unknown".into(), detail:format!("turn/start possibly sent; no retry: {e}") });
            } else {
                c.timing.turn_at = Some(sent_at);
                let _ = tx.send(Event::WriterObserved {
                    stage: "written".into(),
                    attempt_id: attempt_id.clone(),
                    thread_id: writer_thread,
                    components: writer_components,
                });
                let _ = tx.send(Event::Status("Ход отправлен".into()));
            }
        }
        (Live::Codex(c), Command::Cancel { attempt_id }) => {
            if c.current_attempt.as_deref() != Some(attempt_id.as_str()) {
                let _ = tx.send(Event::Notice(
                    "остановка относится к другому ходу; ничего не отправлено".into(),
                ));
                return;
            }
            if !c.busy || c.turn_id.is_none() {
                c.cancel_pending = true;
                let _ = tx.send(Event::StopPending { attempt_id });
                let _ = tx.send(Event::Notice(
                    "Остановка будет запрошена сразу после подтверждения хода".into(),
                ));
                return;
            }
            let (Some(thread_id), Some(turn_id)) = (c.thread_id.clone(), c.turn_id.clone()) else {
                let _ = tx.send(Event::Error("не найден активный turn для остановки".into()));
                return;
            };
            let params = json!({"threadId": thread_id, "turnId": turn_id});
            if let Err(e) = send_codex_request(c, "turn/interrupt", params, Pending::CodexInterrupt) {
                let _ = tx.send(Event::Error(format!("turn/interrupt: {e}")));
            } else {
                c.cancel_deadline = Some(Instant::now() + Duration::from_secs(10));
                let _ = tx.send(Event::StopPending { attempt_id });
            }
        }
        (Live::Codex(c), Command::SetConfig { model, effort }) => {
            c.selected_model = model;
            c.selected_effort = effort;
        }
        (Live::Codex(c), Command::ModelSelected { model }) => {
            if let Some(m) = c.models.iter().find(|m| m.id == model) {
                c.selected_model = model.clone();
                let default = if c
                    .model_efforts
                    .get(&model)
                    .map(|e| e.iter().any(|x| x.id == c.selected_effort))
                    .unwrap_or(false)
                {
                    c.selected_effort.clone()
                } else {
                    m.default_effort.clone()
                };
                c.selected_effort = default.clone();
                let _ = tx.send(Event::Efforts {
                    model: model.clone(),
                    efforts: m.efforts.clone(),
                    default_effort: default,
                });
            }
        }
        (Live::Codex(c), Command::Permission { id, option }) => {
            respond_codex_permission(c, &id, &option, tx);
        }
        (
            Live::Acp(a),
            Command::Prompt {
                attempt_id,
                text,
                model,
                effort,
                expected_mode,
            },
        ) => {
            if a.busy {
                let _ = tx.send(Event::Error(
                    "ход уже идёт; ввод сохранён, дождитесь завершения или нажмите Stop".into(),
                ));
                return;
            }
            if a.session_id.is_none() {
                turn_failed(tx, &attempt_id, "ACP-сессия не готова");
                return;
            }
            a.selected_model = model.clone();
            a.selected_effort = effort.clone();
            a.pending_prompt = Some(text);
            a.expected_mode=expected_mode;
            a.pending_configs.clear();
            a.current_attempt = Some(attempt_id.clone());
            a.cancel_pending = false;
            if model != a.current_model_value() {
                a.pending_configs
                    .push_back((a.model_config_id.clone(), model));
            }
            if effort != a.current_effort_value() {
                a.pending_configs
                    .push_back((a.effort_config_id.clone(), effort));
            }
            acp_send_next(a, tx, diag);
        }
        (Live::Acp(a), Command::Cancel { attempt_id }) => {
            if a.current_attempt.as_deref() != Some(attempt_id.as_str()) {
                let _ = tx.send(Event::Notice(
                    "остановка относится к другому ходу; ничего не отправлено".into(),
                ));
                return;
            }
            let permission_ids: Vec<_> = a.permissions.keys().cloned().collect();
            for id in permission_ids {
                respond_acp_permission(a, &id, "cancelled", tx);
            }
            if a.pending_prompt.is_some() && !a.busy {
                a.pending_prompt = None;
                a.pending_configs.clear();
                a.current_attempt = None;
                a.cancel_pending = false;
                let _ = tx.send(Event::TurnDone {
                    attempt_id,
                    status: "cancelled".into(),
                    detail: "Отменено до отправки prompt".into(),
                });
                return;
            }
            if !a.busy || a.session_id.is_none() {
                a.cancel_pending = true;
                let _ = tx.send(Event::StopPending { attempt_id });
                let _ = tx.send(Event::Notice(
                    "Остановка будет запрошена сразу после подтверждения хода".into(),
                ));
                return;
            }
            let Some(session_id) = a.session_id.clone() else {
                let _ = tx.send(Event::Error("не найдена ACP-сессия".into()));
                return;
            };
            if let Err(e) = send_acp_notification(
                a,
                "session/cancel",
                json!({"sessionId": session_id}),
            ) {
                let _ = tx.send(Event::Error(format!("session/cancel: {e}")));
            } else {
                a.cancel_deadline = Some(Instant::now() + Duration::from_secs(10));
                let _ = tx.send(Event::StopPending { attempt_id });
            }
        }
        (Live::Acp(a), Command::SetConfig { model, effort }) => {
            a.selected_model = model;
            a.selected_effort = effort;
        }
        (Live::Acp(a), Command::ModelSelected { model }) => {
            if let Some(m) = a.models.iter().find(|m| m.id == model) {
                a.selected_model = model.clone();
                if !m.efforts.iter().any(|e| e.id == a.selected_effort) {
                    a.selected_effort = m.default_effort.clone();
                }
                let _ = tx.send(Event::Efforts {
                    model,
                    efforts: m.efforts.clone(),
                    default_effort: a.selected_effort.clone(),
                });
            }
        }
        (Live::Acp(a), Command::Permission { id, option }) => {
            respond_acp_permission(a, &id, &option, tx);
        }
        (Live::Acp(a), Command::SetMode { mode_id }) => {
            let Some(session_id) = a.session_id.clone() else {
                let _ = tx.send(Event::Error("session/set_mode refused: ACP session is not ready".into()));
                return;
            };
            if a.busy||a.current_attempt.is_some()||!a.mode_choices.iter().any(|m|m.id==mode_id)||a.mode_route.is_empty() {
                let _=tx.send(Event::Error("native mode is busy, no longer offered, or has no supported route; no request was sent".into()));return;
            }
            let config_id=a.mode_config_id.clone();
            let params=if a.mode_route=="session/set_config_option" {
                json!({"sessionId":session_id,"configId":config_id,"value":mode_id})
            } else {json!({"sessionId":session_id,"modeId":mode_id})};
            a.inflight_mode=Some((a.next_id,config_id,mode_id));
            let _=tx.send(Event::ModePending(true));
            let method=a.mode_route.clone();
            if let Err(error) = send_acp_request(a, &method, params, Pending::AcpSetMode) {
                a.inflight_mode=None;
                let _=tx.send(Event::ModePending(false));
                let _=tx.send(Event::ModeCurrent{id:String::new()});
                let _ = tx.send(Event::Error(format!("native mode request: {error}")));
            }
        }
        (Live::Codex(_), Command::SetMode { .. }) => {
            let _ = tx.send(Event::Error("codex mode change has no verified set_mode path; nothing was sent".into()));
        }
        _ => {}
    }
}

impl Acp {
    fn current_model_value(&self) -> String {
        self.actual_model.clone()
    }
    fn current_effort_value(&self) -> String {
        self.actual_effort.clone()
    }
}

fn confirm_acp_prompt(a: &mut Acp, tx: &crate::queue::Sender<Event>) {
    let Some(attempt_id) = a.current_attempt.clone() else { return };
    let _ = tx.send(Event::TurnStarted { turn_id: attempt_id.clone(), attempt_id });
}

fn codex_command_evidence(item: &Value) -> Option<ToolEvidence> {
    if item.get("type").and_then(Value::as_str) != Some("commandExecution") { return None; }
    command_evidence(item, "codex/commandExecution/exitCode", true)
}

/// Success is only a top-level exit code of 0 with no nested failure.
/// Nested `rc` / `isError` / partial / unknown never promote `success`.
fn send_display_policy(tx: &crate::queue::Sender<Event>, id: &str, item: &Value) {
    if id.is_empty() {
        return;
    }
    let policy = crate::native_display::parse_display(item);
    let mode = match policy.mode {
        crate::native_display::Mode::Show => "show",
        crate::native_display::Mode::Hide => "hide",
        crate::native_display::Mode::Block => "block",
        crate::native_display::Mode::Unknown => "unknown",
    };
    let raw = policy.raw.as_ref().and_then(|raw| serde_json::to_string(raw).ok());
    let _ = tx.send(Event::AssistantDisplay { id: id.into(), mode: mode.into(), raw });
}

fn command_evidence(item: &Value, source: &str, terminal: bool) -> Option<ToolEvidence> {
    let status = item.get("status").and_then(Value::as_str).unwrap_or("");
    if !terminal || matches!(status, "pending" | "running" | "in_progress" | "inProgress") { return None; }
    let typ = item.get("type").and_then(Value::as_str).unwrap_or("");
    if typ != "commandExecution" && typ != "" && typ != "tool_call" {
        return None;
    }
    if typ != "commandExecution" && item.get("command").and_then(Value::as_str).unwrap_or("").trim().is_empty() {
        return None;
    }
    let command = item.get("command").and_then(Value::as_str).unwrap_or("").trim();
    if command.is_empty() { return None; }
    let code = i32::try_from(item.get("exitCode").and_then(Value::as_i64)
        .or_else(|| item.get("exit_code").and_then(Value::as_i64))?).ok()?;
    let success = code == 0 && (status.is_empty() || matches!(status, "completed" | "done" | "success" | "succeeded")) && !nested_problem(item);
    Some(ToolEvidence {
        command: command.to_string(),
        success,
        exit_code: Some(code),
        output: truncate(item.get("aggregatedOutput").and_then(Value::as_str).unwrap_or(""), 8000),
        source: source.into(),
    })
}

fn nested_problem(value: &Value) -> bool {
    if let Some(items) = value.as_array() {
        return items.iter().any(nested_problem);
    }
    let Some(map) = value.as_object() else { return false; };
    if map.get("isError").is_some_and(|value| value.as_bool() != Some(false))
        || map.get("is_error").is_some_and(|value| value.as_bool() != Some(false)) {
        return true;
    }
    if let Some(status) = map.get("status").and_then(Value::as_str) {
        if matches!(status, "failed" | "error" | "partial" | "unknown" | "cancelled" | "rejected" | "denied" | "pending" | "running" | "in_progress" | "inProgress") {
            return true;
        }
    }
    if map.get("rc").is_some_and(|value| value.as_i64() != Some(0)) { return true; }
    for (key, child) in map {
        if key == "rc" || key == "status" || key == "isError" || key == "is_error" { continue; }
        if key != "exitCode" && key != "exit_code" && child.as_i64().is_none() && nested_problem(child) {
            return true;
        }
        if (key == "exitCode" || key == "exit_code") && map.len() > 0 {
            // A nested object's own non-zero exit is a failure. The top-level
            // command exit is also visited; zero is not a problem, non-zero is.
            if child.as_i64() != Some(0) { return true; }
        }
    }
    false
}

fn acp_send_next(a: &mut Acp, tx: &crate::queue::Sender<Event>, diag: &mut DiagEmitter) {
    if a.inflight_mode.is_some() {return;}
    if a.pending_prompt.is_some()&&!a.expected_mode.is_empty()&&a.actual_mode!=a.expected_mode {
        let attempt=a.current_attempt.take().unwrap_or_default();a.pending_prompt=None;a.pending_reference=None;a.pending_configs.clear();
        turn_failed(tx,&attempt,"native mode changed or is unconfirmed after configuration; prompt was not sent");return;
    }
    if let Some((config_id, value)) = a.pending_configs.pop_front() {
        let Some(session_id) = a.session_id.clone() else {
            let attempt = a.current_attempt.take().unwrap_or_default();
            a.pending_prompt = None;
            turn_failed(tx, &attempt, "ACP-сессия не готова");
            return;
        };
        let params = json!({
            "sessionId": session_id,
            "configId": config_id,
            "value": value
        });
        a.inflight_config = Some((config_id.clone(), value.clone()));
        if let Err(e) = send_acp_request(a, "session/set_config_option", params, Pending::AcpSetConfig)
        {
            let attempt = a.current_attempt.take().unwrap_or_default();
            a.pending_prompt = None;
            a.pending_configs.clear();
            a.inflight_config = None;
            emit_write_failed(tx, diag, &a.provider, a.proc.epoch, DiagStage::Turn,
                Some(attempt.clone()));
            turn_failed(tx, &attempt, format!("set_config_option: {e}"));
        }
        return;
    }
    let Some(text) = a.pending_prompt.take() else {
        return;
    };
    let Some(session_id) = a.session_id.clone() else {
        let attempt = a.current_attempt.take().unwrap_or_default();
        turn_failed(tx, &attempt, "ACP-сессия не готова");
        return;
    };
    let mut prompt=vec![json!({"type":"text","text":text})];
    if let Some(reference)=a.pending_reference.take().filter(|r|!r.is_empty()) {
        prompt.push(json!({"type":"text","text":reference}));
    }
    let params = json!({
        "sessionId": session_id,
        "prompt": prompt
    });
    let sent_at = Instant::now();
    match send_acp_request(a, "session/prompt", params, Pending::AcpPrompt) {
        Ok(()) => {
            a.busy = true;
            a.current_assistant = None;
            a.current_thought = None;
            a.current_thought_text.clear();
            a.timing.turn_at = Some(sent_at);
            // A successful pipe write is dispatch, not a remote receipt. The
            // matching successful v1 prompt response confirms delivery below.
            if a.cancel_pending {
                a.cancel_pending = false;
                if let Some(session_id) = a.session_id.clone() {
                    if let Err(e) = send_acp_notification(
                        a,
                        "session/cancel",
                        json!({"sessionId": session_id}),
                    ) {
                        let _ = tx.send(Event::Error(format!("session/cancel: {e}")));
                    } else {
                        a.cancel_deadline = Some(Instant::now() + Duration::from_secs(10));
                    }
                }
            }
            let _ = tx.send(Event::WriterObserved {
                stage: "written".into(),
                attempt_id: a.current_attempt.clone().unwrap_or_default(),
                thread_id: a.session_id.clone().unwrap_or_default(),
                components: None,
            });
            let _ = tx.send(Event::Status("Ход отправлен".into()));
        }
        Err(e) => {
            let attempt = a.current_attempt.take().unwrap_or_default();
            emit_write_failed(tx, diag, &a.provider, a.proc.epoch, DiagStage::Turn,
                Some(attempt.clone()));
            turn_failed(tx, &attempt, format!("session/prompt: {e}"));
        }
    }
}

/// An oversized stdout record was drained. It is not a successful response and
/// it must not leave a turn or pending RPC waiting forever.
fn resolve_rejected(live: &mut Live, bytes: u64, tx: &crate::queue::Sender<Event>, diag: &mut DiagEmitter) {
    let mut event = Diagnostic::new(live.provider(), live.epoch());
    // This is a connection-wide local refusal, not proof of malformed JSON or
    // a provider error. The frame may have been a valid, large native payload.
    event.source = DiagSource::Stdout;
    event.set_kind(DiagKind::RecordLimit);
    event.lines = Some(1);
    event.bytes = Some(bytes);
    diag.emit(tx, event);
    if live.turn_active() {
        close_turn_unknown(live, tx, diag);
    }
    let _ = tx.send(Event::Disconnected(
        "подключение прервано; исход хода неизвестен".into(),
    ));
}

fn close_turn_unknown(live: &mut Live, tx: &crate::queue::Sender<Event>, diag: &mut DiagEmitter) {
    // The normal outcome contract receives only the transport outcome. The
    // recorder-specific cause and counters stay on the diagnostic lane.
    let detail = "подключение прервано; исход хода неизвестен";
    match live {
        Live::Codex(c) => {
            let attempt = c.current_attempt.take().unwrap_or_default();
            let timing = c.timing.turn_at.take();
            emit_turn_timing(tx, diag, "codex", c.proc.epoch, timing, Some(attempt.clone()), false);
            c.busy = false;
            c.turn_id = None;
            c.cancel_deadline = None;
            c.cancel_pending = false;
            let _ = tx.send(Event::TurnDone {
                attempt_id: attempt,
                status: "unknown".into(),
                detail: detail.into(),
            });
        }
        Live::Acp(a) => {
            let attempt = a.current_attempt.take().unwrap_or_default();
            let timing = a.timing.turn_at.take();
            let provider = a.provider.clone();
            let epoch = a.proc.epoch;
            emit_turn_timing(tx, diag, &provider, epoch, timing, Some(attempt.clone()), false);
            a.busy = false;
            a.pending_prompt = None;
            a.pending_configs.clear();
            a.cancel_deadline = None;
            a.cancel_pending = false;
            let _ = tx.send(Event::TurnDone {
                attempt_id: attempt,
                status: "unknown".into(),
                detail: detail.into(),
            });
        }
    }
}

fn handle_json(l: &mut Live, v: Value, tx: &crate::queue::Sender<Event>, diag: &mut DiagEmitter) {
    let id = v.get("id").and_then(|id| id.as_i64());
    if let Some(id) = id {
        if v.get("result").is_some() || v.get("error").is_some() {
            handle_response(l, id, v, tx, diag);
            return;
        }
        if v.get("method").is_some() {
            handle_server_request(l, v, tx);
            return;
        }
    }
    if v.get("method").is_some() && v.get("id").is_none() {
        handle_notification(l, v, tx, diag);
    }
}

fn pending_label(p: &Pending) -> String {
    match p {
        Pending::CodexInit => "initialize",
        Pending::CodexAccount => "account/read",
        Pending::CodexModels => "model/list",
        Pending::CodexThread => "thread/start|resume",
        Pending::CodexTurn => "turn/start",
        Pending::CodexInterrupt => "turn/interrupt",
        Pending::AcpInit => "initialize",
        Pending::AcpNew => "session/new",
        Pending::AcpResume => "session/load|resume",
        Pending::AcpPrompt => "session/prompt",
        Pending::AcpSetConfig => "session/set_config_option",
        Pending::AcpSetMode => "session/set_mode",
    }
    .into()
}

fn pending_stage(p: &Pending) -> DiagStage {
    match p {
        Pending::CodexInit | Pending::CodexAccount | Pending::AcpInit => DiagStage::Handshake,
        Pending::CodexModels => DiagStage::Catalog,
        Pending::CodexThread | Pending::AcpNew | Pending::AcpResume | Pending::AcpSetMode => DiagStage::Session,
        Pending::CodexTurn | Pending::CodexInterrupt | Pending::AcpPrompt | Pending::AcpSetConfig => {
            DiagStage::Turn
        }
    }
}

/// A bounded account/read classification. Account identifiers, email, plan,
/// token and profile contents are deliberately not read or emitted.
fn classify_account_read(result: &Value) -> (String, Option<String>) {
    let account = result.get("account");
    if account.is_some_and(|account| !account.is_null()) {
        return ("ok".into(), None);
    }
    match result.get("requiresOpenaiAuth").and_then(Value::as_bool) {
        Some(true) => (
            "login_required".into(),
            Some("native account read: OpenAI login required".into()),
        ),
        Some(false) => (
            "ok".into(),
            Some("native account read: no OpenAI auth required".into()),
        ),
        None => (
            "unknown".into(),
            Some("native account read returned no account".into()),
        ),
    }
}

/// Only a bounded enum or HTTP-style auth code is treated as an auth error.
/// Arbitrary provider messages are not used.
fn is_auth_error(err: &Value, code: Option<i32>) -> bool {
    if code == Some(401) {
        return true;
    }
    let data = err.get("data");
    if data.and_then(Value::as_str) == Some("unauthorized") {
        return true;
    }
    let kind = data
        .and_then(|data| data.get("codexErrorInfo"))
        .or_else(|| data.and_then(|data| data.get("kind")))
        .and_then(Value::as_str);
    matches!(kind, Some("unauthorized"))
}

/// Only a bounded integer is taken from a protocol error. The arbitrary
/// `message`/`data`/`additionalDetails` strings are deliberately not read.
fn safe_rpc_code(err: &Value) -> Option<i32> {
    err.get("code")
        .and_then(Value::as_i64)
        .and_then(|code| i32::try_from(code).ok())
        .filter(|code| (-32768..=32767).contains(code))
}

fn safe_rpc_error_text(p: &Pending, code: Option<i32>) -> String {
    match code {
        Some(code) => format!(
            "{}: ошибка native CLI (код {code}); детали исключены",
            pending_label(p)
        ),
        None => format!("{}: ошибка native CLI; детали исключены", pending_label(p)),
    }
}

fn emit_rpc_error(
    tx: &crate::queue::Sender<Event>,
    diag: &mut DiagEmitter,
    provider: &str,
    epoch: u64,
    pending: &Pending,
    code: Option<i32>,
    attempt: Option<String>,
    history_only: bool,
) {
    let mut event = Diagnostic::new(provider, epoch);
    event.stage = pending_stage(pending);
    event.source = DiagSource::Rpc;
    // Missing turn identity is not permission to call it a current turn error.
    event.history_only = history_only || (event.stage == DiagStage::Turn && attempt.is_none());
    event.attempt = attempt;
    event.set_kind(DiagKind::RpcError);
    event.code = code;
    diag.emit(tx, event);
}

fn emit_turn_timing(
    tx: &crate::queue::Sender<Event>,
    diag: &mut DiagEmitter,
    provider: &str,
    epoch: u64,
    started: Option<Instant>,
    attempt: Option<String>,
    completed: bool,
) {
    let Some(started) = started else { return };
    diag.stage(
        tx,
        provider,
        epoch,
        DiagStage::Turn,
        started.elapsed(),
        attempt,
        completed,
    );
}

fn handle_response(l: &mut Live, id: i64, v: Value, tx: &crate::queue::Sender<Event>, diag: &mut DiagEmitter) {
    let pending = match l {
        Live::Codex(c) => c.pending.remove(&id),
        Live::Acp(a) => a.pending.remove(&id),
    };
    let Some(PendingRequest { kind: pending, epoch, attempt, components }) = pending else {
        return;
    };
    if matches!(pending,Pending::AcpSetMode) {
        if let Live::Acp(a)=&*l {
            if !a.inflight_mode.as_ref().is_some_and(|(request,_,_)|*request==id) {return;}
        }
    }
    let error = v.get("error");
    let active_attempt = match &*l {
        Live::Codex(c) => c.current_attempt.as_deref(),
        Live::Acp(a) => a.current_attempt.as_deref(),
    };
    let retired = epoch != l.epoch()
        || (pending_stage(&pending) == DiagStage::Turn
            && (attempt.is_none() || attempt.as_deref() != active_attempt));
    if retired {
        // The same immutable RPC identity fences both diagnostics and effects.
        // A retired config result must not dispatch/abort a newer prompt, and
        // a retired interrupt must not restart its cancellation deadline.
        if let Some(err) = error {
            emit_rpc_error(tx, diag, l.provider(), epoch, &pending,
                safe_rpc_code(err), attempt, true);
        }
        return;
    }
    if let Some(err) = error {
        let code = safe_rpc_code(err);
        let provider = l.provider().to_string();
        emit_rpc_error(tx, diag, &provider, epoch, &pending, code, attempt, false);
        let safe_text = safe_rpc_error_text(&pending, code);
        match pending {
            Pending::CodexInit | Pending::AcpInit => {
                let duration = match l {
                    Live::Codex(c) => c.proc.spawned_at.elapsed(),
                    Live::Acp(a) => a.proc.spawned_at.elapsed(),
                };
                diag.stage(
                    tx,
                    l.provider(),
                    l.epoch(),
                    DiagStage::Handshake,
                    duration,
                    None,
                    false,
                );
                let _ = tx.send(Event::Error(safe_text));
                let _ = tx.send(Event::Disconnected("инициализация не удалась".into()));
                l.kill();
            }
            Pending::CodexAccount => {
                if let Live::Codex(c) = l {
                    let auth_error = is_auth_error(err, code);
                    let _ = tx.send(Event::ProviderAccount {
                        provider: "codex".into(),
                        auth: if auth_error { "login_required".into() } else { "unknown".into() },
                        reason: Some(if auth_error {
                            "native account read: unauthorized".into()
                        } else if let Some(code) = code {
                            format!("native account read failed (code {code})")
                        } else {
                            "native account read failed".into()
                        }),
                        source: "native-account-read".into(),
                        observed_at: crate::model::now_ms(),
                        connection_epoch: c.proc.epoch,
                    });
                }
            }
            Pending::CodexTurn => {
                if let Live::Codex(c) = l {
                    let attempt = c.current_attempt.take().unwrap_or_default();
                    let timing = c.timing.turn_at.take();
                    emit_turn_timing(tx, diag, "codex", c.proc.epoch, timing,
                        Some(attempt.clone()), false);
                    c.busy = false;
                    c.turn_id = None;
                    c.cancel_deadline = None;
                    let _ = tx.send(Event::TurnDone { attempt_id:attempt, status:"unknown".into(), detail:format!("{safe_text}; possibly sent, no retry") });
                }
            }
            Pending::AcpPrompt => {
                if let Live::Acp(a) = l {
                    let attempt = a.current_attempt.take().unwrap_or_default();
                    let timing = a.timing.turn_at.take();
                    emit_turn_timing(tx, diag, &a.provider, a.proc.epoch, timing,
                        Some(attempt.clone()), false);
                    a.busy = false;
                    a.pending_prompt = None;
                    a.cancel_deadline = None;
                    let _ = tx.send(Event::TurnDone { attempt_id:attempt, status:"unknown".into(), detail:format!("{safe_text}; possibly sent, no retry") });
                }
            }
            Pending::AcpSetConfig => {
                if let Live::Acp(a) = l {
                    let attempt = a.current_attempt.take().unwrap_or_default();
                    let timing = a.timing.turn_at.take();
                    emit_turn_timing(tx, diag, &a.provider, a.proc.epoch, timing,
                        Some(attempt.clone()), false);
                    a.pending_prompt = None;
                    a.pending_configs.clear();
                    a.inflight_config = None;
                    // A transport error after the request was written is not
                    // proof the option was never submitted. Do not replay it.
                    turn_failed(tx, &attempt, format!("{safe_text}; possibly sent, no retry"));
                }
            }
            Pending::AcpSetMode => {
                if let Live::Acp(a)=l {a.inflight_mode=None;a.actual_mode.clear();}
                let _=tx.send(Event::ModeCurrent{id:String::new()});
                let _=tx.send(Event::ModePending(false));
                let _ = tx.send(Event::Error(format!("{safe_text}; mode outcome unknown, no replay")));
            }
            Pending::CodexThread => {
                if let Live::Codex(c) = l {
                    if c.resume_attempted && !c.resume_fallback_done {
                        c.resume_fallback_done = true;
                        c.resume_attempted = false;
                        // A generic resume RPC error is not proof that the thread is
                        // missing or that the previous effect did not happen.
                        let _ = tx.send(Event::Notice(
                            "native Codex resume failed; generic error is not NotFound; no fresh thread and no replay".into(),
                        ));
                        let _ = tx.send(Event::Error("codex_resume_unconfirmed".into()));
                        let _ = tx.send(Event::Disconnected(
                            "resume outcome unknown; no silent fresh session".into(),
                        ));
                        return;
                    }
                    let _ = tx.send(Event::Error(safe_text));
                }
            }
            _ => {
                let _ = tx.send(Event::Error(safe_text));
            }
        }
        return;
    }
    let result = v.get("result").cloned().unwrap_or(Value::Null);
    match (l, pending) {
        (Live::Codex(c), Pending::CodexInit) => {
            let handshake = c.proc.spawned_at.elapsed();
            c.timing.init_at = Some(Instant::now());
            diag.stage(tx, "codex", c.proc.epoch, DiagStage::Handshake, handshake, None, true);
            let _ = send_codex_notification(c, "initialized", None);
            // Read-only native account fact on the already initialized
            // connection. Never request a token refresh and never expose
            // account identifiers or secrets.
            if let Err(error) = send_codex_request(c, "account/read", json!({}), Pending::CodexAccount) {
                let _ = tx.send(Event::ProviderAccount {
                    provider: "codex".into(),
                    auth: "unknown".into(),
                    reason: Some(format!("account/read not written: {}", error.chars().take(160).collect::<String>())),
                    source: "native-account-read".into(),
                    observed_at: crate::model::now_ms(),
                    connection_epoch: c.proc.epoch,
                });
            }
            let _ = tx.send(Event::Capabilities {
                provider: "codex".into(),
                capabilities: json!({
                    "protocol": "codex-app-server/stdio",
                    "initialize": result,
                    "adapter": {
                        "model_catalog": "model/list + supportedReasoningEfforts",
                        "streaming": ["item/agentMessage/delta"],
                        "tool_lifecycle": true,
                        "permissions": ["commandExecution", "fileChange", "permissions"],
                        "resume": "thread/resume",
                        "stop": "turn/interrupt",
                        "usage": "thread/tokenUsage/updated"
                    }
                }),
            });
            // The ordinary picker is public-only. Hidden catalog rows are
            // native implementation detail (for example automatic review) and
            // are never offered as a user model.
            c.models.clear();
            c.model_efforts.clear();
            let params = json!({"includeHidden": false, "limit": 100});
            if let Err(e) = send_codex_request(c, "model/list", params, Pending::CodexModels) {
                let _ = tx.send(Event::Error(e));
            }
        }
        (Live::Codex(c), Pending::CodexAccount) => {
            let (auth, reason) = classify_account_read(&result);
            let _ = tx.send(Event::ProviderAccount {
                provider: "codex".into(),
                auth: auth.into(),
                reason,
                source: "native-account-read".into(),
                observed_at: crate::model::now_ms(),
                connection_epoch: c.proc.epoch,
            });
        }
        (Live::Codex(c), Pending::CodexModels) => {
            parse_codex_models_page(c, &result);
            let cursor = result.get("nextCursor").and_then(|v| v.as_str());
            if let Some(cursor) = cursor {
                let params = json!({"includeHidden": false, "limit": 100, "cursor": cursor});
                if let Err(e) = send_codex_request(c, "model/list", params, Pending::CodexModels) {
                    let _ = tx.send(Event::Error(e));
                }
            } else {
                emit_codex_catalog(c, tx);
                if let Some(started) = c.timing.init_at {
                    diag.stage(tx, "codex", c.proc.epoch, DiagStage::Catalog,
                        started.elapsed(), None, true);
                    c.timing.catalog_at = Some(Instant::now());
                }
                c.proc.prepared=true;
                if c.proc.prepare_only {let _=tx.send(Event::Prepared{provider:"codex".into(),stage:"catalogue".into()});}
                else {begin_codex_session(c,tx);}

            }
        }
        (Live::Codex(c), Pending::CodexThread) => {
            let thread = result.get("thread").cloned().unwrap_or(Value::Null);
            let id = thread.get("id").and_then(|v| v.as_str()).unwrap_or("");
            if id.is_empty() {
                let _ = tx.send(Event::Error("Codex не вернул thread id".into()));
                return;
            }
            c.thread_id = Some(id.to_string());
            if let Some(started) = c.timing.catalog_at.or(c.timing.init_at) {
                diag.stage(tx, "codex", c.proc.epoch, DiagStage::Session,
                    started.elapsed(), None, true);
            }
            if !observe_codex_thread(c, &result, tx) {
                let _=tx.send(Event::Error("native cwd/policy binding was not confirmed".into()));
                let _=tx.send(Event::Disconnected("native binding mismatch; no prompt".into()));
                c.proc.kill();
                return;
            }
            c.proc.observe_activity(tx,true);
            let _ = tx.send(Event::SessionReady {
                native_id: id.to_string(),
            });
            emit_codex_catalog(c, tx);
            let _ = tx.send(Event::Status("Codex готов".into()));
        }
        (Live::Codex(c), Pending::CodexTurn) => {
            let turn = result.get("turn").cloned().unwrap_or(Value::Null);
            let id = turn.get("id").and_then(|v| v.as_str()).unwrap_or("");
            if id.is_empty() {
                let attempt = c.current_attempt.take().unwrap_or_default();
                let timing = c.timing.turn_at.take();
                emit_turn_timing(tx, diag, "codex", c.proc.epoch, timing,
                    Some(attempt.clone()), false);
                c.busy = false;
                turn_failed(tx, &attempt, "Codex не вернул turn id");
                return;
            }
            c.turn_id = Some(id.to_string());
            c.busy = true;
            c.cancel_deadline = None;
            let attempt_id = c.current_attempt.clone().unwrap_or_default();
            let _ = tx.send(Event::TurnStarted {
                turn_id: id.to_string(),
                attempt_id: attempt_id.clone(),
            });
            let _ = tx.send(Event::TurnAccepted {
                turn_id: id.to_string(),
                attempt_id,
                components,
            });
            if c.cancel_pending {
                c.cancel_pending = false;
                let params = json!({"threadId": c.thread_id.clone(), "turnId": id});
                if let Err(e) =
                    send_codex_request(c, "turn/interrupt", params, Pending::CodexInterrupt)
                {
                    let _ = tx.send(Event::Error(format!("turn/interrupt: {e}")));
                } else {
                    c.cancel_deadline = Some(Instant::now() + Duration::from_secs(10));
                }
            }
        }
        (Live::Codex(c), Pending::CodexInterrupt) => {
            let _ = tx.send(Event::Status(
                "Остановка запрошена; жду подтверждения".into(),
            ));
            c.cancel_deadline = Some(Instant::now() + Duration::from_secs(10));
        }
        (Live::Acp(a), Pending::AcpInit) => {
            let handshake = a.proc.spawned_at.elapsed();
            a.timing.init_at = Some(Instant::now());
            diag.stage(tx, &a.provider, a.proc.epoch, DiagStage::Handshake, handshake, None, true);
            let capabilities = result.get("agentCapabilities").cloned().unwrap_or(Value::Null);
            let _ = tx.send(Event::Capabilities {
                provider: a.provider.clone(),
                capabilities: json!({
                    "protocol": "acp-v1/stdio",
                    "agentInfo": result.get("agentInfo").cloned().unwrap_or(Value::Null),
                    "agentCapabilities": capabilities,
                    "adapter": {
                        "model_catalog": "session configOptions",
                        "streaming": "session/update agent_message_chunk",
                        "tool_lifecycle": "session/update tool_call/tool_call_update",
                        "permissions": "session/request_permission",
                        "resume": "session/resume",
                        "stop": "session/cancel",
                        "usage": "session/update usage_update when provided"
                    }
                }),
            });
            apply_grok_initialize_models(a, &result);
            a.proc.prepared=true;
            if a.proc.prepare_only {let _=tx.send(Event::Prepared{provider:a.provider.clone(),stage:"initialized".into()});}
            else {begin_acp_session(a,tx);}

        }
        (Live::Acp(a), Pending::AcpNew | Pending::AcpResume) => {
            let session_id = result
                .get("sessionId")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .or_else(|| a.resume_id.clone());
            let Some(session_id) = session_id else {
                let _ = tx.send(Event::Error("ACP не вернул sessionId".into()));
                return;
            };
            a.session_id = Some(session_id.clone());
            a.resume_id = None;
            if let Some(started) = a.timing.init_at {
                diag.stage(tx, &a.provider, a.proc.epoch, DiagStage::Session,
                    started.elapsed(), None, true);
            }
            apply_acp_config(a, &result);
            emit_acp_modes(a, &result, tx);
            a.proc.observe_activity(tx,true);
            let _ = tx.send(Event::SessionReady {
                native_id: session_id.to_string(),
            });
            emit_acp_catalog(a, tx);
            let _ = tx.send(Event::Status("ACP готов".into()));
        }
        (Live::Acp(a), Pending::AcpSetConfig) => {
            let requested = a.inflight_config.take();
            apply_acp_config(a, &result);
            emit_acp_modes(a,&result,tx);
            emit_acp_catalog(a, tx);
            let confirmed = match &requested {
                Some((id, value)) => option_current(&result, id).as_deref() == Some(value.as_str()),
                None => false,
            };
            if !confirmed {
                let attempt = a.current_attempt.take().unwrap_or_default();
                a.pending_prompt = None;
                a.pending_configs.clear();
                turn_failed(tx, &attempt, "config currentValue missing or mismatched; prompt was not sent");
                return;
            }
            let _ = tx.send(Event::Notice(format!(
                "параметры: {} / {}",
                a.actual_model, a.actual_effort
            )));
            acp_send_next(a, tx, diag);
        }
        (Live::Acp(a), Pending::AcpSetMode) => {
            let Some((_,config_id,wanted))=a.inflight_mode.take() else {return;};
            let _=tx.send(Event::ModePending(false));
            if !config_id.is_empty() {
                apply_acp_config(a,&result);emit_acp_modes(a,&result,tx);emit_acp_catalog(a,tx);
                if option_current(&result,&config_id).as_deref()!=Some(wanted.as_str()) {
                    let _=tx.send(Event::ModeCurrent{id:String::new()});
                    let _=tx.send(Event::Error("native mode currentValue missing or mismatched; no prompt or replay".into()));
                    a.actual_mode.clear();
                }
            } else if let Some(current)=result.get("currentModeId").and_then(Value::as_str).filter(|s|!s.is_empty()) {
                a.actual_mode=current.to_string();let _=tx.send(Event::ModeCurrent{id:a.actual_mode.clone()});
            } else if a.actual_mode!=wanted {
                // v1 set_mode may ACK with {}. Only its typed current-mode
                // notification supplies the observed effective choice.
                let _=tx.send(Event::Notice("native mode request acknowledged; awaiting current_mode_update".into()));
                return;
            }
            acp_send_next(a,tx,diag);
        }
        (Live::Acp(a), Pending::AcpPrompt) => {
            confirm_acp_prompt(a, tx);
            let turn_started = a.timing.turn_at.take();
            let stop = result
                .get("stopReason")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            a.busy = false;
            a.cancel_deadline = None;
            a.cancel_pending = false;
            a.current_assistant = None;
            a.current_thought = None;
            a.current_thought_text.clear();
            let attempt_id = a.current_attempt.take().unwrap_or_default();
            emit_turn_timing(tx, diag, &a.provider, a.proc.epoch, turn_started,
                Some(attempt_id.clone()), true);
            let status = match stop {
                "cancelled" => "cancelled",
                "refusal" => "refused",
                "max_tokens" => "max_tokens",
                "end_turn" => "completed",
                _ => "unknown",
            };
            a.proc.observe_activity(tx,false);
            let _=tx.send(Event::NativeTerminal{attempt_id:attempt_id.clone(),status:status.into(),native_turn_id:None});
            let _ = tx.send(Event::TurnDone {
                attempt_id,
                status: status.into(),
                detail: stop.into(),
            });
        }
        _ => {}
    }
}

impl Codex {
    fn proc_cwd(&self) -> String {
        self.cwd.clone()
    }
}

impl Acp {
    fn proc_cwd(&self) -> String {
        self.cwd.clone()
    }
}

fn parse_codex_models_page(c: &mut Codex, result: &Value) {
    let Some(data) = result.get("data").and_then(|v| v.as_array()) else {
        return;
    };
    for m in data {
        let id = m
            .get("id")
            .or_else(|| m.get("model"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if id.is_empty() {
            continue;
        }
        let hidden = m.get("hidden").and_then(|v| v.as_bool()).unwrap_or(false);
        if hidden {
            // A refresh may move a previously public row to hidden. Remove it
            // from the ordinary catalog rather than retaining a stale entry.
            c.models.retain(|existing| existing.id != id);
            c.model_efforts.remove(id);
            continue;
        }
        let mut efforts = Vec::new();
        if let Some(list) = m.get("supportedReasoningEfforts").and_then(|v| v.as_array()) {
            for e in list {
                let rid = e.get("reasoningEffort").and_then(|v| v.as_str()).unwrap_or("");
                if rid.is_empty() {
                    continue;
                }
                efforts.push(Choice {
                    id: rid.to_string(),
                    label: rid.to_string(),
                    detail: e
                        .get("description")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                });
            }
        }
        let default_effort = m
            .get("defaultReasoningEffort")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let label = m.get("displayName").and_then(|v| v.as_str()).unwrap_or(id).to_string();
        let model = ModelChoice {
            id: id.to_string(),
            label,
            detail: m
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            efforts: efforts.clone(),
            default_effort: default_effort.clone(),
        };
        c.model_efforts.insert(id.to_string(), efforts);
        if let Some(existing) = c.models.iter_mut().find(|x| x.id == id) {
            *existing = model;
        } else {
            c.models.push(model);
        }
    }
}

fn begin_codex_session(c:&mut Codex,tx:&crate::queue::Sender<Event>) {
                let resume = c.resume.take();
                let mut params = json!({
                    "cwd": c.proc_cwd(),
                    "sandbox": "workspace-write",
                    "approvalPolicy": "on-request",
                    "config": {"sandbox_workspace_write":{"writable_roots":[],"exclude_tmpdir_env_var":true,"exclude_slash_tmp":true}}
                });
                // Codex on Windows otherwise normally downgrades an explicit
                // workspace-write request to read-only when its native sandbox
                // backend is Disabled. Request the restricted-token backend for
                // this thread only; native constraints/returned policy remain
                // authoritative and there is no unrestricted fallback.
                #[cfg(windows)]
                { params["config"]["windows"]=json!({"sandbox":"unelevated"}); }
                if !c.selected_model.is_empty() && c.models.iter().any(|m| m.id == c.selected_model) {
                    params["model"] = json!(c.selected_model);
                }
                let method = if let Some(thread_id) = resume {
                    params["threadId"] = json!(thread_id);
                    params["excludeTurns"] = json!(true);
                    c.resume_attempted = true;
                    "thread/resume"
                } else {
                    "thread/start"
                };
                if let Err(e) = send_codex_request(c, method, params, Pending::CodexThread) {
                    let _ = tx.send(Event::Error(e));
                }
}
fn begin_acp_session(a:&mut Acp,tx:&crate::queue::Sender<Event>) {
            let resume = a.resume.take();
            let (method, params) = if let Some(session_id) = resume {
                (
                    "session/resume",
                    json!({
                        "sessionId": session_id,
                        "cwd": a.proc_cwd(),
                        "mcpServers": []
                    }),
                )
            } else {
                (
                    "session/new",
                    json!({"cwd": a.proc_cwd(), "mcpServers": []}),
                )
            };
            let pending = if method == "session/new" {
                Pending::AcpNew
            } else {
                Pending::AcpResume
            };
            if let Err(e) = send_acp_request(a, method, params, pending) {
                let _ = tx.send(Event::Error(e));
            }
}

fn codex_str<'a>(result: &'a Value, key: &str) -> Option<&'a str> {
    result.get(key).and_then(Value::as_str).filter(|text| !text.is_empty())
        .or_else(|| result.get("thread").and_then(|thread| thread.get(key)).and_then(Value::as_str).filter(|text| !text.is_empty()))
}

fn codex_value<'a>(result: &'a Value, key: &str) -> Option<&'a Value> {
    result.get(key).or_else(|| result.get("thread").and_then(|thread| thread.get(key)))
}

/// Thread start/resume echoes are actual state. A missing sandbox object, or a
/// workspace-write label without the temp carve-out flags, stays unbounded:
/// extra writable roots must not disappear behind the label.
fn observe_codex_thread(c: &mut Codex, result: &Value, tx: &crate::queue::Sender<Event>) -> bool {
    let returned_cwd=codex_str(result,"cwd");
    let bound=returned_cwd.is_some_and(|cwd|
        match (fractal_control::scope::canonical_directory(Path::new(cwd)),fractal_control::scope::canonical_directory(Path::new(&c.cwd))) {
            (Ok(actual),Ok(expected))=>actual==expected,_=>false,
        });
    if !bound { return false; }
    if let Some(model)=codex_str(result,"model") {c.actual_model=model.to_string();}
    if let Some(effort)=codex_str(result,"reasoningEffort").or_else(||codex_str(result,"effort")) {c.actual_effort=effort.to_string();}
    let sandbox=codex_value(result,"sandbox").or_else(||codex_value(result,"sandboxPolicy"));
    let _=tx.send(codex_scope_event(sandbox,returned_cwd.unwrap()));
    true
}

/// Only known policy fields enter this public explanation; arbitrary native
/// response strings and profile contents never enter diagnostics.
fn codex_scope_event(sandbox: Option<&Value>, cwd: &str) -> Event {
    let mut roots=vec![cwd.to_string()];
    let mut policy="unknown";let mut limited=false;let mut read_only=false;
    let mut reason="Native sandbox object is absent or unsupported; write scope remains unbounded.".to_string();
    if let Some(Value::Object(value))=sandbox {
        let kind=value.get("type").and_then(Value::as_str).unwrap_or("");
        read_only=matches!(kind,"readOnly"|"read-only");
        if read_only {
            policy="read-only";
            reason="Native read-only policy observed; this is not proof of an OS sandbox.".into();
        } else if matches!(kind,"workspaceWrite"|"workspace-write") {
            policy="workspace-write";
            let extra=value.get("writableRoots").or_else(||value.get("writable_roots")).and_then(Value::as_array);
            let env=value.get("excludeTmpdirEnvVar").or_else(||value.get("exclude_tmpdir_env_var")).and_then(Value::as_bool);
            let slash=value.get("excludeSlashTmp").or_else(||value.get("exclude_slash_tmp")).and_then(Value::as_bool);
            let valid=extra.filter(|v|v.len()<=64 && v.iter().all(|p|p.as_str().is_some_and(|s|Path::new(s).is_absolute())));
            if let Some(extra)=valid {
                limited=env==Some(true)&&slash==Some(true);
                roots.extend(extra.iter().map(|v|v.as_str().unwrap().to_string()));
            }
            let flag=|v:Option<bool>|match v {Some(true)=>"true",Some(false)=>"false",None=>"missing"};
            reason=format!("Native workspace-write observed; roots={}; excludeTmpdirEnvVar={}; excludeSlashTmp={}; write scope {}. Cooperative policy is not proof of an OS sandbox.",
                if valid.is_some(){"verified"}else{"missing_or_invalid"},flag(env),flag(slash),if limited{"limited"}else{"unbounded"});
        }
    }
    Event::Scope{policy:policy.into(),roots:if limited||read_only{roots}else{Vec::new()},confirmed_limited:limited,read_only,reason}
}

fn emit_codex_catalog(c: &Codex, tx: &crate::queue::Sender<Event>) {
    let efforts = c.models.iter().find(|model| model.id == c.actual_model)
        .or_else(|| c.models.iter().find(|model| model.id == c.selected_model))
        .map(|model| model.efforts.clone())
        .unwrap_or_default();
    let _ = tx.send(Event::Catalog {
        provider: "codex".into(),
        models: c.models.clone(),
        efforts,
        current_model: c.actual_model.clone(),
        current_effort: c.actual_effort.clone(),
        observed: !c.actual_model.is_empty() || !c.actual_effort.is_empty(),
    });
}

fn parse_options(value: &Value) -> Vec<Choice> {
    let mut out = Vec::new();
    let Some(arr) = value.as_array() else {
        return out;
    };
    for o in arr {
        if let Some(children) = o.get("options").and_then(|v| v.as_array()) {
            let group = o.get("group").and_then(|v| v.as_str()).unwrap_or("");
            for child in children {
                let v = child.get("value").and_then(Value::as_str).unwrap_or("").to_string();
                if v.is_empty() {
                    continue;
                }
                let name = child
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or(v.as_str())
                    .to_string();
                out.push(Choice {
                    id: v,
                    label: if group.is_empty() {
                        name
                    } else {
                        format!("{group} / {name}")
                    },
                    detail: child
                        .get("description")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                });
            }
        } else {
            let v = o.get("value").and_then(Value::as_str).unwrap_or("").to_string();
            if v.is_empty() {
                continue;
            }
            let name = o.get("name").and_then(|v| v.as_str()).unwrap_or(v.as_str()).to_string();
            out.push(Choice {
                id: v,
                label: name,
                detail: o
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
            });
        }
    }
    out
}

fn value_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn apply_grok_initialize_models(a: &mut Acp, result: &Value) {
    if a.provider != "grok" {
        return;
    }
    let Some(list) = result
        .get("_meta")
        .and_then(|m| m.get("modelState"))
        .and_then(|m| m.get("availableModels"))
        .and_then(|v| v.as_array())
    else {
        return;
    };
    let mut models = Vec::new();
    let mut efforts = Vec::new();
    for m in list {
        let id = m.get("modelId").and_then(|v| v.as_str()).unwrap_or("");
        if id.is_empty() {
            continue;
        }
        let meta = m.get("_meta").cloned().unwrap_or(Value::Null);
        let mut model_efforts = Vec::new();
        if let Some(arr) = meta.get("reasoningEfforts").and_then(|v| v.as_array()) {
            for e in arr {
                let eid = e.get("value").and_then(|v| v.as_str()).unwrap_or("");
                if eid.is_empty() {
                    continue;
                }
                model_efforts.push(Choice {
                    id: eid.to_string(),
                    label: e
                        .get("label")
                        .and_then(|v| v.as_str())
                        .unwrap_or(eid)
                        .to_string(),
                    detail: e
                        .get("description")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                });
            }
        }
        if efforts.is_empty() {
            efforts = model_efforts.clone();
        }
        let default_effort = meta
            .get("reasoningEffort")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        models.push(ModelChoice {
            id: id.to_string(),
            label: m.get("name").and_then(|v| v.as_str()).unwrap_or(id).to_string(),
            detail: m
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            efforts: model_efforts,
            default_effort,
        });
    }
    if !models.is_empty() {
        for m in &mut models {
            if m.efforts.is_empty() {
                m.efforts = efforts.clone();
            }
            if m.default_effort.is_empty() {
                m.default_effort = a.actual_effort.clone();
            }
        }
        if a.models.is_empty() {
            a.models = models;
            if let Some(current) = result
                .get("_meta")
                .and_then(|m| m.get("modelState"))
                .and_then(|m| m.get("currentModelId"))
                .and_then(|v| v.as_str())
            {
                a.actual_model = current.to_string();
                if a.selected_model.is_empty() {
                    a.selected_model = current.to_string();
                }
            }
            if a.efforts.is_empty() {
                a.efforts = efforts;
            }
        }
    }
}

fn apply_acp_config(a: &mut Acp, result: &Value) {
    let options = result
        .get("configOptions")
        .and_then(|v| v.as_array())
        .cloned()
        .or_else(|| {
            result
                .get("_meta")
                .and_then(|m| m.get("x.ai/sessionConfig"))
                .and_then(|v| v.get("options"))
                .and_then(|v| v.as_array())
                .cloned()
        });
    let Some(options) = options else {
        return;
    };
    a.config_options_present=true;
    a.mode_config_id.clear();a.actual_mode.clear();a.mode_choices.clear();a.mode_route.clear();
    if let Some(option)=options.iter().find(|o|o.get("category").and_then(Value::as_str)==Some("mode")||o.get("id").and_then(Value::as_str)==Some("mode")) {
        if option.get("type").and_then(Value::as_str)==Some("select") {
            if let (Some(id),Some(current))=(option.get("id").and_then(Value::as_str).filter(|s|!s.is_empty()),option.get("currentValue").and_then(Value::as_str)) {
                a.mode_config_id=id.to_string();a.actual_mode=current.to_string();
                let choices=parse_options(option.get("options").unwrap_or(&Value::Null));
                a.mode_choices=choices.into_iter().map(|c|OfferedMode{id:c.id,name:c.label,description:c.detail}).collect();
                if !a.mode_choices.is_empty() {a.mode_route="session/set_config_option".into();}
            }
        }
    }
    let mut model_values: Vec<Choice> = Vec::new();
    let mut efforts = Vec::new();
    let mut current_model = None;
    let mut current_effort = None;
    for o in &options {
        let id = o.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let category = o.get("category").and_then(|v| v.as_str()).unwrap_or("");
        let current = o.get("currentValue").and_then(Value::as_str).map(str::to_string);
        if id == a.model_config_id || id == "model" || (a.model_config_id == "model" && category == "model") {
            if !id.is_empty() { a.model_config_id = id.to_string(); }
            model_values = parse_options(o.get("options").unwrap_or(&Value::Null));
            current_model = current.clone();
        }
        if id == a.effort_config_id || id == "reasoning_effort" || (a.effort_config_id == "reasoning_effort" && category == "thought_level") {
            if !id.is_empty() { a.effort_config_id = id.to_string(); }
            efforts = parse_options(o.get("options").unwrap_or(&Value::Null));
            current_effort = current.clone();
        }
    }
    if !model_values.is_empty() {
        let default_effort = current_effort.clone().unwrap_or_default();
        let models: Vec<ModelChoice> = model_values
            .into_iter()
            .map(|m| ModelChoice {
                id: m.id,
                label: m.label,
                detail: m.detail,
                efforts: efforts.clone(),
                default_effort: default_effort.clone(),
            })
            .collect();
        a.models = models;
        if let Some(current) = current_model.filter(|v| !v.is_empty()) {
            a.actual_model = current;
        }
        if a.selected_model.is_empty() && !a.actual_model.is_empty() {
            a.selected_model = a.actual_model.clone();
        }
    }
    if !efforts.is_empty() {
        a.efforts = efforts;
        if let Some(current) = current_effort.filter(|v| !v.is_empty()) {
            a.actual_effort = current;
        }
        if a.selected_effort.is_empty() && !a.actual_effort.is_empty() {
            a.selected_effort = a.actual_effort.clone();
        }
    }
}

fn option_current(result: &Value, config_id: &str) -> Option<String> {
    let options = result.get("configOptions").and_then(Value::as_array)
        .or_else(|| result.pointer("/_meta/x.ai/sessionConfig/options").and_then(Value::as_array))?;
    let option = options.iter().find(|option| option.get("id").and_then(Value::as_str) == Some(config_id))?;
    option.get("currentValue").and_then(Value::as_str).map(str::to_string)
}

fn emit_acp_commands(update: &Value, tx: &crate::queue::Sender<Event>) {
    let Some(list) = update.get("availableCommands").and_then(Value::as_array) else {
        let _ = tx.send(Event::Commands { status: "unknown".into(), commands: Vec::new() });
        return;
    };
    let mut commands = Vec::new();
    for item in list {
        let name = item.get("name").and_then(Value::as_str).unwrap_or("");
        if name.is_empty() || name.contains(['/', '\\', '\n', '\r', ' ']) {
            continue;
        }
        commands.push(OfferedCommand {
            id: name.to_string(),
            name: name.to_string(),
            description: item.get("description").and_then(Value::as_str).unwrap_or("").to_string(),
            input_hint: item.pointer("/input/hint").and_then(Value::as_str).map(str::to_string),
        });
    }
    let _ = tx.send(Event::Commands { status: "advertised".into(), commands });
}

fn emit_acp_modes(a: &mut Acp, result: &Value, tx: &crate::queue::Sender<Event>) {
    if a.config_options_present {
        let _=tx.send(Event::Modes{current_id:a.actual_mode.clone(),available:a.mode_choices.clone(),route:a.mode_route.clone()});return;
    }
    let Some(modes) = result.get("modes") else { return; };
    let current_id = modes.get("currentModeId").and_then(Value::as_str).unwrap_or("").to_string();
    let mut available = Vec::new();
    if let Some(list) = modes.get("availableModes").and_then(Value::as_array) {
        for item in list {
            let id = item.get("id").and_then(Value::as_str).unwrap_or("");
            if id.is_empty() { continue; }
            available.push(OfferedMode {
                id: id.to_string(),
                name: item.get("name").and_then(Value::as_str).unwrap_or(id).to_string(),
                description: item.get("description").and_then(Value::as_str).unwrap_or("").to_string(),
            });
        }
    }
    a.actual_mode=current_id.clone();a.mode_choices=available.clone();a.mode_config_id.clear();
    a.mode_route=if available.is_empty() {String::new()}else{"session/set_mode".into()};
    let _ = tx.send(Event::Modes { current_id, available, route:a.mode_route.clone() });
}

fn emit_acp_catalog(a: &Acp, tx: &crate::queue::Sender<Event>) {
    let _ = tx.send(Event::Catalog {
        provider: a.provider.clone(),
        models: a.models.clone(),
        efforts: a.efforts.clone(),
        current_model: a.actual_model.clone(),
        current_effort: a.actual_effort.clone(),
        observed: !a.actual_model.is_empty() || !a.actual_effort.is_empty(),
    });
}

fn handle_notification(l: &mut Live, v: Value, tx: &crate::queue::Sender<Event>, diag: &mut DiagEmitter) {
    let method = v.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let params = v.get("params").cloned().unwrap_or(Value::Null);
    match l {
        Live::Codex(c) => handle_codex_notification(c, method, &params, tx, diag),
        Live::Acp(a) => handle_acp_notification(a, method, &params, tx),
    }
}

fn codex_http_code(p: &Value) -> Option<i32> {
    p.pointer("/error/codexErrorInfo/responseStreamDisconnected/httpStatusCode")
        .and_then(Value::as_u64)
        .and_then(|code| i32::try_from(code).ok())
        .filter(|code| (100..=599).contains(code))
}

/// The native error message and `additionalDetails` are arbitrary payloads and
/// are deliberately not read. Only the known HTTP status, if present, changes
/// the safe label.
#[cfg(test)]
fn codex_error_text(p: &Value) -> String {
    match codex_http_code(p) {
        Some(401) => "Codex: требуется авторизация в выбранном подключении (HTTP 401); детали исключены".into(),
        Some(403) => "Codex: доступ отклонён (HTTP 403); детали исключены".into(),
        Some(code) => format!("Codex: ошибка native CLI (HTTP {code}); детали исключены"),
        None => "Codex: ошибка native CLI; детали исключены".into(),
    }
}

/// Attach an attempt only when the notification carries a turn id that matches
/// the confirmed current turn.
fn codex_notification_attempt(c: &Codex, p: &Value) -> Option<String> {
    let turn_id = p.get("turnId").and_then(Value::as_str).filter(|id| !id.is_empty())?;
    if c.turn_id.as_deref() == Some(turn_id) {
        c.current_attempt.clone()
    } else {
        None
    }
}

fn handle_codex_notification(
    c: &mut Codex,
    method: &str,
    p: &Value,
    tx: &crate::queue::Sender<Event>,
    diag: &mut DiagEmitter,
) {
    // A second client (the native TUI) can start a new thread after `/clear`.
    // The notification carries the new native ID; rebind before the ordinary
    // thread filter drops it as "another thread".
    if method == "thread/started" {
        let id = p
            .get("threadId")
            .and_then(Value::as_str)
            .or_else(|| p.get("thread").and_then(|thread| thread.get("id")).and_then(Value::as_str));
        if let Some(id) = id.filter(|id| !id.is_empty()) {
            if c.thread_id.as_deref() != Some(id) {
                c.thread_id = Some(id.to_string());
                c.turn_id = None;
                c.busy = false;
                c.current_attempt = None;
                let _ = tx.send(Event::SessionReady { native_id: id.to_string() });
                let _ = tx.send(Event::Status("Native thread switched by another client".into()));
            }
        }
        return;
    }
    if p.get("threadId").and_then(Value::as_str).is_some_and(|id| c.thread_id.as_deref() != Some(id)) { return; }
    if method.starts_with("item/") && p.get("turnId").and_then(Value::as_str) != c.turn_id.as_deref() { return; }
    if method.starts_with("item/") {
        let turn_id = p.get("turnId").and_then(|v| v.as_str()).unwrap_or("");
        if !turn_id.is_empty() && c.turn_id.as_deref() != Some(turn_id) {
            return;
        }
    }
    match method {
        "turn/started" => {
            c.busy = true;
            let id = p
                .get("turn")
                .and_then(|t| t.get("id"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if !id.is_empty() {
                c.turn_id = Some(id.to_string());
            }
            // The turn/start response is the acceptance point and emits
            // TurnStarted through the request/response path.
        }
        "turn/completed" => {
            let turn = p.get("turn").cloned().unwrap_or(Value::Null);
            let id = turn.get("id").and_then(|v| v.as_str()).unwrap_or("");
            if id.is_empty() {
                if let Some(attempt_id)=c.current_attempt.take() {
                    c.busy=false;
                    let _=tx.send(Event::TurnDone{attempt_id,status:"unknown".into(),detail:"native terminal omitted its exact turn id".into()});
                }
                return;
            }
            if !id.is_empty() && c.turn_id.as_deref() != Some(id) {
                return;
            }
            let status = match turn
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
            {
                known @ ("completed" | "failed" | "interrupted" | "cancelled") => {
                    known.to_string()
                }
                _ => "unknown".to_string(),
            };
            // The native error text is arbitrary and is not retained. The
            // status still distinguishes a failed turn from completion.
            let has_error = turn.get("error").is_some_and(|error| !error.is_null());
            c.busy = false;
            c.cancel_deadline = None;
            c.cancel_pending = false;
            c.turn_id = None;
            let attempt_id = c.current_attempt.take().unwrap_or_default();
            let timing = c.timing.turn_at.take();
            emit_turn_timing(tx, diag, "codex", c.proc.epoch, timing,
                Some(attempt_id.clone()), true);
            let detail = if has_error {
                "ошибка хода; детали исключены".to_string()
            } else {
                String::new()
            };
            let status=if has_error && status=="completed" {"failed".to_string()}else{status};
            c.proc.observe_activity(tx,false);
            let _=tx.send(Event::NativeTerminal{attempt_id:attempt_id.clone(),status:status.clone(),native_turn_id:(!id.is_empty()).then(||id.to_string())});
            let _ = tx.send(Event::TurnDone {
                attempt_id,
                status,
                detail,
            });
        }
        "item/agentMessage/delta" => {
            let id = p.get("itemId").and_then(|v| v.as_str()).unwrap_or("");
            let delta = p.get("delta").and_then(|v| v.as_str()).unwrap_or("");
            if !id.is_empty() && !delta.is_empty() {
                let _ = tx.send(Event::AssistantDelta {
                    id: id.to_string(),
                    delta: delta.to_string(),
                });
            }
        }
        "item/started" => {
            let item = p.get("item").cloned().unwrap_or(Value::Null);
            let id = item.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let typ=item.get("type").and_then(|v|v.as_str()).unwrap_or("");
            if !matches!(typ,""|"agentMessage"|"reasoning"|"userMessage"|"hookPrompt") {emit_tool_activity(tx,id,true);}
            match item.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                "agentMessage" => {
                    send_display_policy(tx, id, &item);
                    let _ = tx.send(Event::AssistantStart { id: id.into() });
                }
                "reasoning" => {
                    let text = item
                        .get("summary")
                        .and_then(|v| v.as_array())
                        .map(|a| {
                            a.iter()
                                .filter_map(|v| v.as_str())
                                .collect::<Vec<_>>()
                                .join(" ")
                        })
                        .unwrap_or_default();
                    let _ = tx.send(Event::Tool {
                evidence: None,
                        id: id.into(),
                        title: "reasoning".into(),
                        detail: truncate(&text, 1200),
                        status: "running".into(),
                    });
                }
                "commandExecution" => {
                    let cmd = item.get("command").and_then(|v| v.as_str()).unwrap_or("");
                    let _ = tx.send(Event::Tool {
                evidence: None,
                        id: id.into(),
                        title: "command".into(),
                        detail: truncate(cmd, 1200),
                        status: "running".into(),
                    });
                }
                "fileChange" => {
                    let _ = tx.send(Event::Tool {
                evidence: None,
                        id: id.into(),
                        title: "file change".into(),
                        detail: "изменение файлов".into(),
                        status: "running".into(),
                    });
                }
                "mcpToolCall" => {
                    let server = item.get("server").and_then(|v| v.as_str()).unwrap_or("");
                    let tool = item.get("tool").and_then(|v| v.as_str()).unwrap_or("");
                    let _ = tx.send(Event::Tool {
                evidence: None,
                        id: id.into(),
                        title: format!("{server}/{tool}"),
                        detail: "MCP tool".into(),
                        status: "running".into(),
                    });
                }
                "userMessage" | "hookPrompt" => {}
                other if !other.is_empty() => {
                    let _ = tx.send(Event::Tool {
                evidence: None,
                        id: id.into(),
                        title: other.into(),
                        detail: truncate(&item.to_string(), 800),
                        status: "running".into(),
                    });
                }
                _ => {}
            }
        }
        "item/completed" => {
            let item = p.get("item").cloned().unwrap_or(Value::Null);
            let id = item.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let typ = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if typ == "contextCompaction" {
                let thread_id = p.get("threadId").and_then(Value::as_str).unwrap_or("");
                if !id.is_empty() && !thread_id.is_empty() {
                    let _ = tx.send(Event::ContextCompacted {
                        thread_id: thread_id.into(),
                        item_id: id.into(),
                        source: "item/completed".into(),
                    });
                }
            } else if typ == "agentMessage" {
                send_display_policy(tx, id, &item);
                let text = item.get("text").and_then(|v| v.as_str()).unwrap_or("");
                let _ = tx.send(Event::AssistantDone {
                    id: id.into(),
                    text: text.into(),
                });
            } else if typ == "userMessage" || typ == "hookPrompt" {
                // The window already renders the submitted user message.
            } else if typ == "reasoning" {
                let summary = item
                    .get("summary")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str())
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .unwrap_or_default();
                let status = item
                    .get("status")
                    .and_then(|v| v.as_str())
                    .unwrap_or("done");
                let _ = tx.send(Event::Tool {
                evidence: None,
                    id: id.into(),
                    title: "reasoning".into(),
                    detail: if summary.is_empty() {
                        "reasoning завершён".into()
                    } else {
                        truncate(&summary, 2400)
                    },
                    status: status.into(),
                });
            } else if !typ.is_empty() {
                emit_tool_activity(tx,id,false);
                let detail = match typ {
                    "commandExecution" => {
                        let command = item
                            .get("command")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        let output = item
                            .get("aggregatedOutput")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        if output.is_empty() {
                            format!("$ {command}")
                        } else {
                            format!("$ {command}\n{output}")
                        }
                    }
                    "fileChange" => item
                        .get("changes")
                        .map(|v| v.to_string())
                        .unwrap_or_default(),
                    _ => item.to_string(),
                };
                let status = item
                    .get("status")
                    .and_then(|v| v.as_str())
                    .unwrap_or("done");
                let _ = tx.send(Event::Tool {
                evidence: codex_command_evidence(&item),
                    id: id.into(),
                    title: typ.into(),
                    detail: truncate(&detail, 1600),
                    status: status.into(),
                });
            }
        }
        "error" => {
            // An explicit old native turn is not an unscoped connection error.
            if p.get("turnId").and_then(Value::as_str).filter(|id| !id.is_empty())
                .is_some_and(|id| c.turn_id.as_deref() != Some(id))
            {
                return;
            }
            let retry = p.get("willRetry").and_then(|v| v.as_bool()).unwrap_or(false);
            let code = codex_http_code(p);
            let attempt = codex_notification_attempt(c, p);
            let kind = match code {
                Some(401) => DiagKind::AuthError,
                Some(403) => DiagKind::AccessDenied,
                _ if retry => DiagKind::Retry,
                _ => DiagKind::RpcError,
            };
            let mut event = Diagnostic::new("codex", c.proc.epoch);
            event.stage = if c.busy || c.current_attempt.is_some() {
                DiagStage::Turn
            } else if c.thread_id.is_none() {
                if c.timing.init_at.is_none() {
                    DiagStage::Handshake
                } else if c.timing.catalog_at.is_none() {
                    DiagStage::Catalog
                } else {
                    DiagStage::Session
                }
            } else {
                DiagStage::Unknown
            };
            event.source = DiagSource::NativeEvent;
            event.attempt = attempt;
            event.code = code;
            event.retrying = retry;
            event.set_kind(kind);
            diag.emit(tx, event);
            // This observation belongs only to the bounded diagnostic lane.
            // Event::Error persists conversation/handoff data and would also
            // recreate an unbounded retry-diagnostic backlog.
        }
        "thread/status/changed" => {
            let typ = p
                .get("status")
                .and_then(|s| s.get("type"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if typ == "active" {
                c.busy = true;
            }
        }
        "thread/settings/updated" => {
            let settings = p.get("threadSettings").cloned().unwrap_or_else(|| p.clone());
            observe_codex_thread(c, &settings, tx);
            emit_codex_catalog(c, tx);
        }
        "thread/tokenUsage/updated" => {
            let usage = p.get("tokenUsage").cloned().unwrap_or(Value::Null);
            let used = usage
                .get("total")
                .and_then(|t| t.get("totalTokens"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let size = usage
                .get("modelContextWindow")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            if used > 0 || size > 0 {
                let _ = tx.send(Event::Context { used, size });
            }
        }
        "serverRequest/resolved" => {
            // The permission card is closed by the response command; nothing else.
        }
        _ => {}
    }
}

fn handle_acp_notification(a: &mut Acp, method: &str, p: &Value, tx: &crate::queue::Sender<Event>) {
    if method == "session/update" {
        if p.get("sessionId").and_then(Value::as_str) != a.session_id.as_deref() { return; }
        let update = p.get("update").cloned().unwrap_or(Value::Null);
        handle_acp_update(a, &update, tx);
    } else if method == "_x.ai/session_notification" {
        let update = p.get("update").cloned().unwrap_or(Value::Null);
        let kind = update
            .get("sessionUpdate")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if kind == "turn_completed" && a.busy && a.cancel_deadline.is_some() {
            // The explicit prompt response is authoritative; this only keeps
            // the cancel window from becoming a false unknown.
            a.cancel_deadline = Some(Instant::now() + Duration::from_secs(30));
        }
    } else if method == "_x.ai/models/update" {
        let mut fake = Value::Object(Default::default());
        fake["configOptions"] = json!([]);
        // Grok's update has availableModels but no configOptions; preserve the
        // current menu and let config_option_update drive changes.
        let _ = &mut fake;
        if let Some(arr) = p.get("availableModels").and_then(|v| v.as_array()) {
            let mut models = Vec::new();
            for m in arr {
                let id = m.get("modelId").and_then(|v| v.as_str()).unwrap_or("");
                if id.is_empty() {
                    continue;
                }
                models.push(ModelChoice {
                    id: id.into(),
                    label: m.get("name").and_then(|v| v.as_str()).unwrap_or(id).into(),
                    detail: m
                        .get("description")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .into(),
                    efforts: a.efforts.clone(),
                    default_effort: a.selected_effort.clone(),
                });
            }
            if !models.is_empty() {
                a.models = models;
                if a.selected_model.is_empty() && !a.actual_model.is_empty() {
                    a.selected_model = a.actual_model.clone();
                }
                emit_acp_catalog(a, tx);
            }
        }
    }
}

fn emit_tool_activity(tx:&crate::queue::Sender<Event>,id:&str,pending:bool) {
    let id=(!id.is_empty()&&id.len()<=512).then(||id.to_string());
    let _=tx.send(Event::ToolActivity{id,pending});
}

fn handle_acp_update(a: &mut Acp, u: &Value, tx: &crate::queue::Sender<Event>) {
    let kind = u.get("sessionUpdate").and_then(|v| v.as_str()).unwrap_or("");
    match kind {
        "agent_message_chunk" => {
            let text = u
                .get("content")
                .and_then(|c| c.get("text"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if text.is_empty() {
                return;
            }
            let id = u
                .get("messageId")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .or_else(|| a.current_assistant.clone())
                .unwrap_or_else(|| {
                    a.assistant_counter += 1;
                    crate::model::new_id("acp-assistant")
                });
            if a.current_assistant.as_deref() != Some(id.as_str()) {
                a.current_assistant = Some(id.clone());
                a.current_thought = None;
                a.current_thought_text.clear();
                let _ = tx.send(Event::AssistantStart { id: id.clone() });
            }
            let _ = tx.send(Event::AssistantDelta {
                id,
                delta: text.to_string(),
            });
        }
        "agent_thought_chunk" => {
            let text = u
                .get("content")
                .and_then(|c| c.get("text"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if text.is_empty() {
                return;
            }
            let id = a
                .current_thought
                .clone()
                .unwrap_or_else(|| {
                    a.thought_counter += 1;
                    a.current_thought_text.clear();
                    crate::model::new_id("thought")
                });
            a.current_thought = Some(id.clone());
            a.current_thought_text.push_str(text);
            let _ = tx.send(Event::Tool {
                evidence: None,
                id,
                title: "thought".into(),
                detail: truncate(&a.current_thought_text, 2400),
                status: "running".into(),
            });
        }
        "tool_call" | "tool_call_update" => {
            a.current_thought = None;
            a.current_thought_text.clear();
            let call = u.get("toolCall").cloned().unwrap_or_else(|| u.clone());
            let id = call
                .get("toolCallId")
                .and_then(|v| v.as_str())
                .unwrap_or("tool");
            let title = call
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("tool")
                .to_string();
            let status = call
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("running");
            let actual_id=call.get("toolCallId").and_then(Value::as_str).unwrap_or("");
            let pending=!matches!(status,"completed"|"done"|"failed"|"error"|"cancelled"|"rejected"|"denied");
            emit_tool_activity(tx,actual_id,pending);
            let detail = call
                .get("content")
                .map(|v| v.to_string())
                .or_else(|| call.get("rawInput").map(|v| v.to_string()))
                .unwrap_or_default();
            a.tool_titles.insert(id.to_string(), title.clone());
            let _ = tx.send(Event::Tool {
                evidence: command_evidence(&call, &format!("{}/tool_call/exitCode", a.provider), !pending),
                id: id.into(),
                title,
                detail: truncate(&detail, 1600),
                status: status.into(),
            });
        }
        "config_option_update" => {
            apply_acp_config(a, u);
            emit_acp_modes(a,u,tx);
            emit_acp_catalog(a, tx);
        }
        "usage_update" => {
            let used = u.get("used").and_then(|v| v.as_u64()).unwrap_or(0);
            let size = u.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
            let _ = tx.send(Event::Context { used, size });
        }
        "session_info_update" => {
            let title = u
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if !title.is_empty() {
                let _ = tx.send(Event::Notice(format!("сессия: {title}")));
            }
        }
        "available_commands_update" => emit_acp_commands(u, tx),
        "current_mode_update" => {
            if a.config_options_present {return;}
            let id = u.get("currentModeId").and_then(|v| v.as_str()).unwrap_or("");
            a.actual_mode=id.to_string();
            if id.is_empty() {
                let _ = tx.send(Event::ModeCurrent { id: String::new() });
            } else {
                let _ = tx.send(Event::ModeCurrent { id: id.to_string() });
            }
        }
        "user_message_chunk" => {}
        "plan" => {
            let entries = u
                .get("entries")
                .map(|v| v.to_string())
                .unwrap_or_default();
            let _ = tx.send(Event::Tool {
                evidence: None,
                id: "plan".into(),
                title: "plan".into(),
                detail: truncate(&entries, 2000),
                status: "info".into(),
            });
        }
        "" => {}
        other => {
            let _ = tx.send(Event::Tool {
                evidence: None,
                id: format!("event-{other}"),
                title: other.into(),
                detail: truncate(&u.to_string(), 1200),
                status: "info".into(),
            });
        }
    }
}

fn handle_server_request(l: &mut Live, v: Value, tx: &crate::queue::Sender<Event>) {
    let id = v.get("id").cloned().unwrap_or(Value::Null);
    let method = v
        .get("method")
        .and_then(|m| m.as_str())
        .unwrap_or("")
        .to_string();
    let params = v.get("params").cloned().unwrap_or(Value::Null);
    match l {
        Live::Codex(c) => {
            if params.get("threadId").and_then(Value::as_str).is_some_and(|id| c.thread_id.as_deref() != Some(id))
                || params.get("turnId").and_then(Value::as_str).is_some_and(|id| c.turn_id.as_deref() != Some(id)) { return; }
            match method.as_str() {
                "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                    let title = if method.contains("command") {
                        "Разрешение на команду"
                    } else {
                        "Разрешение на изменение файлов"
                    };
                    let detail = serde_json::to_string_pretty(&params).unwrap_or_else(|_| method.clone());
                    let options = codex_approval_options(&method, &params);
                    let key = id.to_string();
                    c.permissions.insert(
                        key.clone(),
                        PermissionEntry {
                            id: id.clone(),
                            kind: PermissionKind::CodexCommand { allowed:options.iter().map(|o| o.id.clone()).collect() },
                            method: method.clone(),
                        },
                    );
                    let _ = tx.send(Event::Permission(PermissionRequest {
                        id: key,
                        title: title.into(),
                        detail,
                        options,
                    }));
                }
                "item/permissions/requestApproval" => {
                    let detail = params
                        .get("reason")
                        .and_then(|v| v.as_str())
                        .unwrap_or("запрос дополнительных прав")
                        .to_string();
                    let options = vec![
                        PermissionOption { id: "grant".into(), label: "Разрешить запрошенное".into(), kind: "allow_once".into() },
                        PermissionOption { id: "deny".into(), label: "Отклонить".into(), kind: "reject_once".into() },
                    ];
                    let key = id.to_string();
                    c.permissions.insert(
                        key.clone(),
                        PermissionEntry {
                            id: id.clone(),
                            kind: PermissionKind::CodexPermission { params: params.clone() },
                            method: method.clone(),
                        },
                    );
                    let _ = tx.send(Event::Permission(PermissionRequest {
                        id: key,
                        title: "Дополнительные права".into(),
                        detail: truncate(&detail, 1200),
                        options,
                    }));
                }
                _ => {
                    let _ = tx.send(Event::Notice(format!(
                        "необработанный запрос Codex: {method}"
                    )));
                    let _ = c.proc.write(&codex_message(json!({
                        "id": id,
                        "error": {"code": -32601, "message": format!("unsupported: {method}")}
                    })));
                }
            }
        }
        Live::Acp(a) => {
            if method == "session/request_permission" {
                if params.get("sessionId").and_then(Value::as_str) != a.session_id.as_deref() { return; }
                let call = params.get("toolCall").cloned().unwrap_or(Value::Null);
                let title = call
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Запрос разрешения")
                    .to_string();
                let detail = serde_json::to_string_pretty(&call).unwrap_or_else(|_| "неизвестная операция".into());
                let mut options = Vec::new();
                if let Some(list) = params.get("options").and_then(|v| v.as_array()) {
                    for o in list {
                        let oid = o.get("optionId").and_then(|v| v.as_str()).unwrap_or("");
                        if oid.is_empty() {
                            continue;
                        }
                        options.push(PermissionOption {
                            id: oid.to_string(),
                            kind: o.get("kind").and_then(Value::as_str).unwrap_or("").into(),
                            label: o
                                .get("name")
                                .and_then(|v| v.as_str())
                                .unwrap_or(oid)
                                .to_string(),
                        });
                    }
                }
                if options.is_empty() {
                    options.push(PermissionOption {
                        id: "cancelled".into(),
                        label: "Отменить".into(),
                        kind: "reject_once".into(),
                    });
                }
                let key = id.to_string();
                a.permissions.insert(
                    key.clone(),
                    PermissionEntry {
                        id: id.clone(),
                        kind: PermissionKind::Acp,
                        method: method.clone(),
                    },
                );
                let _ = tx.send(Event::Permission(PermissionRequest {
                    id: key,
                    title,
                    detail,
                    options,
                }));
            } else {
                let _ = tx.send(Event::Notice(format!(
                    "необработанный запрос ACP: {method}"
                )));
                let _ = a.proc.write(&acp_message(json!({
                    "id": id,
                    "error": {"code": -32601, "message": format!("unsupported: {method}")}
                })));
            }
        }
    }
}

fn respond_codex_permission(c: &mut Codex, key: &str, option: &str, tx: &crate::queue::Sender<Event>) {
    let Some(entry) = c.permissions.get(key) else {
        let _ = tx.send(Event::Error("запрос разрешения уже неактуален".into()));
        return;
    };
    let result = match &entry.kind {
        PermissionKind::CodexCommand { allowed } => {
            if !allowed.iter().any(|id| id == option) {
                let _ = tx.send(Event::Error("этот вариант не был предложен native CLI; ответ не отправлен".into()));
                return;
            }
            json!({"decision": option})
        }
        PermissionKind::CodexPermission { params } => {
            if option == "grant" {
                json!({"permissions": params.get("permissions").cloned().unwrap_or(json!({})), "scope": "turn"})
            } else {
                json!({"permissions": {}, "scope": "turn"})
            }
        }
        PermissionKind::Acp => json!({}),
    };
    let msg = codex_message(json!({"id": entry.id, "result": result}));
    let method = entry.method.clone();
    if let Err(e) = c.proc.write(&msg) {
        let _ = tx.send(Event::Error(format!("ответ на разрешение: {e}")));
    } else {
        c.permissions.remove(key);
        let _ = tx.send(Event::PermissionResolved { id: key.into() });
        let _ = tx.send(Event::Notice(format!(
            "разрешение: {} ({})",
            option, method
        )));
    }
}

fn codex_approval_options(method: &str, params: &Value) -> Vec<PermissionOption> {
    if !params.is_object() {
        return Vec::new();
    }
    // Native 0.167.2 has an optional, nullable command decision list and no
    // decision-list field on file-change requests. Missing/null therefore uses
    // the method's documented string decisions; an explicit list stays binding.
    let defaults: &[&str] = match method {
        "item/commandExecution/requestApproval" => match params.get("kind") {
            None => &["accept", "acceptForSession", "decline", "cancel"],
            Some(Value::String(kind)) if matches!(kind.as_str(), "command" | "writeStdin") =>
                &["accept", "acceptForSession", "decline", "cancel"],
            Some(Value::String(kind)) if kind == "humanCommand" => &["accept", "decline", "cancel"],
            _ => return Vec::new(),
        },
        "item/fileChange/requestApproval" => &["accept", "acceptForSession", "decline", "cancel"],
        _ => return Vec::new(),
    };
    let decisions: Vec<&str> = match params.get("availableDecisions") {
        None | Some(Value::Null) => defaults.to_vec(),
        Some(Value::Array(decisions)) => decisions.iter().filter_map(Value::as_str).collect(),
        _ => return Vec::new(),
    };
    let mut options = Vec::new();
    for decision in decisions {
        if !defaults.contains(&decision) || options.iter().any(|o: &PermissionOption| o.id == decision) {
            continue;
        }
        let (label, kind) = match decision {
            "accept" => ("Разрешить один раз", "allow_once"),
            "acceptForSession" => ("Разрешить на сессию", "allow_always"),
            "decline" if method == "item/fileChange/requestApproval" => ("Отклонить изменение файлов", "reject_once"),
            "decline" => ("Отклонить команду", "reject_once"),
            "cancel" => ("Отменить текущий ход", "cancel_turn"),
            // Structured exec/network policy amendments require a separate
            // native response shape; they are never an allow-always alias.
            _ => continue,
        };
        options.push(PermissionOption { id:decision.into(), label:label.into(), kind:kind.into() });
    }
    options
}

fn respond_acp_permission(a: &mut Acp, key: &str, option: &str, tx: &crate::queue::Sender<Event>) {
    let Some(entry) = a.permissions.get(key) else {
        let _ = tx.send(Event::Error("запрос разрешения уже неактуален".into()));
        return;
    };
    let result = if option == "cancelled" {
        json!({"outcome": {"outcome": "cancelled"}})
    } else {
        json!({"outcome": {"outcome": "selected", "optionId": option}})
    };
    let msg = acp_message(json!({"id": entry.id, "result": result}));
    if let Err(e) = a.proc.write(&msg) {
        let _ = tx.send(Event::Error(format!("ответ на разрешение: {e}")));
    } else {
        a.permissions.remove(key);
        let _ = tx.send(Event::PermissionResolved { id: key.into() });
        let _ = tx.send(Event::Notice(format!("разрешение: {option}")));
    }
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}

#[cfg(test)]
#[allow(private_interfaces, private_bounds)]
pub(crate) mod test_support {
    use super::*;

    pub(crate) fn test_codex(proc: Proc) -> Codex {
        Codex {
            proc,
            cwd: ".".into(),
            next_id: 1,
            pending: HashMap::new(),
            thread_id: None,
            turn_id: None,
            current_attempt: None,
            busy: false,
            cancel_pending: false,
            cancel_deadline: None,
            selected_model: "test-model".into(),
            selected_effort: "low".into(),
            actual_model: String::new(),
            actual_effort: String::new(),
            resume: None,
            resume_attempted: false,
            resume_fallback_done: false,
            models: Vec::new(),
            model_efforts: HashMap::new(),
            permissions: HashMap::new(),
            timing: Timing::default(),
            turn_components: None,
        }
    }

    /// Real child process + the production bounded readers + the production
    /// owner-side wire handling. The batch peer emits only synthetic ASCII
    /// lines; no native CLI, auth home or user data is touched.
    pub(crate) fn run_codex_fixture_events(
        home: &Path,
        stdout_lines: &[&str],
        stderr_lines: &[&str],
        epoch: u64,
        configure: impl FnOnce(&mut Codex),
    ) -> Vec<Event> {
        let script = std::env::temp_dir().join(format!(
            "fractal-peer-{}.cmd",
            crate::model::new_id("fixture")
        ));
        let mut batch = String::from("@echo off\r\n");
        for line in stderr_lines {
            batch.push_str(&format!("echo {line} 1>&2\r\n"));
        }
        for line in stdout_lines {
            batch.push_str(&format!("echo {line}\r\n"));
        }
        batch.push_str("exit /b 0\r\n");
        std::fs::write(&script, batch).unwrap();

        let mut cmd = ProcessCommand::new("cmd.exe");
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd.arg("/c")
            .arg(&script)
            .current_dir(home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let (proto_tx, proto_rx) = wire_channel();
        let (diag_tx, diag_rx) = mpsc::sync_channel::<Wire>(DIAG_WIRE_CAPACITY);
        let dropped = Arc::new(AtomicU64::new(0));
        let proc = spawn_command(
            cmd,
            "codex",
            &home.to_string_lossy(),
            epoch,
            home,
            &proto_tx,
            &diag_tx,
            &dropped,
        )
        .unwrap();
        let mut codex = test_codex(proc);
        configure(&mut codex);
        let mut live = Some(Live::Codex(codex));
        let (event_tx, event_rx) = event_channel();
        let mut diag = DiagEmitter::new();
        let deadline = Instant::now() + Duration::from_secs(15);
        while live.is_some() {
            assert!(Instant::now() < deadline, "fixture peer did not close its pipes");
            let mut progress = false;
            while let Ok(wire) = diag_rx.try_recv() {
                progress = true;
                handle_wire(&mut live, wire, &mut diag, &event_tx);
            }
            while let Ok(wire) = proto_rx.try_recv() {
                progress = true;
                handle_wire(&mut live, wire, &mut diag, &event_tx);
            }
            if live.is_none() {
                break;
            }
            if !progress {
                match proto_rx.recv_timeout(Duration::from_millis(50)) {
                    Ok(wire) => {
                        while let Ok(diag_wire) = diag_rx.try_recv() {
                            handle_wire(&mut live, diag_wire, &mut diag, &event_tx);
                        }
                        handle_wire(&mut live, wire, &mut diag, &event_tx);
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        panic!("protocol channel closed without Closed");
                    }
                }
            }
        }
        drop(event_tx);
        let _ = std::fs::remove_file(&script);
        let mut events: Vec<_> = event_rx.try_iter().collect();
        events.extend(diag.drain().into_iter().map(Event::Diagnostic));
        events
    }

    /// Sibling-test wrapper that does not require access to private Codex
    /// fields.
    pub(crate) fn run_codex_active_turn_fixture_events(
        home: &Path,
        stdout_lines: &[&str],
        stderr_lines: &[&str],
        epoch: u64,
        turn_id: &str,
        attempt: &str,
    ) -> Vec<Event> {
        let turn_id = turn_id.to_string();
        let attempt = attempt.to_string();
        run_codex_fixture_events(home, stdout_lines, stderr_lines, epoch, move |c| {
            c.thread_id = Some("thread-1".into());
            c.turn_id = Some(turn_id);
            c.current_attempt = Some(attempt);
            c.busy = true;
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_serialized_turn_is_unwritten_and_keeps_its_request_id() {
        let mut actor = test_support::test_codex(unreachable_proc());
        actor.thread_id = Some("actual-thread".into());
        let original_id = actor.next_id;
        let mut live = Live::Codex(actor);
        let (tx, rx) = event_channel();
        let mut diag = DiagEmitter::new();
        // Newlines double in the JSON string; testing the raw prompt length misses this boundary.
        handle_command(&mut live, Command::Prompt {
            attempt_id: "large-attempt".into(),
            text: "\n".repeat(crate::attachments::NATIVE_STDIN_FRAME_BYTES / 2),
            model: "m".into(),
            effort: "low".into(),
            expected_mode: String::new(),
        }, &tx, &mut diag);
        let events: Vec<_> = rx.try_iter().collect();
        assert!(events.iter().any(|event| matches!(event, Event::TurnUnwritten {attempt_id, ..} if attempt_id == "large-attempt")));
        assert!(!events.iter().any(|event| matches!(event, Event::WriterObserved { .. })));
        let Live::Codex(actor) = live else { unreachable!() };
        assert_eq!(actor.next_id, original_id);
        assert!(!actor.pending.contains_key(&original_id));
        assert!(actor.current_attempt.is_none());
    }

    #[cfg(windows)]
    #[test]
    fn socket_turn_above_stdio_limit_uses_websocket_payload_length() {
        let text = "x".repeat(crate::attachments::NATIVE_STDIN_FRAME_BYTES);
        let frame = crate::attachments::CodexStdioFrame {
            id: 17, thread_id: "t", model: "m", effort: "low", input_text: &text,
        };
        assert!(admit_codex_input(&frame, false).is_err());
        let wire = codex_message(json!({"id": 17, "method":"turn/start", "params":{
            "threadId":"t", "model":"m", "effort":"low",
            "input":[{"type":"text","text":text,"text_elements":[]}]
        }}));
        assert_eq!(admit_codex_input(&frame, true).unwrap(), serde_json::to_vec(&wire).unwrap().len());
    }

    #[test]
    fn codex_uncertain_write_observes_actual_writer_address_not_old_context() {
        use fractal_control::transport::FaultKind;
        let mut c = test_support::test_codex(unreachable_proc());
        c.thread_id = Some("thread-actual".into());
        c.selected_model = "m".into();
        c.selected_effort = "low".into();
        c.actual_model = "m".into();
        c.actual_effort = "low".into();
        c.proc.stdin.fault.fail(FaultKind::WriteFailed, 0);
        let (tx, rx) = event_channel();
        let mut diag = DiagEmitter::new();
        handle_command(&mut Live::Codex(c), Command::Prompt {
            attempt_id: "attempt-writer".into(),
            text: "task".into(),
            model: "m".into(),
            effort: "low".into(),
            expected_mode: String::new(),
        }, &tx, &mut diag);
        let events: Vec<_> = rx.try_iter().collect();
        let observed = events.iter().find_map(|event| match event {
            Event::WriterObserved { stage, attempt_id, thread_id, components } => Some((stage, attempt_id, thread_id, components)),
            _ => None,
        }).expect("uncertain write did not emit writer observation");
        assert_eq!(observed.0, "possibly-submitted");
        assert_eq!(observed.1, "attempt-writer");
        assert_eq!(observed.2, "thread-actual");
        assert_eq!(observed.3.as_ref().map(|components| components.thread_id.as_str()), Some("thread-actual"));
        assert!(events.iter().any(|event| matches!(event, Event::TurnDone { status, .. } if status == "unknown")));
        assert!(!events.iter().any(|event| matches!(event, Event::TurnStarted { .. } | Event::TurnAccepted { .. })));
        assert!(!events.iter().any(|event| matches!(event, Event::Status(text) if text == "Ход отправлен")));
    }

    #[test]
    fn codex_approval_uses_only_reported_supported_decisions_and_rejects_unoffered_reply() {
        let params = json!({"availableDecisions":["accept", {"acceptWithExecpolicyAmendment":{"execpolicy_amendment":["owned-command"]}}, "cancel"]});
        let options = codex_approval_options("item/commandExecution/requestApproval", &params);
        assert_eq!(options.iter().map(|o| o.id.as_str()).collect::<Vec<_>>(), ["accept", "cancel"]);
        assert_eq!(options[0].kind, "allow_once");
        assert_eq!(options[1].label, "Отменить текущий ход");
        assert_eq!(options[1].kind, "cancel_turn");
        assert!(options.iter().all(|o| o.kind != "allow_always"));
        let (tx, rx) = event_channel();
        let mut live = Live::Codex(test_support::test_codex(unreachable_proc()));
        handle_server_request(&mut live, json!({"id":8,"method":"item/commandExecution/requestApproval","params":params}), &tx);
        let Event::Permission(permission) = rx.try_recv().unwrap() else { panic!("missing approval") };
        assert_eq!(serde_json::to_value(&permission.options).unwrap(), serde_json::to_value(&options).unwrap());
        let Live::Codex(c) = &mut live else { unreachable!() };
        for unoffered in ["acceptForSession", "decline", "acceptWithExecpolicyAmendment"] {
            respond_codex_permission(c, &permission.id, unoffered, &tx);
            assert!(c.proc.stdin.fault.get().is_none(), "an unoffered decision reached native stdin");
            assert!(c.permissions.contains_key(&permission.id));
            assert!(matches!(rx.try_recv().unwrap(), Event::Error(_)));
        }
    }

    #[test]
    fn codex_approval_optional_lists_use_method_defaults_but_explicit_lists_are_binding() {
        let command = "item/commandExecution/requestApproval";
        let file_change = "item/fileChange/requestApproval";
        for method in [command, file_change] {
            for params in [json!({}), json!({"availableDecisions":null})] {
                let options = codex_approval_options(method, &params);
                assert_eq!(options.iter().map(|o| o.id.as_str()).collect::<Vec<_>>(),
                    ["accept", "acceptForSession", "decline", "cancel"]);
                assert_eq!(options[2].kind, "reject_once");
                assert_eq!(options[3].kind, "cancel_turn");
            }
            for params in [json!({"availableDecisions":[]}), json!({"availableDecisions":"accept"}),
                json!({"availableDecisions":["future", {"applyNetworkPolicyAmendment":{"network_policy_amendment":{"host":"example.invalid","action":"allow"}}}]})] {
                assert!(codex_approval_options(method, &params).is_empty());
            }
            let cancel = codex_approval_options(method, &json!({"availableDecisions":["cancel", "cancel"]}));
            assert_eq!(cancel.len(), 1);
            assert_eq!(cancel[0].kind, "cancel_turn");
        }
        let human = codex_approval_options(command, &json!({"kind":"humanCommand"}));
        assert_eq!(human.iter().map(|o| o.id.as_str()).collect::<Vec<_>>(), ["accept", "decline", "cancel"]);
        assert!(codex_approval_options(command, &Value::Null).is_empty());
        assert!(codex_approval_options(command, &json!({"kind":"future","availableDecisions":["accept"]})).is_empty());
        assert!(codex_approval_options("future/approval", &json!({"availableDecisions":["accept"]})).is_empty());
    }

    #[test]
    fn foreign_or_unattributable_native_updates_do_not_enter_current_turn() {
        let (tx, rx) = event_channel();
        let mut acp = test_acp();
        let update = json!({"sessionUpdate":"agent_message_chunk", "content":{"type":"text","text":"current reply"}});
        handle_acp_notification(&mut acp, "session/update", &json!({"sessionId":"foreign","update":update}), &tx);
        handle_acp_notification(&mut acp, "session/update", &json!({"update":update}), &tx);
        assert!(rx.try_recv().is_err());
        handle_acp_notification(&mut acp, "session/update", &json!({"sessionId":"s","update":update}), &tx);
        assert!(rx.try_iter().any(|event| matches!(event, Event::AssistantDelta { delta, .. } if delta == "current reply")));
        let mut codex = test_support::test_codex(unreachable_proc());
        codex.thread_id = Some("thread".into());
        codex.turn_id = Some("turn".into());
        let mut diag = DiagEmitter::new();
        handle_codex_notification(&mut codex, "item/agentMessage/delta", &json!({"threadId":"foreign","turnId":"turn","itemId":"m","delta":"wrong"}), &tx, &mut diag);
        handle_codex_notification(&mut codex, "item/agentMessage/delta", &json!({"threadId":"thread","itemId":"m","delta":"unattributed"}), &tx, &mut diag);
        assert!(rx.try_recv().is_err());
        handle_codex_notification(&mut codex, "item/agentMessage/delta", &json!({"threadId":"thread","turnId":"turn","itemId":"m","delta":"current"}), &tx, &mut diag);
        assert!(rx.try_iter().any(|event| matches!(event, Event::AssistantDelta { delta, .. } if delta == "current")));
    }

    #[test]
    fn account_read_classification_stays_bounded_and_secret_free() {
        assert_eq!(classify_account_read(&json!({"account":{"type":"chatgpt"},"requiresOpenaiAuth":true})).0, "ok");
        assert_eq!(classify_account_read(&json!({"account":null,"requiresOpenaiAuth":true})).0, "login_required");
        assert_eq!(classify_account_read(&json!({"account":null,"requiresOpenaiAuth":false})).0, "ok");
        assert_eq!(classify_account_read(&json!({})).0, "unknown");
        assert!(is_auth_error(&json!({"code":401}), Some(401)));
        assert!(is_auth_error(&json!({"data":{"codexErrorInfo":"unauthorized"}}), None));
        assert!(is_auth_error(&json!({"data":"unauthorized"}), None));
        assert!(!is_auth_error(&json!({"data":{"message":"unauthorized"}}), Some(-32603)));
    }

    #[test]
    fn stale_bare_input_fence_is_unwritten_before_any_write() {
        let (tx, rx) = event_channel();
        let mut c = test_support::test_codex(unreachable_proc());
        c.thread_id = Some("thread-1".into());
        c.current_attempt = Some("attempt-1".into());
        let fence = E1Fence::with_epoch(None, Arc::new(AtomicU64::new(0)));
        fence.set_identity(1, 2, 1);
        let mut live = Live::Codex(c);
        let mut diag = DiagEmitter::new();
        handle_command(&mut live, Command::PromptInput {
            attempt_id: "attempt-1".into(),
            text: "stale bare input".into(),
            memo: None,
            mark: None,
            fence,
            input: InputIdentity {
                attempt_id: "attempt-1".into(),
                owner_epoch: 1,
                client_generation: 1,
                context_generation: 1,
                connection_id: "session/1".into(),
                thread_id: "thread-1".into(),
            },
            model: String::new(),
            effort: String::new(),
            expected_mode: String::new(),
        }, &tx, &mut diag);
        let events: Vec<_> = rx.try_iter().collect();
        assert!(events.iter().any(|event| matches!(event, Event::TurnUnwritten { attempt_id, .. } if attempt_id == "attempt-1")));
        let Live::Codex(c) = &live else { unreachable!() };
        assert!(c.pending.is_empty(), "stale input reached the pending/write RPC");
    }

    #[cfg(windows)]
    #[test]
    fn stale_prompt_input_does_not_reach_mock_wire_and_control_does() {
        let home = test_home("fractal-input-barrier");
        let marker = home.join("wire.txt");
        let marker_py = marker.to_string_lossy().replace('\\', "/");
        let body = format!(
            "import sys\nf=open(r'{marker_py}','a')\nfor line in sys.stdin:\n f.write(line); f.flush()\n"
        );
        let mut peer = python_peer(&home, &body);
        peer.creation_flags(CREATE_NO_WINDOW);
        let (proto_tx, _proto_rx) = wire_channel();
        let (diag_tx, _diag_rx) = mpsc::sync_channel(DIAG_WIRE_CAPACITY);
        let mut codex = test_support::test_codex(spawn_command(
            peer, "codex", &home.to_string_lossy(), 1, &home,
            &proto_tx, &diag_tx, &Arc::new(AtomicU64::new(0)),
        ).unwrap());
        codex.thread_id = Some("thread-1".into());
        codex.current_attempt = Some("attempt-1".into());
        let fence = E1Fence::with_epoch(None, Arc::new(AtomicU64::new(0)));
        fence.set_identity(1, 9, 1);
        let mut live = Live::Codex(codex);
        let (tx, _rx) = event_channel();
        let mut diag = DiagEmitter::new();
        let identity = |generation: u64| InputIdentity {
            attempt_id: "attempt-1".into(),
            owner_epoch: 1,
            client_generation: generation,
            context_generation: 1,
            connection_id: "session/1".into(),
            thread_id: "thread-1".into(),
        };
        handle_command(&mut live, Command::PromptInput {
            attempt_id: "attempt-1".into(),
            text: "STALE-MUST-NOT-WRITE".into(),
            memo: None,
            mark: None,
            fence: fence.clone(),
            input: identity(8),
            model: String::new(),
            effort: String::new(),
            expected_mode: String::new(),
        }, &tx, &mut diag);
        std::thread::sleep(Duration::from_millis(150));
        assert!(!marker.exists() || std::fs::read_to_string(&marker).unwrap().is_empty());
        handle_command(&mut live, Command::PromptInput {
            attempt_id: "attempt-1".into(),
            text: "VALID-CONTROL".into(),
            memo: None,
            mark: None,
            fence,
            input: identity(9),
            model: String::new(),
            effort: String::new(),
            expected_mode: String::new(),
        }, &tx, &mut diag);
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut seen = String::new();
        while Instant::now() < deadline {
            seen = std::fs::read_to_string(&marker).unwrap_or_default();
            if seen.contains("VALID-CONTROL") { break; }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(seen.contains("VALID-CONTROL"), "control never reached mock wire: {seen:?}");
        assert!(!seen.contains("STALE-MUST-NOT-WRITE"), "stale input reached mock wire: {seen:?}");
        if let Live::Codex(c) = &mut live { c.proc.kill(); }
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn plain_prompt_without_e1_blocks_does_not_emit_thread_omission() {
        let (tx, rx) = event_channel();
        let mut c = test_support::test_codex(unreachable_proc());
        c.thread_id = Some("thread-1".into());
        let mut live = Live::Codex(c);
        let mut diag = DiagEmitter::new();
        handle_command(&mut live, Command::Prompt {
            attempt_id: "attempt-1".into(),
            text: "ordinary".into(),
            model: String::new(),
            effort: String::new(),
            expected_mode: String::new(),
        }, &tx, &mut diag);
        assert!(!rx.try_iter().any(|event| matches!(event, Event::E1Omission { .. })));
    }

    #[test]
    fn turn_input_composes_memo_and_mark_independently() {
        assert_eq!(
            compose_turn_input(Some("memo"), Some("mark"), "user"),
            "memo\n\nmark\n\nuser"
        );
        assert_eq!(
            compose_turn_input(None, Some("mark"), "user"),
            "mark\n\nuser"
        );
        assert_eq!(
            compose_turn_input(Some("memo"), None, "user"),
            "memo\n\nuser"
        );
    }

    #[test]
    fn matched_account_read_emits_bounded_provider_observation() {
        let (tx, rx) = event_channel();
        let mut c = test_support::test_codex(unreachable_proc());
        c.pending.insert(1, PendingRequest::capture(Pending::CodexAccount, c.proc.epoch, None));
        let mut live = Live::Codex(c);
        let mut diag = DiagEmitter::new();
        handle_response(
            &mut live,
            1,
            json!({"id":1,"result":{"account":{"type":"chatgpt"},"requiresOpenaiAuth":true}}),
            &tx,
            &mut diag,
        );
        let events: Vec<_> = rx.try_iter().collect();
        let account = events.iter().find_map(|event| match event {
            Event::ProviderAccount { auth, source, .. } => Some((auth.clone(), source.clone())),
            _ => None,
        }).expect("account observation");
        assert_eq!(account, ("ok".into(), "native-account-read".into()));
    }

    #[test]
    fn account_read_auth_error_is_login_required_not_unknown() {
        for (error, expected) in [
            (json!({"id":1,"error":{"code":401}}), "login_required"),
            (json!({"id":1,"error":{"code":-32603}}), "unknown"),
        ] {
            let (tx, rx) = event_channel();
            let mut c = test_support::test_codex(unreachable_proc());
            c.pending.insert(1, PendingRequest::capture(Pending::CodexAccount, c.proc.epoch, None));
            let mut live = Live::Codex(c);
            let mut diag = DiagEmitter::new();
            handle_response(&mut live, 1, error, &tx, &mut diag);
            let auth = rx.try_iter().find_map(|event| match event {
                Event::ProviderAccount { auth, .. } => Some(auth),
                _ => None,
            }).expect("account observation");
            assert_eq!(auth, expected);
        }
    }

    #[test]
    fn matched_turn_response_exposes_actual_pending_components() {
        let (tx, rx) = event_channel();
        let mut c = test_support::test_codex(unreachable_proc());
        c.current_attempt = Some("attempt-1".into());
        let components = TurnComponents {
            memo: None,
            mark: None,
            thread_id: "thread-1".into(),
            input_sha256: "actual-input-sha".into(),
            input_bytes: 17,
        };
        c.pending.insert(1, PendingRequest::capture_with_components(
            Pending::CodexTurn,
            c.proc.epoch,
            Some("attempt-1".into()),
            Some(components),
        ));
        let mut live = Live::Codex(c);
        let mut diag = DiagEmitter::new();
        handle_response(
            &mut live,
            1,
            json!({"id":1,"result":{"turn":{"id":"turn-1"}}}),
            &tx,
            &mut diag,
        );
        let events: Vec<_> = rx.try_iter().collect();
        assert!(events.iter().any(|event| matches!(event, Event::TurnStarted { turn_id, .. } if turn_id == "turn-1")));
        let accepted = events.iter().find_map(|event| match event {
            Event::TurnAccepted { components: Some(components), .. } => Some(components),
            _ => None,
        }).expect("exact ACK with pending components");
        assert_eq!(accepted.input_sha256, "actual-input-sha");
        assert_eq!(accepted.input_bytes, 17);
        assert_eq!(accepted.thread_id, "thread-1");
        assert!(accepted.memo.is_none() && accepted.mark.is_none());
    }

    #[test]
    fn missing_or_unknown_native_terminal_is_unknown_and_permission_failure_stays_pending() {
        let (tx, rx) = event_channel();
        let mut c = test_support::test_codex(unreachable_proc());
        c.current_attempt = Some("a".into());
        c.turn_id = Some("t".into());
        let mut diag = DiagEmitter::new();
        handle_codex_notification(&mut c, "turn/completed", &json!({"turn":{"id":"t"}}), &tx, &mut diag);
        assert!(rx.try_iter().any(|e| matches!(e, Event::TurnDone { status, .. } if status == "unknown")));
        for result in [json!({}), json!({"stopReason":"future-stop-reason"})] {
            let mut a = test_acp();
            a.current_attempt = Some("a".into());
            a.pending.insert(1, PendingRequest::capture(Pending::AcpPrompt, a.proc.epoch, Some("a".into())));
            let mut live = Live::Acp(a);
            handle_response(&mut live, 1, json!({"id":1,"result":result}), &tx, &mut diag);
            assert!(rx.try_iter().any(|e| matches!(e, Event::TurnDone { status, .. } if status == "unknown")));
        }
        c.permissions.insert("p".into(), PermissionEntry { id:json!(9), kind:PermissionKind::CodexCommand { allowed:vec!["accept".into()] }, method:"approval".into() });
        respond_codex_permission(&mut c, "p", "accept", &tx);
        assert!(c.permissions.contains_key("p"));
        assert!(!rx.try_iter().any(|e| matches!(e, Event::PermissionResolved { .. })));
    }

    #[test]
    fn codex_launch_profile_order_is_argv_then_fractal_then_inherited() {
        let argv = vec!["fractal".into(), "--codex-home".into(), "argv-profile".into()];
        assert_eq!(codex_profile_from(&argv, Some("fractal-profile"), Some("inherited-profile")), "argv-profile");
        assert_eq!(codex_profile_from(&[], Some("fractal-profile"), Some("inherited-profile")), "fractal-profile");
        assert_eq!(codex_profile_from(&[], None, Some("inherited-profile")), "inherited-profile");
        assert_eq!(codex_profile_from(&[], None, None), "default");
    }

    #[test]
    fn codex_explicit_native_home_wins_without_changing_other_providers() {
        let args = vec!["fractal".into(), "--codex-home".into(), "Q:/native-profile".into()];
        for provider in ["codex", "grok", "dsh"] {
            let mut command = ProcessCommand::new("not-started");
            command.env("CODEX_HOME", "parent-profile");
            configure_codex_home(&mut command, provider, &args, Some("configured-profile".into()));
            let home = command.get_envs().find(|(key, _)| *key == "CODEX_HOME")
                .and_then(|(_, value)| value).unwrap();
            assert_eq!(home, if provider == "codex" { "Q:/native-profile" } else { "parent-profile" });
        }
    }

    #[test]
    fn codex_native_home_env_is_optional_and_does_not_erase_inheritance() {
        let mut command = ProcessCommand::new("not-started");
        configure_codex_home(&mut command, "codex", &[], Some("configured-profile".into()));
        assert_eq!(command.get_envs().find(|(key, _)| *key == "CODEX_HOME")
            .and_then(|(_, value)| value).unwrap(), "configured-profile");
        let mut command = ProcessCommand::new("not-started");
        configure_codex_home(&mut command, "codex", &[], None);
        assert!(command.get_envs().next().is_none());
    }

    #[test]
    fn codex_auth_error_explains_status_without_exposing_additional_details() {
        let params = json!({"error": {"message": "Reconnecting... 2/5",
            "codexErrorInfo": {"responseStreamDisconnected": {"httpStatusCode": 401}},
            "additionalDetails": "private diagnostic must not enter UI"}, "willRetry": true});
        let text = codex_error_text(&params);
        assert!(text.contains("HTTP 401"));
        assert!(!text.contains("private diagnostic"));
        assert!(!text.contains("Reconnecting"));
        let unknown = codex_error_text(&json!({"error":{"message":"network is unavailable"}}));
        assert!(unknown.contains("детали исключены"));
        assert!(!unknown.contains("network is unavailable"));
    }

    #[test]
    fn closed_backend_does_not_claim_to_have_accepted_a_prompt() {
        let (tx, _rx) = event_channel();
        let backend = Backend::spawn(std::env::temp_dir(), tx);
        backend.shutdown();
        assert!(!backend.send(Command::Prompt {
            attempt_id: "closed-probe".into(), text: "not sent".into(),
            model: String::new(), effort: String::new(),expected_mode:String::new(),
        }));
    }

    #[test]
    fn completed_command_with_nonzero_exit_is_failed_evidence() {
        let item = serde_json::json!({"type":"commandExecution","status":"completed",
            "command":"check fixture","exitCode":7,"aggregatedOutput":"fixture failed"});
        let evidence = codex_command_evidence(&item).unwrap();
        assert!(!evidence.success);
        assert_eq!(evidence.exit_code, Some(7));
        assert_eq!(evidence.command, "check fixture");
        assert_eq!(evidence.output, "fixture failed");
        let nested = serde_json::json!({"type":"commandExecution","status":"completed","command":"nested",
            "exitCode":0,"aggregatedOutput":"outer ok","content":[{"isError":true,"rc":2}]});
        assert!(!codex_command_evidence(&nested).unwrap().success);
        let partial = serde_json::json!({"type":"commandExecution","status":"partial","command":"partial","exitCode":0});
        assert!(!codex_command_evidence(&partial).unwrap().success);
        let unknown = serde_json::json!({"type":"commandExecution","status":"unknown","command":"unknown","exitCode":0});
        assert!(!codex_command_evidence(&unknown).unwrap().success);
    }

    #[test]
    fn lifecycle_or_reasoning_does_not_manufacture_a_tool_outcome() {
        assert!(codex_command_evidence(&serde_json::json!({"type":"commandExecution",
            "status":"completed","command":"check fixture"})).is_none());
        assert!(codex_command_evidence(&serde_json::json!({"type":"reasoning",
            "status":"completed","exitCode":0,"command":"a claim"})).is_none());
    }

    #[test]
    fn codex_model_page_preserves_all_supported_efforts() {
        let mut c = Codex {
            proc: unreachable_proc(),
            cwd: ".".into(),
            next_id: 1,
            pending: HashMap::new(),
            thread_id: None,
            turn_id: None,
            current_attempt: None,
            busy: false,
            cancel_pending: false,
            cancel_deadline: None,
            selected_model: "m1".into(),
            selected_effort: "high".into(),
            actual_model: String::new(),
            actual_effort: String::new(),
            resume: None,
            resume_attempted: false,
            resume_fallback_done: false,
            models: Vec::new(),
            model_efforts: HashMap::new(),
            permissions: HashMap::new(),
            timing: Timing::default(),
            turn_components: None,
        };
        parse_codex_models_page(
            &mut c,
            &json!({"data":[
                {"id":"m1","displayName":"Model 1","defaultReasoningEffort":"low","supportedReasoningEfforts":[{"reasoningEffort":"low"},{"reasoningEffort":"high"}]},
                {"id":"auto-review","displayName":"Auto Review","hidden":true,"defaultReasoningEffort":"medium","supportedReasoningEfforts":[{"reasoningEffort":"medium"}]}
            ]}),
        );
        assert_eq!(c.models.len(), 1, "hidden native rows never enter the ordinary picker");
        let m = &c.models[0];
        assert_eq!(m.id, "m1");
        assert_eq!(m.label, "Model 1", "hidden marker is not part of a public label");
        assert_eq!(m.efforts.len(), 2);
        assert_eq!(m.default_effort, "low");
        parse_codex_models_page(
            &mut c,
            &json!({"data":[{"id":"m1","displayName":"Model 1","hidden":true,"defaultReasoningEffort":"low","supportedReasoningEfforts":[]}]}),
        );
        assert!(c.models.is_empty(), "a row that becomes hidden is removed from the public catalog");
    }

    #[test]
    fn codex_scope_explanation_distinguishes_native_policy_from_write_roots() {
        let policy=json!({"type":"workspaceWrite","writableRoots":[],"excludeTmpdirEnvVar":true,"excludeSlashTmp":true});
        let Event::Scope{policy,confirmed_limited,reason,..}=codex_scope_event(Some(&policy),r"C:\owned") else {panic!("scope missing")};
        assert_eq!(policy,"workspace-write");assert!(confirmed_limited);assert!(reason.contains("scope limited"));
        let policy=json!({"type":"workspaceWrite","writableRoots":[],"excludeTmpdirEnvVar":false});
        let Event::Scope{policy,confirmed_limited,roots,reason,..}=codex_scope_event(Some(&policy),r"C:\owned") else {panic!("scope missing")};
        assert_eq!(policy,"workspace-write");assert!(!confirmed_limited);assert!(roots.is_empty());
        assert!(reason.contains("excludeTmpdirEnvVar=false"));assert!(reason.contains("excludeSlashTmp=missing"));
        let Event::Scope{policy,confirmed_limited,reason,..}=codex_scope_event(Some(&json!({"type":"arbitrary-private-native-text"})),r"C:\owned") else {panic!("scope missing")};
        assert_eq!(policy,"unknown");assert!(!confirmed_limited);assert!(!reason.contains("arbitrary-private"));
    }

    fn test_acp() -> Acp {
        Acp {
            proc: unreachable_proc(),
            provider: "dsh".into(),
            cwd: ".".into(),
            next_id: 1,
            pending: HashMap::new(),
            session_id: Some("s".into()),
            current_attempt: None,
            busy: false,
            cancel_pending: false,
            cancel_deadline: None,
            selected_model: String::new(),
            selected_effort: String::new(),
            actual_model: String::new(),
            actual_effort: String::new(),
            resume: None,
            resume_id: None,
            models: Vec::new(),
            efforts: Vec::new(),
            model_config_id: "model".into(),
            effort_config_id: "reasoning_effort".into(),
            config_options_present:false,mode_config_id:String::new(),actual_mode:String::new(),mode_choices:Vec::new(),mode_route:String::new(),inflight_mode:None,expected_mode:String::new(),
            pending_prompt: None,
                pending_reference: None,
            pending_configs: VecDeque::new(),
            inflight_config: None,
            permissions: HashMap::new(),
            assistant_counter: 0,
            current_assistant: None,
            thought_counter: 0,
            current_thought: None,
            current_thought_text: String::new(),
            tool_titles: HashMap::new(),
            timing: Timing::default(),
        }
    }

    #[test]
    fn acp_config_flattens_groups_and_keeps_opaque_values() {
        let mut a = test_acp();
        apply_acp_config(
            &mut a,
            &json!({"configOptions":[
                {"id":"model","category":"model","currentValue":"g1","options":[
                    {"group":"G","name":"G","options":[{"value":"g1","name":"one"},{"value":"g2","name":"two"}]}
                ]},
                {"id":"reasoning_effort","category":"thought_level","currentValue":"high","options":[
                    {"value":"low","name":"Low"},{"value":"high","name":"High"}
                ]}
            ]}),
        );
        assert_eq!(a.models.len(), 2);
        assert_eq!(a.models[0].id, "g1");
        assert_eq!(a.models[0].label, "G / one");
        assert_eq!(a.models[0].efforts.len(), 2);
        assert_eq!(a.selected_effort, "high");
    }

    #[test]
    fn acp_modes_prefer_actual_config_options_and_do_not_infer_permission_scope() {
        let mut a=test_acp();a.models.push(ModelChoice{id:"from-init".into(),label:String::new(),detail:String::new(),efforts:vec![],default_effort:String::new()});
        let (tx,rx)=event_channel();
        emit_acp_modes(&mut a,&json!({"modes":{"currentModeId":"ask","availableModes":[{"id":"ask"},{"id":"code"}]}}),&tx);
        assert!(matches!(rx.try_recv().unwrap(),Event::Modes{route,..} if route=="session/set_mode"),"initialize models do not mean configOptions were offered");
        let full=json!({"configOptions":[{"id":"opaque.mode","category":"mode","type":"select","currentValue":"ask","options":[{"value":"ask"},{"value":"code"},{"value":7}]}],"modes":{"currentModeId":"legacy-stale","availableModes":[{"id":"legacy-stale"}]}});
        apply_acp_config(&mut a,&full);emit_acp_modes(&mut a,&full,&tx);
        let Event::Modes{current_id,available,route}=rx.try_recv().unwrap() else {panic!("mode menu missing")};
        assert_eq!(current_id,"ask");assert_eq!(route,"session/set_config_option");assert_eq!(available.len(),2);assert_eq!(a.mode_config_id,"opaque.mode");
        handle_acp_update(&mut a,&json!({"sessionUpdate":"current_mode_update","currentModeId":"legacy-stale"}),&tx);assert!(rx.try_recv().is_err());
        apply_acp_config(&mut a,&json!({"configOptions":[]}));emit_acp_modes(&mut a,&full,&tx);
        assert!(matches!(rx.try_recv().unwrap(),Event::Modes{current_id,available,route} if current_id.is_empty()&&available.is_empty()&&route.is_empty()));
    }

    #[test]
    fn acp_config_mode_uses_exact_wire_id_and_requires_native_current_value() {
        let home=test_home("fractal-acp-native-mode");
        let body=r#"import json,sys
r=json.loads(sys.stdin.readline())
assert r['method']=='session/set_config_option'
assert r['params']=={'sessionId':'s','configId':'opaque.mode','value':'code'}
print(json.dumps({'id':r['id'],'result':{'configOptions':[{'id':'opaque.mode','category':'mode','type':'select','currentValue':'code','options':[{'value':'ask'},{'value':'code'}]}]}}),flush=True)
"#;
        let mut peer=python_peer(&home,body);#[cfg(windows)] peer.creation_flags(CREATE_NO_WINDOW);
        let (proto_tx,proto_rx)=wire_channel();let (diag_tx,diag_rx)=mpsc::sync_channel(DIAG_WIRE_CAPACITY);
        let proc=spawn_command(peer,"grok",&home.to_string_lossy(),8,&home,&proto_tx,&diag_tx,&Arc::new(AtomicU64::new(0))).unwrap();
        let mut a=test_acp();a.proc=proc;
        apply_acp_config(&mut a,&json!({"configOptions":[{"id":"opaque.mode","category":"mode","type":"select","currentValue":"ask","options":[{"value":"ask"},{"value":"code"}]}]}));
        let (tx,rx)=event_channel();let mut diag=DiagEmitter::new();let mut actor=Live::Acp(a);
        handle_command(&mut actor,Command::SetMode{mode_id:"code".into()},&tx,&mut diag);
        let Live::Acp(a)=&actor else {unreachable!()};assert_eq!(a.actual_mode,"ask","request labels cannot change observed mode");
        let mut live=Some(actor);let deadline=Instant::now()+Duration::from_secs(4);
        let mut observed=false;
        while Instant::now()<deadline&&!observed {
            if let Ok(wire)=proto_rx.recv_timeout(Duration::from_millis(50)){handle_wire(&mut live,wire,&mut diag,&tx);}
            while let Ok(wire)=diag_rx.try_recv(){handle_wire(&mut live,wire,&mut diag,&tx);}
            for event in rx.try_iter() {
                if matches!(event,Event::Modes{ref current_id,ref route,..} if current_id=="code"&&route=="session/set_config_option"){observed=true;}
                assert!(!matches!(event,Event::TurnStarted{..}|Event::NativeTerminal{..}),"mode selection started a model");
            }
        }
        assert!(observed,"native currentValue did not reach the mode consumer");drop(live);
        assert_eq!(home.parent(),Some(std::env::temp_dir().as_path()));std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn stale_native_mode_response_cannot_overwrite_the_current_request() {
        let mut a=test_acp();a.inflight_mode=Some((8,"opaque.mode".into(),"code".into()));a.actual_mode="ask".into();
        a.pending.insert(7,PendingRequest::capture(Pending::AcpSetMode,a.proc.epoch,None));
        let mut live=Live::Acp(a);let (tx,rx)=event_channel();let mut diag=DiagEmitter::new();
        handle_response(&mut live,7,json!({"error":{"code":-1}}),&tx,&mut diag);
        let Live::Acp(a)=live else {unreachable!()};assert_eq!(a.actual_mode,"ask");assert_eq!(a.inflight_mode.unwrap().0,8);assert!(rx.try_recv().is_err());
    }

    #[test]
    fn acp_prompt_waits_for_mode_rpc_even_if_the_old_effective_choice_matches() {
        let home=test_home("fractal-mode-settlement");let mut a=test_acp();a.proc=readable_stdin_peer(&home,9);
        a.actual_mode="code".into();a.actual_model="m".into();a.next_id=2;
        a.inflight_mode=Some((1,"opaque.mode".into(),"code".into()));
        a.pending.insert(1,PendingRequest::capture(Pending::AcpSetMode,9,None));
        let mut live=Live::Acp(a);let (tx,rx)=event_channel();let mut diag=DiagEmitter::new();
        handle_command(&mut live,Command::Prompt{attempt_id:"guarded".into(),text:"user text".into(),model:"m".into(),effort:String::new(),expected_mode:"code".into()},&tx,&mut diag);
        let Live::Acp(a)=&live else {unreachable!()};assert_eq!(a.next_id,2);assert!(!a.busy);assert!(a.pending_prompt.is_some());
        handle_response(&mut live,1,json!({"result":{"configOptions":[{"id":"opaque.mode","category":"mode","type":"select","currentValue":"code","options":[{"value":"code"}]}]}}),&tx,&mut diag);
        let Live::Acp(a)=&live else {unreachable!()};assert!(a.busy);assert_eq!(a.next_id,3);assert!(a.pending.get(&2).is_some_and(|p|matches!(p.kind,Pending::AcpPrompt)));
        assert!(!rx.try_iter().any(|e|matches!(e,Event::TurnDone{..})));drop(live);
        assert_eq!(home.parent(),Some(std::env::temp_dir().as_path()));std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn dependent_model_config_mode_change_rejects_before_the_native_prompt() {
        let home=test_home("fractal-dependent-mode-guard");let mut a=test_acp();a.proc=readable_stdin_peer(&home,9);
        a.actual_mode="code".into();a.actual_model="old-model".into();
        let mut live=Live::Acp(a);let (tx,rx)=event_channel();let mut diag=DiagEmitter::new();
        handle_command(&mut live,Command::Prompt{attempt_id:"guarded".into(),text:"user text".into(),model:"new-model".into(),effort:String::new(),expected_mode:"code".into()},&tx,&mut diag);
        handle_response(&mut live,1,json!({"result":{"configOptions":[
            {"id":"model","currentValue":"new-model","options":[{"value":"new-model"}]},
            {"id":"opaque.mode","category":"mode","type":"select","currentValue":"ask","options":[{"value":"ask"},{"value":"code"}]}]}}),&tx,&mut diag);
        let Live::Acp(a)=&live else {unreachable!()};assert_eq!(a.next_id,2,"dependent ACK sent an unintended prompt");assert!(!a.busy);assert!(a.pending_prompt.is_none());
        assert!(rx.try_iter().any(|e|matches!(e,Event::TurnDone{attempt_id,status,..} if attempt_id=="guarded"&&status=="failed")));drop(live);
        assert_eq!(home.parent(),Some(std::env::temp_dir().as_path()));std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn codex_turn_override_invalidates_the_previous_effort_echo_without_claiming_the_request() {
        let home=test_home("fractal-codex-effort-observation");
        let mut c=test_support::test_codex(readable_stdin_peer(&home,7));c.thread_id=Some("t".into());c.actual_model="m".into();c.actual_effort="max".into();
        let mut live=Live::Codex(c);let (tx,rx)=event_channel();let mut diag=DiagEmitter::new();
        handle_command(&mut live,Command::Prompt{attempt_id:"a".into(),text:"user input".into(),model:"m".into(),effort:"low".into(),expected_mode:String::new()},&tx,&mut diag);
        let Live::Codex(c)=&live else {unreachable!()};assert!(c.actual_effort.is_empty());assert_eq!(c.selected_effort,"low");
        assert!(rx.try_iter().any(|e|matches!(e,Event::ConfigUnconfirmed{model:false,effort:true})));drop(live);
        assert_eq!(home.parent(),Some(std::env::temp_dir().as_path()));std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn codex_catalog_keeps_requested_model_out_of_effective_until_observed() {
        let c = super::test_support::test_codex(unreachable_proc());
        let (tx, rx) = event_channel();
        emit_codex_catalog(&c, &tx);
        match rx.try_recv().unwrap() {
            Event::Catalog { current_model, current_effort, observed, .. } => {
                assert!(current_model.is_empty());
                assert!(current_effort.is_empty());
                assert!(!observed);
            }
            other => panic!("catalog event missing: {other:?}"),
        }
    }

    #[test]
    fn acp_config_mismatch_does_not_send_the_queued_prompt() {
        let mut actor = test_acp();
        actor.pending_prompt = Some("please".into());
        actor.current_attempt = Some("attempt-1".into());
        actor.inflight_config = Some(("model".into(), "g2".into()));
        actor.pending.insert(4, PendingRequest::capture(Pending::AcpSetConfig, actor.proc.epoch, Some("attempt-1".into())));
        let mut live = Live::Acp(actor);
        let (tx, rx) = event_channel();
        let (diag_tx, _diag_rx) = crate::diagnostics::diag_bus(4);
        let mut diag = DiagEmitter::from_bus(diag_tx);
        handle_response(&mut live, 4, json!({"id":4,"result":{"configOptions":[
            {"id":"model","currentValue":"g1","options":[{"value":"g1","name":"one"},{"value":"g2","name":"two"}]}
        ]}}), &tx, &mut diag);
        let events: Vec<_> = rx.try_iter().collect();
        assert!(events.iter().any(|event| matches!(event, Event::TurnDone { status, detail, .. } if status == "failed" && detail.contains("mismatched"))));
        let Live::Acp(actor) = live else { panic!("acp"); };
        assert!(actor.pending_prompt.is_none());
        assert_eq!(actor.actual_model, "g1");
    }

    #[test]
    fn advertised_commands_and_modes_reach_events() {
        let mut actor = test_acp();
        let (tx, rx) = event_channel();
        handle_acp_update(&mut actor, &json!({"sessionUpdate":"available_commands_update","availableCommands":[
            {"name":"review","description":"Review","input":{"hint":"path"}}
        ]}), &tx);
        handle_acp_update(&mut actor, &json!({"sessionUpdate":"current_mode_update","currentModeId":"ask"}), &tx);
        let events: Vec<_> = rx.try_iter().collect();
        assert!(events.iter().any(|event| matches!(event, Event::Commands { status, commands } if status == "advertised" && commands.iter().any(|c| c.name == "review"))));
        assert!(events.iter().any(|event| matches!(event, Event::ModeCurrent { id } if id == "ask")));
    }

    #[test]
    fn acp_permission_preserves_opaque_choice_kind_and_full_operation() {
        let mut live = Live::Acp(test_acp());
        let (tx, rx) = event_channel();
        handle_server_request(&mut live, json!({"id":71,"method":"session/request_permission","params":{
            "sessionId":"s","toolCall":{"toolCallId":"t","title":"Read","kind":"read",
                "rawInput":{"path":"C:/scoped/probe.txt"}},
            "options":[{"optionId":"opaque-yes","name":"This time","kind":"allow_once"},
                {"optionId":"opaque-no","name":"Skip","kind":"reject_once"}]
        }}), &tx);
        let Event::Permission(permission) = rx.try_recv().unwrap() else { panic!("missing permission") };
        assert_eq!(permission.options[0].id, "opaque-yes");
        assert_eq!(permission.options[0].kind, "allow_once");
        assert_eq!(permission.options[1].kind, "reject_once");
        assert!(permission.detail.contains("C:/scoped/probe.txt"));
    }

    #[test]
    fn acp_stop_during_configuration_never_dispatches_the_queued_prompt() {
        let mut a = test_acp();
        a.current_attempt = Some("attempt".into());
        a.pending_prompt = Some("must not run".into());
        a.pending_configs.push_back(("model".into(), "later".into()));
        let mut live = Live::Acp(a);
        let (tx, rx) = event_channel();
        let mut diag = DiagEmitter::new();
        handle_command(&mut live, Command::Cancel { attempt_id: "attempt".into() }, &tx, &mut diag);
        assert!(matches!(rx.try_recv().unwrap(), Event::TurnDone { status, .. } if status == "cancelled"));
        let Live::Acp(a) = &mut live else { unreachable!() };
        assert!(a.current_attempt.is_none() && a.pending_prompt.is_none() && a.pending_configs.is_empty());
        acp_send_next(a, &tx, &mut diag);
        assert!(rx.try_recv().is_err());
    }

    fn test_home(tag: &str) -> PathBuf {
        let home = std::env::temp_dir().join(crate::model::new_id(tag));
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    fn collect_diagnostics(events: &[Event]) -> Vec<Diagnostic> {
        events
            .iter()
            .filter_map(|event| match event {
                Event::Diagnostic(diagnostic) => Some(diagnostic.clone()),
                _ => None,
            })
            .collect()
    }

    fn assert_no_sentinel(events: &[Event], sentinel: &str) {
        for event in events {
            match event {
                Event::Diagnostic(diagnostic) => {
                    assert!(!diagnostic.summary().contains(sentinel), "{diagnostic:?}");
                }
                Event::Error(text) | Event::Notice(text) | Event::Status(text)
                | Event::Disconnected(text) => {
                    assert!(!text.contains(sentinel), "{text}");
                }
                _ => {}
            }
        }
    }

    #[test]
    fn real_stdio_fixture_maps_structured_auth_retry_and_benign_stderr() {
        let home = test_home("diag-auth");
        let error = r#"{"jsonrpc":"2.0","method":"error","params":{"turnId":"turn-1","willRetry":true,"error":{"message":"SECRET_RPC_SENTINEL","codexErrorInfo":{"responseStreamDisconnected":{"httpStatusCode":401}},"additionalDetails":"SECRET_ADDITIONAL_SENTINEL"}}}"#;
        let completed = r#"{"jsonrpc":"2.0","method":"turn/completed","params":{"turnId":"turn-1","turn":{"id":"turn-1","status":"completed"}}}"#;
        let events = test_support::run_codex_fixture_events(
            &home,
            &[error, completed],
            &[
                "benign service line",
                "HTTP 401 SECRET_STDERR_SENTINEL",
                "unknown SECRET_STDERR_SENTINEL_2",
            ],
            3,
            |c| {
                c.thread_id = Some("thread-1".into());
                c.turn_id = Some("turn-1".into());
                c.current_attempt = Some("attempt-1".into());
                c.busy = true;
                c.timing.turn_at = Some(Instant::now() - Duration::from_millis(20));
            },
        );
        let diagnostics = collect_diagnostics(&events);
        let auth = diagnostics
            .iter()
            .find(|diagnostic| diagnostic.kind == DiagKind::AuthError)
            .expect("structured auth diagnostic");
        assert_eq!(auth.code, Some(401));
        assert!(auth.retrying);
        assert_eq!(auth.attempt.as_deref(), Some("attempt-1"));
        assert_eq!(auth.source, DiagSource::NativeEvent);
        assert!(auth.summary().contains("auth error"));
        let service = diagnostics
            .iter()
            .find(|diagnostic| diagnostic.kind == DiagKind::ServiceOutput)
            .expect("benign stderr stays a service fact");
        assert_eq!(service.source, DiagSource::Stderr);
        assert_eq!(service.severity, diagnostics::Severity::Info);
        assert!(!service.kind.is_cause());
        assert!(diagnostics
            .iter()
            .all(|diagnostic| diagnostic.kind != DiagKind::AuthError
                || diagnostic.source != DiagSource::Stderr));
        assert!(diagnostics
            .iter()
            .any(|diagnostic| diagnostic.kind == DiagKind::Stage
                && diagnostic.stage == DiagStage::Turn
                && diagnostic.attempt.as_deref() == Some("attempt-1")));
        assert!(events.iter().any(|event| matches!(event,
            Event::TurnDone { status, .. } if status == "completed")));
        assert_no_sentinel(&events, "SECRET_RPC_SENTINEL");
        assert_no_sentinel(&events, "SECRET_ADDITIONAL_SENTINEL");
        assert_no_sentinel(&events, "SECRET_STDERR_SENTINEL");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn invalid_stdout_is_unknown_details_and_eof_never_completes_a_turn() {
        let home = test_home("diag-invalid");
        let events = test_support::run_codex_fixture_events(
            &home,
            &[r#"{"broken":SECRET_STDOUT_SENTINEL"#],
            &["unknown service SECRET_STDERR_SENTINEL"],
            4,
            |c| {
                c.thread_id = Some("thread-1".into());
                c.current_attempt = Some("attempt-1".into());
                c.busy = true;
            },
        );
        let diagnostics = collect_diagnostics(&events);
        let invalid = diagnostics
            .iter()
            .find(|diagnostic| diagnostic.kind == DiagKind::ProtocolInvalid)
            .expect("malformed stdout diagnostic");
        assert_eq!(invalid.source, DiagSource::Stdout);
        assert_eq!(invalid.severity, diagnostics::Severity::Error);
        assert!(invalid.bytes.unwrap_or(0) > 0);
        assert!(diagnostics
            .iter()
            .any(|diagnostic| diagnostic.kind == DiagKind::Eof));
        assert!(diagnostics.iter().any(|diagnostic| diagnostic.kind == DiagKind::Exit));
        assert!(events.iter().any(|event| matches!(event, Event::Disconnected(_))));
        assert!(!events.iter().any(|event| matches!(event, Event::TurnDone { .. })));
        assert_no_sentinel(&events, "SECRET_STDOUT_SENTINEL");
        assert_no_sentinel(&events, "SECRET_STDERR_SENTINEL");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn stdin_write_failure_is_typed_and_leaves_the_turn_unknown() {
        let home = test_home("diag-write");
        let mut cmd = ProcessCommand::new("cmd.exe");
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd.args(["/c", "exit", "0"])
            .current_dir(&home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let (proto_tx, _proto_rx) = wire_channel();
        let (diag_tx, _diag_rx) = mpsc::sync_channel::<Wire>(8);
        let dropped = Arc::new(AtomicU64::new(0));
        let proc = spawn_command(cmd, "codex", ".", 5, &home, &proto_tx, &diag_tx, &dropped).unwrap();
        let mut codex = test_support::test_codex(proc);
        codex.thread_id = Some("thread-1".into());
        codex.proc.kill();
        let mut live = Live::Codex(codex);
        let (tx, rx) = event_channel();
        let mut diag = DiagEmitter::new();
        handle_command(
            &mut live,
            Command::Prompt {
                attempt_id: "attempt-write".into(),
                text: "fixture prompt".into(),
                model: "test-model".into(),
                effort: "low".into(),
                expected_mode:String::new(),
            },
            &tx,
            &mut diag,
        );
        let mut events: Vec<_> = rx.try_iter().collect();
        events.extend(diag.drain().into_iter().map(Event::Diagnostic));
        let diagnostics = collect_diagnostics(&events);
        let write = diagnostics
            .iter()
            .find(|diagnostic| diagnostic.kind == DiagKind::WriteFailed)
            .expect("stdin write diagnostic");
        assert_eq!(write.source, DiagSource::Stdin);
        assert_eq!(write.stage, DiagStage::Turn);
        assert_eq!(write.attempt.as_deref(), Some("attempt-write"));
        assert!(events.iter().any(|event| matches!(event,
            Event::TurnDone { status, .. } if status == "unknown")));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn reader_bounds_oversized_without_newline_and_counts_invalid_bytes() {
        let (proto_tx, proto_rx) = wire_channel();
        let (diag_tx, diag_rx) = mpsc::sync_channel::<Wire>(8);
        let dropped = AtomicU64::new(0);
        let mut data = Vec::new();
        data.extend_from_slice(b"\xff\xfeSECRET_BYTES\n");
        data.extend_from_slice(b"not-json SECRET_LINE\n");
        data.extend_from_slice(b"{\"ok\":true}\n");
        data.extend(std::iter::repeat(b'x').take(STDOUT_RECORD_LIMIT + 4096));
        data.push(b'\n');
        pump_stdout(std::io::Cursor::new(data), 8, &proto_tx, &diag_tx, &dropped);
        let proto: Vec<_> = proto_rx.try_iter().collect();
        let faults: Vec<_> = diag_rx.try_iter().collect();
        let json = proto.iter().find(|wire| matches!(wire, Wire::Json(8, _))).expect("valid json");
        if let Wire::Json(_, value) = json {
            assert_eq!(value["ok"], true);
        }
        let rejected = proto.iter().find_map(|wire| match wire {
            Wire::Rejected { epoch: 8, bytes } => Some(*bytes),
            _ => None,
        }).expect("oversized record is an explicit rejection");
        assert!(rejected > STDOUT_RECORD_LIMIT as u64);
        let fault = faults.iter().find_map(|wire| match wire {
            Wire::ReaderFault {
                source: DiagSource::Stdout,
                invalid_json,
                invalid_utf8,
                oversized,
                ..
            } => Some((*invalid_json, *invalid_utf8, *oversized)),
            _ => None,
        }).expect("reader fault counters");
        assert_eq!(fault.0, 1);
        assert_eq!(fault.1, 1);
        assert_eq!(fault.2, 0);
        assert_eq!(dropped.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn protocol_burst_preserves_rpc_permission_and_completion() {
        let (proto_tx, proto_rx) = wire_channel();
        let (diag_tx, _diag_rx) = mpsc::sync_channel::<Wire>(4);
        let dropped = Arc::new(AtomicU64::new(0));
        let dropped_reader = dropped.clone();
        let total = 200u64;
        let producer = thread::spawn(move || {
            let mut data = Vec::new();
            for i in 0..total {
                data.extend(format!("{{\"n\":{i}}}\n").into_bytes());
            }
            data.extend(br#"{"id":1,"result":{"turn":{"id":"t"}}}"#);
            data.push(b'\n');
            data.extend(br#"{"id":2,"method":"item/commandExecution/requestApproval","params":{}}"#);
            data.push(b'\n');
            data.extend(br#"{"method":"turn/completed","params":{"turn":{"id":"t","status":"completed"}}}"#);
            data.push(b'\n');
            pump_stdout(std::io::Cursor::new(data), 1, &proto_tx, &diag_tx, &dropped_reader);
        });
        let start = Instant::now();
        let mut primed = Vec::new();
        while primed.len() < 4 {
            assert!(start.elapsed() < Duration::from_secs(2), "protocol queue did not fill");
            if let Ok(wire) = proto_rx.try_recv() {
                primed.push(wire);
            } else {
                thread::sleep(Duration::from_millis(1));
            }
        }
        thread::sleep(Duration::from_millis(20));
        assert!(primed.len() <= 4);
        let mut got = primed;
        let mut saw_result = false;
        let mut saw_permission = false;
        let mut saw_completion = false;
        while got.len() < total as usize + 3 {
            match proto_rx.recv_timeout(Duration::from_secs(2)) {
                Ok(wire) => {
                    if let Wire::Json(_, value) = &wire {
                        if value.get("result").is_some() { saw_result = true; }
                        if value.get("method").and_then(|m| m.as_str())
                            == Some("item/commandExecution/requestApproval")
                        {
                            saw_permission = true;
                        }
                        if value.get("method").and_then(|m| m.as_str()) == Some("turn/completed") {
                            saw_completion = true;
                        }
                    }
                    got.push(wire);
                }
                Err(error) => panic!("protocol stream stalled at {}: {error}", got.len()),
            }
        }
        producer.join().unwrap();
        assert_eq!(got.len(), total as usize + 3);
        assert_eq!(dropped.load(Ordering::SeqCst), 0);
        assert!(saw_result && saw_permission && saw_completion);
    }

    #[test]
    fn diagnostic_stderr_flood_is_counted_and_does_not_block() {
        let (diag_tx, _diag_rx) = mpsc::sync_channel::<Wire>(1);
        let filler = Wire::ReaderFault {
            epoch: 9,
            source: DiagSource::Stderr,
            lines: 0,
            invalid_json: 0,
            invalid_utf8: 0,
            oversized: 0,
            bytes: 0,
            read_error: false,
        };
        diag_tx.try_send(filler).unwrap();
        let dropped = AtomicU64::new(0);
        let data = b"service SECRET_STDERR_FLOOD\n".repeat(2_000);
        let started = Instant::now();
        pump_stderr(std::io::Cursor::new(data), 9, &diag_tx, &dropped, None);
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(dropped.load(Ordering::SeqCst) > 0);
    }

    struct FailingReader {
        remaining: usize,
    }

    impl Read for FailingReader {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            if self.remaining == 0 {
                return Err(std::io::Error::other("synthetic read failure"));
            }
            let n = out.len().min(self.remaining);
            for byte in &mut out[..n] {
                *byte = b'x';
            }
            self.remaining -= n;
            Ok(n)
        }
    }

    #[test]
    fn read_failure_is_a_typed_reader_fact() {
        let (proto_tx, _proto_rx) = wire_channel();
        let (diag_tx, diag_rx) = mpsc::sync_channel::<Wire>(8);
        let dropped = AtomicU64::new(0);
        pump_stdout(FailingReader { remaining: 8 }, 10, &proto_tx, &diag_tx, &dropped);
        let fault = diag_rx.try_iter().find_map(|wire| match wire {
            Wire::ReaderFault { read_error: true, source: DiagSource::Stdout, .. } => Some(()),
            _ => None,
        });
        assert!(fault.is_some());
    }

    #[test]
    fn stage_timings_use_received_boundaries_and_attempt_proof() {
        let (tx, _rx) = event_channel();
        let mut diag = DiagEmitter::new();
        let mut codex = test_support::test_codex(unreachable_proc());
        codex.proc.spawned_at = Instant::now() - Duration::from_millis(40);
        codex.pending.insert(1, PendingRequest::capture(Pending::CodexInit, codex.proc.epoch, None));
        codex.next_id = 2;
        let mut live = Live::Codex(codex);
        handle_response(&mut live, 1, json!({"id":1,"result":{}}), &tx, &mut diag);
        {
            let Live::Codex(c) = &mut live else { unreachable!() };
            c.timing.init_at = Some(Instant::now() - Duration::from_millis(30));
        }
        handle_response(&mut live, 2, json!({"id":2,"result":{"account":null,"requiresOpenaiAuth":false}}), &tx, &mut diag);
        handle_response(&mut live, 3, json!({"id":3,"result":{"data":[]}}), &tx, &mut diag);
        {
            let Live::Codex(c) = &mut live else { unreachable!() };
            c.timing.catalog_at = Some(Instant::now() - Duration::from_millis(20));
        }
        handle_response(
            &mut live,
            4,
            json!({"id":4,"result":{"thread":{"id":"t"}}}),
            &tx,
            &mut diag,
        );
        {
            let Live::Codex(c) = &mut live else { unreachable!() };
            c.turn_id = Some("turn-1".into());
            c.current_attempt = Some("attempt-1".into());
            c.busy = true;
            c.timing.turn_at = Some(Instant::now() - Duration::from_millis(10));
            handle_codex_notification(
                c,
                "turn/completed",
                &json!({"turnId":"turn-1","turn":{"id":"turn-1","status":"completed"}}),
                &tx,
                &mut diag,
            );
        }
        drop(live);
        drop(tx);
        let diagnostics = diag.drain();
        let stages: Vec<_> = diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.kind == DiagKind::Stage)
            .collect();
        assert!(stages.iter().any(|s| s.stage == DiagStage::Handshake
            && s.duration_ms.unwrap_or(0) >= 40), "{stages:#?}");
        assert!(stages.iter().any(|s| s.stage == DiagStage::Catalog), "{stages:#?}");
        assert!(stages.iter().any(|s| s.stage == DiagStage::Session), "{stages:#?}");
        assert!(stages.iter().any(|s| s.stage == DiagStage::Turn
            && s.attempt.as_deref() == Some("attempt-1")));
    }

    #[test]
    fn old_epoch_reader_facts_cannot_change_the_new_connection() {
        let mut codex = test_support::test_codex(unreachable_proc());
        codex.proc.epoch = 7;
        let mut live = Some(Live::Codex(codex));
        let (tx, rx) = event_channel();
        let mut diag = DiagEmitter::new();
        handle_wire(
            &mut live,
            Wire::ReaderFault {
                epoch: 6,
                source: DiagSource::Stdout,
                lines: 1,
                invalid_json: 1,
                invalid_utf8: 0,
                oversized: 0,
                bytes: 1,
                read_error: false,
            },
            &mut diag,
            &tx,
        );
        handle_wire(
            &mut live,
            Wire::Json(6, json!({"method":"error","params":{"willRetry":true}})),
            &mut diag,
            &tx,
        );
        assert!(rx.try_recv().is_err());
    }

    fn python_peer(home: &Path, body: &str) -> ProcessCommand {
        let script = home.join("peer.py");
        std::fs::write(&script, body).unwrap();
        let mut cmd = ProcessCommand::new("python");
        cmd.arg(&script)
            .current_dir(home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }

    fn readable_stdin_peer(home: &Path, epoch: u64) -> Proc {
        let mut peer = python_peer(home, "import sys\nfor line in sys.stdin:\n pass\n");
        #[cfg(windows)]
        peer.creation_flags(CREATE_NO_WINDOW);
        let (proto_tx, _proto_rx) = wire_channel();
        let (diag_tx, _diag_rx) = mpsc::sync_channel(DIAG_WIRE_CAPACITY);
        spawn_command(peer, "codex", &home.to_string_lossy(), epoch, home,
            &proto_tx, &diag_tx, &Arc::new(AtomicU64::new(0))).unwrap()
    }

    #[cfg(windows)]
    #[test]
    fn codex_thread_preparation_requests_native_restriction_without_a_prompt() {
        let home=test_home("fractal-codex-restricted-prepare");
        let body=r#"import json,sys
r=json.loads(sys.stdin.readline())
assert r['method']=='thread/start'
p=r['params']
assert p['sandbox']=='workspace-write' and p['approvalPolicy']=='on-request'
assert p['config']['windows']['sandbox']=='unelevated'
s=p['config']['sandbox_workspace_write']
assert s['writable_roots']==[] and s['exclude_tmpdir_env_var'] and s['exclude_slash_tmp']
print(json.dumps({'id':r['id'],'result':{'thread':{'id':'fixture-native-thread'},'cwd':p['cwd'],'model':'fixture-model','sandbox':{'type':'workspaceWrite','writableRoots':[],'excludeTmpdirEnvVar':True,'excludeSlashTmp':True}}}),flush=True)
"#;
        let mut peer=python_peer(&home,body);peer.creation_flags(CREATE_NO_WINDOW);
        let (initial,_)=event_channel();
        let (events,_)=collect_until_closed(&home,peer,6,|c| {
            c.cwd=home.to_string_lossy().into_owned();begin_codex_session(c,&initial);
        });
        let scope=events.iter().position(|e|matches!(e,Event::Scope{policy,confirmed_limited:true,..} if policy=="workspace-write")).expect("verified native scope before ready");
        let ready=events.iter().position(|e|matches!(e,Event::SessionReady{..})).expect("native readiness");
        assert!(scope<ready);
        assert!(!events.iter().any(|e|matches!(e,Event::TurnStarted{..}|Event::NativeTerminal{..}|Event::AssistantStart{..})),"preparation emitted a model turn");
        assert_eq!(home.parent(),Some(std::env::temp_dir().as_path()));
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn sol_late_rpc_interrupt_after_cancel_keeps_its_send_attempt() {
        let home = test_home("diag-rpc-interrupt-origin");
        let mut codex = test_support::test_codex(readable_stdin_peer(&home, 8));
        codex.thread_id = Some("thread-1".into());
        codex.turn_id = Some("old-turn".into());
        codex.current_attempt = Some("old-attempt".into());
        codex.busy = true;
        let mut live = Live::Codex(codex);
        let (tx, rx) = event_channel();
        let mut diag = DiagEmitter::new();
        handle_command(&mut live, Command::Cancel { attempt_id: "old-attempt".into() }, &tx, &mut diag);
        if let Live::Codex(c) = &mut live {
            assert!(c.pending.contains_key(&1), "interrupt was not sent");
            handle_codex_notification(c, "turn/completed", &json!({"turn":{
                "id":"old-turn","status":"cancelled","error":null}}), &tx, &mut diag);
        }
        handle_command(&mut live, Command::Prompt { attempt_id:"new-attempt".into(),
            text:"synthetic new request".into(), model:"test-model".into(), effort:"low".into(),expected_mode:String::new() }, &tx, &mut diag);
        while rx.try_recv().is_ok() {}
        let _ = diag.drain();
        handle_response(&mut live, 1, json!({"id":1,"error":{
            "code":-32603,"message":"SECRET_OLD_INTERRUPT"}}), &tx, &mut diag);
        let event = diag.drain().into_iter().find(|event| event.source == DiagSource::Rpc).unwrap();
        assert_eq!(event.epoch, 8);
        assert_eq!(event.attempt.as_deref(), Some("old-attempt"),
            "old interrupt RPC was attributed to the newer attempt");
        assert!(event.history_only);
        assert!(!rx.try_iter().any(|event| matches!(event, Event::Error(_))),
            "retired interrupt changed the current UI/error path");
        if let Live::Codex(c) = &live {
            assert_eq!(c.current_attempt.as_deref(), Some("new-attempt"));
        }
        drop(live);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn sol_late_rpc_config_after_cancel_keeps_its_send_attempt() {
        let home = test_home("diag-rpc-config-origin");
        let mut acp = test_acp();
        acp.proc = readable_stdin_peer(&home, 9);
        let mut live = Live::Acp(acp);
        let (tx, _rx) = event_channel();
        let mut diag = DiagEmitter::new();
        handle_command(&mut live, Command::Prompt { attempt_id:"old-attempt".into(),
            text:"synthetic old request".into(), model:"model-a".into(), effort:"low".into(),expected_mode:String::new() }, &tx, &mut diag);
        handle_command(&mut live, Command::Cancel { attempt_id:"old-attempt".into() }, &tx, &mut diag);
        handle_command(&mut live, Command::Prompt { attempt_id:"new-attempt".into(),
            text:"synthetic new request".into(), model:"model-b".into(), effort:"low".into(),expected_mode:String::new() }, &tx, &mut diag);
        if let Live::Acp(a) = &live {
            assert!(a.pending.contains_key(&1) && a.pending.contains_key(&2));
            assert_eq!(a.current_attempt.as_deref(), Some("new-attempt"));
        }
        let _ = diag.drain();
        handle_response(&mut live, 1, json!({"id":1,"error":{
            "code":-32603,"message":"SECRET_OLD_CONFIG"}}), &tx, &mut diag);
        let event = diag.drain().into_iter().find(|event| event.source == DiagSource::Rpc).unwrap();
        assert_eq!(event.epoch, 9);
        assert_eq!(event.attempt.as_deref(), Some("old-attempt"),
            "old configuration RPC was attributed to the newer attempt");
        assert!(event.history_only);
        if let Live::Acp(a) = &live {
            assert_eq!(a.current_attempt.as_deref(), Some("new-attempt"),
                "retired config failure ended a new attempt");
            assert_eq!(a.pending_prompt.as_deref(), Some("synthetic new request"));
        }
        drop(live);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn root_retired_config_success_does_not_advance_a_new_attempt() {
        let home = test_home("diag-rpc-old-success");
        let mut acp = test_acp();
        acp.proc = readable_stdin_peer(&home, 9);
        let mut live = Live::Acp(acp);
        let (tx, _rx) = event_channel();
        let mut diag = DiagEmitter::new();
        handle_command(&mut live, Command::Prompt { attempt_id:"old-attempt".into(),
            text:"synthetic old request".into(), model:"model-a".into(), effort:"low".into(),expected_mode:String::new() }, &tx, &mut diag);
        handle_command(&mut live, Command::Cancel { attempt_id:"old-attempt".into() }, &tx, &mut diag);
        handle_command(&mut live, Command::Prompt { attempt_id:"new-attempt".into(),
            text:"synthetic new request".into(), model:"model-b".into(), effort:"low".into(),expected_mode:String::new() }, &tx, &mut diag);
        let next = match &live { Live::Acp(a) => a.next_id, _ => unreachable!() };
        handle_response(&mut live, 1, json!({"id":1,"result":{}}), &tx, &mut diag);
        if let Live::Acp(a) = &live {
            assert_eq!(a.next_id, next, "old config ACK dispatched a new native request");
            assert_eq!(a.current_attempt.as_deref(), Some("new-attempt"));
            assert_eq!(a.pending_prompt.as_deref(), Some("synthetic new request"));
            assert!(a.pending.contains_key(&2), "current configuration lost its response owner");
        }
        drop(live);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn sol_rpc_without_a_proven_turn_origin_is_history_only() {
        let (tx, _rx) = event_channel();
        let mut diag = DiagEmitter::new();
        emit_rpc_error(&tx, &mut diag, "grok", 8, &Pending::AcpSetConfig, Some(-32603), None, true);
        let event = diag.drain().pop().unwrap();
        assert_eq!(event.epoch, 8);
        assert!(event.attempt.is_none());
        assert!(event.history_only, "unproven RPC origin became a current connection cause");
    }

    #[test]
    fn sol_large_stdin_prompt_does_not_deadlock_behind_stdout_burst() {
        let home = test_home("diag-duplex");
        let mut peer = python_peer(&home, concat!(
            "import json, sys\n",
            "for n in range(512):\n",
            " print(json.dumps({'jsonrpc':'2.0','method':'fixture/progress','params':{'n':n,'padding':'x'*256}}), flush=True)\n",
            "print(json.dumps({'jsonrpc':'2.0','id':777,'method':'item/commandExecution/requestApproval','params':{}}), flush=True)\n",
            "record = sys.stdin.readline()\n",
            "print(json.dumps({'jsonrpc':'2.0','id':99,'result':{'received':len(record)}}), flush=True)\n",
            "print(json.dumps({'jsonrpc':'2.0','method':'turn/completed','params':{'turn':{'id':'t','status':'completed'}}}), flush=True)\n",
        ));
        #[cfg(windows)]
        peer.creation_flags(CREATE_NO_WINDOW);
        let (proto_tx, proto_rx) = wire_channel();
        let (diag_tx, _diag_rx) = mpsc::sync_channel::<Wire>(DIAG_WIRE_CAPACITY);
        let dropped = Arc::new(AtomicU64::new(0));
        let mut proc = spawn_command(peer, "codex", &home.to_string_lossy(), 1, &home,
            &proto_tx, &diag_tx, &dropped).unwrap();
        let (done_tx, done_rx) = mpsc::channel();
        let writer = thread::spawn(move || {
            let result = proc.write(&json!({"jsonrpc":"2.0","id":1,"method":"session/prompt",
                "params":{"text":"q".repeat(512 * 1024)}}));
            let _ = done_tx.send((result, proc));
        });
        // The owner is inside Proc::write: it cannot drain stdout at this point.
        let (result, proc) = match done_rx.recv_timeout(Duration::from_secs(3)) {
            Ok(outcome) => outcome,
            Err(_) => {
                // Release a blocked reader before failing so this negative
                // fixture never leaves a blocked child behind.
                drop(proto_rx);
                if let Ok((_, proc)) = done_rx.recv_timeout(Duration::from_secs(3)) {
                    drop(proc);
                    writer.join().unwrap();
                }
                let _ = std::fs::remove_dir_all(&home);
                panic!("stdin write deadlocked behind the unread stdout protocol queue");
            }
        };
        assert!(result.is_ok(), "large synthetic prompt was not delivered: {result:?}");
        let mut progress = 0;
        let mut permission = false;
        let mut acknowledged = false;
        let mut completed = false;
        loop {
            match proto_rx.recv_timeout(Duration::from_secs(3)).unwrap() {
                Wire::Json(_, value) => {
                    progress += usize::from(value["method"] == "fixture/progress");
                    permission |= value["id"] == 777;
                    acknowledged |= value["id"] == 99
                        && value["result"]["received"].as_u64().unwrap_or(0) > 512 * 1024;
                    completed |= value["method"] == "turn/completed";
                }
                Wire::Closed(_) => break,
                _ => {}
            }
        }
        writer.join().unwrap();
        drop(proc);
        assert_eq!(progress, 512);
        assert!(permission && acknowledged && completed);
        assert_eq!(dropped.load(Ordering::SeqCst), 0);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn sol_stale_native_turn_error_cannot_become_an_unscoped_current_cause() {
        let mut codex = test_support::test_codex(unreachable_proc());
        codex.turn_id = Some("new-turn".into());
        codex.current_attempt = Some("new-attempt".into());
        codex.busy = true;
        let (tx, rx) = event_channel();
        let mut diag = DiagEmitter::new();
        handle_codex_notification(&mut codex, "error", &json!({"turnId":"old-turn",
            "willRetry":true,"error":{"codexErrorInfo":{"responseStreamDisconnected":{"httpStatusCode":401}}}}),
            &tx, &mut diag);
        assert!(diag.drain().is_empty(), "old native turn became a current connection cause");
        assert!(rx.try_iter().next().is_none());
    }

    #[test]
    fn sol_native_retry_uses_only_the_diagnostic_lane() {
        let mut codex = test_support::test_codex(unreachable_proc());
        codex.turn_id = Some("turn-1".into());
        codex.current_attempt = Some("attempt-1".into());
        codex.busy = true;
        let (tx, rx) = event_channel();
        let mut diag = DiagEmitter::new();
        handle_codex_notification(&mut codex, "error", &json!({"turnId":"turn-1",
            "willRetry":true,"error":{"message":"SECRET_NATIVE_RETRY",
            "codexErrorInfo":{"responseStreamDisconnected":{"httpStatusCode":401}}}}),
            &tx, &mut diag);
        assert!(diag.drain().iter().any(|event| event.kind == DiagKind::AuthError && event.code == Some(401)));
        assert!(rx.try_iter().all(|event| !matches!(event, Event::Error(_))),
            "retry diagnostic duplicated into conversation/handoff Event::Error");
    }

    #[test]
    fn sol_native_retry_flood_has_a_finite_diagnostic_backlog_and_no_event_copy() {
        let mut codex = test_support::test_codex(unreachable_proc());
        codex.turn_id = Some("turn-1".into());
        codex.current_attempt = Some("attempt-1".into());
        codex.busy = true;
        let (tx, rx) = event_channel();
        let mut diag = DiagEmitter::new();
        let input = json!({"turnId":"turn-1","willRetry":true,"error":{
            "codexErrorInfo":{"responseStreamDisconnected":{"httpStatusCode":401}}}});
        for _ in 0..3_000 {
            handle_codex_notification(&mut codex, "error", &input, &tx, &mut diag);
        }
        let batch = diag.inbox.as_ref().unwrap().poll();
        assert!(batch.events.len() <= diagnostics::UI_DIAG_CAPACITY + 2);
        assert_eq!(batch.events.len() as u64 + batch.lost, 3_000);
        assert_eq!(batch.events.last().unwrap().seq, 2_999);
        assert!(rx.try_iter().next().is_none(), "native retry copied into the unbounded event lane");
    }

    #[test]
    fn sol_valid_large_native_frame_refuses_before_a_later_completion() {
        let home = test_home("diag-large-valid");
        let (events, _) = collect_until_closed(&home, python_peer(&home, &(format!("RECORD_LIMIT = {STDOUT_RECORD_LIMIT}\n") + concat!(
            "import json\n",
            "print(json.dumps({'jsonrpc':'2.0','method':'item/completed','params':{'turnId':'turn-1','item':{'id':'tool-1','type':'commandExecution','command':'synthetic','status':'completed','exitCode':0,'aggregatedOutput':'x'*(RECORD_LIMIT+64)}}}), flush=True)\n",
            "print(json.dumps({'jsonrpc':'2.0','method':'turn/completed','params':{'turnId':'turn-1','turn':{'id':'turn-1','status':'completed','error':None}}}), flush=True)\n",
        ))), 4, |c| {
            c.thread_id = Some("thread-1".into());
            c.turn_id = Some("turn-1".into());
            c.current_attempt = Some("attempt-1".into());
            c.busy = true;
        });
        assert!(events.iter().any(|event| matches!(event,
            Event::TurnDone { status, .. } if status == "unknown")));
        assert!(events.iter().any(|event| matches!(event, Event::Disconnected(_))));
        assert!(!events.iter().any(|event| matches!(event,
            Event::TurnDone { status, .. } if status == "completed")));
        assert!(!events.iter().any(|event| matches!(event, Event::Tool { evidence: Some(_), .. })));
        assert!(events.iter().any(|event| matches!(event,
            Event::Diagnostic(diagnostic) if diagnostic.kind == DiagKind::RecordLimit
                && diagnostic.bytes.unwrap_or(0) > STDOUT_RECORD_LIMIT as u64)));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn sol_valid_frame_above_the_former_cap_is_delivered_with_completion() {
        let home = test_home("diag-large-headroom");
        let payload = 2 * 1024 * 1024;
        assert!(payload < STDOUT_RECORD_LIMIT);
        let script = format!("PAYLOAD = {payload}\n") + concat!(
            "import json\n",
            "print(json.dumps({'jsonrpc':'2.0','method':'item/completed','params':{'turnId':'turn-1','item':{'id':'tool-1','type':'commandExecution','command':'synthetic','status':'completed','exitCode':0,'aggregatedOutput':'x'*PAYLOAD}}}), flush=True)\n",
            "print(json.dumps({'jsonrpc':'2.0','method':'turn/completed','params':{'turnId':'turn-1','turn':{'id':'turn-1','status':'completed','error':None}}}), flush=True)\n",
        );
        let (events, _) = collect_until_closed(&home, python_peer(&home, &script), 4, |c| {
            c.thread_id = Some("thread-1".into());
            c.turn_id = Some("turn-1".into());
            c.current_attempt = Some("attempt-1".into());
            c.busy = true;
        });
        assert!(events.iter().any(|event| matches!(event, Event::Tool { evidence: Some(evidence), .. }
            if evidence.success && evidence.exit_code == Some(0))));
        assert!(events.iter().any(|event| matches!(event,
            Event::TurnDone { status, detail, .. } if status == "completed" && detail.is_empty())));
        assert!(!events.iter().any(|event| matches!(event,
            Event::Diagnostic(diagnostic) if diagnostic.kind == DiagKind::RecordLimit)));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn sol_null_error_on_completed_turn_has_no_false_failure_detail() {
        for (status, error) in [("completed", Value::Null),
            ("failed", json!({"message":"SECRET_NATIVE_FAILURE"}))] {
            let mut codex = test_support::test_codex(unreachable_proc());
            codex.turn_id = Some("turn-1".into());
            codex.current_attempt = Some("attempt-1".into());
            codex.busy = true;
            let (tx, rx) = event_channel();
            let mut diag = DiagEmitter::new();
            handle_codex_notification(&mut codex, "turn/completed", &json!({"turn":{
                "id":"turn-1","status":status,"error":error}}), &tx, &mut diag);
            let detail = rx.try_iter().find_map(|event| match event {
                Event::TurnDone { status: actual, detail, .. } => {
                    assert_eq!(actual, status);
                    Some(detail)
                },
                _ => None,
            }).expect("native terminal outcome");
            if status == "completed" {
                assert!(detail.is_empty(), "null error fabricated a failed outcome: {detail}");
            } else {
                assert!(detail.contains("детали исключены"));
                assert!(!detail.contains("SECRET_NATIVE_FAILURE"));
            }
        }
    }

    fn collect_until_closed(home: &Path, cmd: ProcessCommand, epoch: u64, configure: impl FnOnce(&mut Codex)) -> (Vec<Event>, Duration) {
        let (proto_tx, proto_rx) = wire_channel();
        let (diag_tx, diag_rx) = mpsc::sync_channel::<Wire>(DIAG_WIRE_CAPACITY);
        let dropped = Arc::new(AtomicU64::new(0));
        let started = Instant::now();
        let proc = spawn_command(
            cmd, "codex", &home.to_string_lossy(), epoch, home, &proto_tx, &diag_tx, &dropped,
        ).unwrap();
        let mut codex = test_support::test_codex(proc);
        configure(&mut codex);
        let mut live = Some(Live::Codex(codex));
        let (event_tx, event_rx) = event_channel();
        let mut diag = DiagEmitter::new();
        let deadline = Instant::now() + Duration::from_secs(8);
        while live.is_some() {
            assert!(Instant::now() < deadline, "peer was not retired on the stdout lifecycle");
            while let Ok(wire) = diag_rx.try_recv() {
                handle_wire(&mut live, wire, &mut diag, &event_tx);
            }
            while let Ok(wire) = proto_rx.try_recv() {
                handle_wire(&mut live, wire, &mut diag, &event_tx);
            }
            if live.is_none() {
                break;
            }
            match proto_rx.recv_timeout(Duration::from_millis(30)) {
                Ok(wire) => {
                    while let Ok(diag_wire) = diag_rx.try_recv() {
                        handle_wire(&mut live, diag_wire, &mut diag, &event_tx);
                    }
                    handle_wire(&mut live, wire, &mut diag, &event_tx);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => panic!("protocol channel closed without Closed"),
            }
        }
        drop(event_tx);
        let mut events: Vec<_> = event_rx.try_iter().collect();
        events.extend(diag.drain().into_iter().map(Event::Diagnostic));
        (events, started.elapsed())
    }

    #[test]
    fn stderr_eof_keeps_the_process_until_later_stdout_completion() {
        let home = test_home("diag-stderr-eof");
        let (events, elapsed) = collect_until_closed(
            &home,
            python_peer(&home, concat!(
                "import os, sys, time\n",
                "os.close(2)\n",
                "time.sleep(0.45)\n",
                "sys.stdout.write('{\"id\":1,\"result\":{\"turn\":{\"id\":\"turn-1\"}}}\\n')\n",
                "sys.stdout.write('{\"method\":\"turn/completed\",\"params\":{\"turnId\":\"turn-1\",\"turn\":{\"id\":\"turn-1\",\"status\":\"completed\"}}}\\n')\n",
                "sys.stdout.flush()\n",
            )),
            3,
            |c| {
                c.thread_id = Some("thread-1".into());
                c.turn_id = Some("turn-1".into());
                c.current_attempt = Some("attempt-1".into());
                c.busy = true;
                c.pending.insert(1, PendingRequest::capture(Pending::CodexTurn, c.proc.epoch, c.current_attempt.clone()));
            },
        );
        let started = events.iter().position(|event| matches!(event, Event::TurnStarted { .. }));
        let done = events.iter().position(|event| matches!(event,
            Event::TurnDone { status, .. } if status == "completed"));
        let closed = events.iter().position(|event| matches!(event, Event::Disconnected(_)));
        assert!(started.is_some(), "late stdout response was not delivered: {events:?}");
        assert!(done.is_some(), "late stdout completion was not delivered: {events:?}");
        assert!(closed.is_some());
        assert!(started.unwrap() < closed.unwrap());
        assert!(done.unwrap() < closed.unwrap());
        assert!(elapsed >= Duration::from_millis(300), "retired too early: {elapsed:?}");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn stdout_eof_retires_without_waiting_for_a_held_stderr() {
        let home = test_home("diag-stdout-eof");
        let (events, elapsed) = collect_until_closed(
            &home,
            python_peer(&home, concat!(
                "import os, sys, time\n",
                "sys.stdout.write('{\"method\":\"turn/completed\",\"params\":{\"turnId\":\"turn-1\",\"turn\":{\"id\":\"turn-1\",\"status\":\"completed\"}}}\\n')\n",
                "sys.stdout.flush()\n",
                "os.close(1)\n",
                "time.sleep(20)\n",
            )),
            5,
            |c| {
                c.thread_id = Some("thread-1".into());
                c.turn_id = Some("turn-1".into());
                c.current_attempt = Some("attempt-1".into());
                c.busy = true;
            },
        );
        assert!(events.iter().any(|event| matches!(event,
            Event::TurnDone { status, .. } if status == "completed")));
        assert!(events.iter().any(|event| matches!(event, Event::Disconnected(_))));
        assert!(elapsed < Duration::from_secs(3), "stdout EOF waited on stderr: {elapsed:?}");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn oversized_stdout_record_ends_the_open_turn_as_unknown() {
        let mut codex = test_support::test_codex(unreachable_proc());
        codex.proc.epoch = 4;
        codex.thread_id = Some("thread-1".into());
        codex.turn_id = Some("turn-1".into());
        codex.current_attempt = Some("attempt-1".into());
        codex.busy = true;
        codex.pending.insert(1, PendingRequest::capture(Pending::CodexTurn, codex.proc.epoch, codex.current_attempt.clone()));
        let mut live = Some(Live::Codex(codex));
        let (proto_tx, proto_rx) = wire_channel();
        let (diag_tx, _diag_rx) = mpsc::sync_channel::<Wire>(4);
        let dropped = AtomicU64::new(0);
        let mut data = Vec::new();
        data.extend(std::iter::repeat(b'y').take(STDOUT_RECORD_LIMIT + 32));
        data.push(b'\n');
        pump_stdout(std::io::Cursor::new(data), 4, &proto_tx, &diag_tx, &dropped);
        drop(proto_tx);
        let (tx, rx) = event_channel();
        let mut diag = DiagEmitter::new();
        while let Ok(wire) = proto_rx.recv_timeout(Duration::from_secs(2)) {
            handle_wire(&mut live, wire, &mut diag, &tx);
        }
        let events: Vec<_> = rx.try_iter().collect();
        let diagnostics = diag.drain();
        assert!(events.iter().any(|event| matches!(event,
            Event::TurnDone { status, .. } if status == "unknown")));
        assert!(!events.iter().any(|event| matches!(event,
            Event::TurnDone { status, .. } if status == "completed" || status == "failed")));
        assert!(live.is_none(), "a refused connection retained unobserved native work");
        assert!(diagnostics.iter().any(|event| event.kind == DiagKind::RecordLimit
            && event.bytes.unwrap_or(0) > STDOUT_RECORD_LIMIT as u64));
    }

    #[test]
    fn stop_is_served_during_a_protocol_backlog_and_native_records_arrive() {
        let home = test_home("diag-stop-backlog");
        let owner_home = home.clone();
        let (proto_tx, proto_rx) = wire_channel();
        let producer_tx = proto_tx.clone();
        let (diag_tx, diag_rx) = mpsc::sync_channel::<Wire>(8);
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (event_tx, event_rx) = event_channel();
        let (bus, inbox) = diagnostics::diag_bus(diagnostics::UI_DIAG_CAPACITY);
        let mut codex = test_support::test_codex(readable_stdin_peer(&home, 4));
        codex.proc.epoch = 4;
        codex.thread_id = Some("thread-1".into());
        codex.turn_id = Some("turn-1".into());
        codex.current_attempt = Some("attempt-1".into());
        codex.busy = true;
        // Stop allocates the next request id. Keep the seeded turn response
        // on id 1 so the interrupt cannot replace it.
        codex.next_id = 2;
        codex.pending.insert(1, PendingRequest::capture(Pending::CodexTurn, codex.proc.epoch, codex.current_attempt.clone()));
        let owner = thread::spawn(move || {
            let _inbox = inbox;
            owner_loop(
                owner_home,
                event_tx,
                cmd_rx,
                proto_tx,
                proto_rx,
                diag_tx,
                diag_rx,
                DiagEmitter::from_bus(bus),
                Some(Live::Codex(codex)),
                0,
                Duration::from_millis(5),
            );
        });
        let producer = thread::spawn(move || {
            for n in 0..300 {
                let wire = Wire::Json(4, json!({
                    "method": "item/agentMessage/delta",
                    "params": {"turnId": "turn-1", "itemId": "m", "delta": format!("{n}")}
                }));
                if producer_tx.send(wire).is_err() { return; }
            }
            if producer_tx.send(Wire::Json(4, json!({"id":1,"result":{"turn":{"id":"turn-1"}}}))).is_err() {
                return;
            }
            if producer_tx.send(Wire::Json(4, json!({
                "id": 71,
                "method": "item/commandExecution/requestApproval",
                "params": {"command": "echo hi"}
            }))).is_err() {
                return;
            }
            for n in 0..40 {
                let wire = Wire::Json(4, json!({
                    "method": "item/agentMessage/delta",
                    "params": {"turnId": "turn-1", "itemId": "m2", "delta": format!("b{n}")}
                }));
                if producer_tx.send(wire).is_err() { return; }
            }
            let _ = producer_tx.send(Wire::Json(4, json!({
                "method": "turn/completed",
                "params": {"turnId": "turn-1", "turn": {"id": "turn-1", "status": "completed"}}
            })));
        });
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut saw_delta = false;
        let mut stop_before_completion = false;
        let mut saw_start = false;
        let mut saw_permission = false;
        let mut saw_done = false;
        while Instant::now() < deadline && !(saw_start && saw_permission && saw_done && stop_before_completion) {
            let event = match event_rx.recv_timeout(Duration::from_millis(50)) {
                Ok(event) => event,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            match &event {
                Event::AssistantDelta { .. } if !saw_delta => {
                    saw_delta = true;
                    cmd_tx.send(Command::Cancel { attempt_id: "attempt-1".into() }).unwrap();
                }
                Event::StopPending { .. } => {
                    stop_before_completion = !saw_start && !saw_done;
                }
                Event::Error(text) if text.contains("turn/interrupt") => {
                    stop_before_completion = !saw_start && !saw_done;
                }
                Event::TurnStarted { .. } => saw_start = true,
                Event::Permission(_) => saw_permission = true,
                Event::TurnDone { status, .. } if status == "completed" => saw_done = true,
                _ => {}
            }
        }
        drop(cmd_tx);
        producer.join().unwrap();
        owner.join().unwrap();
        while let Ok(event) = event_rx.try_recv() {
            match &event {
                Event::TurnStarted { .. } => saw_start = true,
                Event::Permission(_) => saw_permission = true,
                Event::TurnDone { status, .. } if status == "completed" => saw_done = true,
                _ => {}
            }
        }
        assert!(stop_before_completion, "Stop was not served before the queued native response/completion");
        assert!(saw_start, "RPC response was not delivered");
        assert!(saw_permission, "permission request was not delivered");
        assert!(saw_done, "completion was not delivered");
        let _ = std::fs::remove_dir_all(home);
    }

    fn unreachable_proc() -> Proc {
        let mut spec = NativeProcessSpec::new(resolve_image(std::ffi::OsStr::new("cmd.exe")).unwrap(), std::env::current_dir().unwrap());
        spec.args(["/c", "exit", "0"]);
        let mut child = OwnedProcess::spawn(&spec, "unit-holder").unwrap();
        let stdin = child.take_stdin().unwrap();
        child.wait_timeout(Duration::from_secs(2)).unwrap();
        Proc { prepare_only:false,prepared:false,baseline_processes:None,last_processes:None,activity_checked:Instant::now(),epoch: 0, child, stdin: BoundedWriter::spawn(stdin), closed: false,
            spawned_at: Instant::now(), spawn_ms: 0,
            dropped: Arc::new(AtomicU64::new(0)),
            socket_path: None,
        #[cfg(windows)] ws_writer: None,
        #[cfg(windows)] ws_reader: None, socket_endpoint: None, ws_stop: None }
    }

    #[test]
    fn nonreading_native_stdin_cannot_hold_shutdown_or_trigger_a_second_send() {
        let home = test_home("nonreading-stdin");
        let command = python_peer(&home, "import time\ntime.sleep(20)\n");
        let (proto_tx, proto_rx) = wire_channel();
        let (diag_tx, diag_rx) = mpsc::sync_channel(DIAG_WIRE_CAPACITY);
        let proc = spawn_command(command, "codex", &home.to_string_lossy(), 1, &home,
            &proto_tx, &diag_tx, &Arc::new(AtomicU64::new(0))).unwrap();
        let mut codex = test_support::test_codex(proc);
        codex.thread_id = Some("owned-thread".into());
        let (events, observed) = event_channel();
        let (commands, incoming) = mpsc::sync_channel(32);
        let (bus, inbox) = diagnostics::diag_bus(diagnostics::UI_DIAG_CAPACITY);
        let owner_home = home.clone();
        let join = thread::spawn(move || owner_loop(owner_home, events, incoming, proto_tx, proto_rx,
            diag_tx, diag_rx, DiagEmitter::from_bus(bus), Some(Live::Codex(codex)), 1, Duration::ZERO));
        let backend = Backend { closed:AtomicBool::new(false), tx:commands, join:Mutex::new(Some(join)), diagnostics:Mutex::new(inbox) };
        assert!(backend.send(Command::Prompt { attempt_id:"stalled-write".into(), text:"x".repeat(512 * 1024), model:"fixture".into(), effort:"low".into(),expected_mode:String::new() }));
        thread::sleep(Duration::from_millis(50));
        let started = Instant::now();
        backend.shutdown();
        assert!(started.elapsed() < Duration::from_millis(900), "shutdown waited on a nonreading native stdin");
        let deadline = Instant::now() + Duration::from_secs(4);
        let mut unknown = 0;
        let mut disconnected = false;
        while Instant::now() < deadline && !disconnected {
            match observed.recv_timeout(Duration::from_millis(100)) {
                Ok(Event::TurnDone { attempt_id, status, .. }) if attempt_id == "stalled-write" => {
                    assert_eq!(status, "unknown"); unknown += 1;
                }
                Ok(Event::Disconnected(_)) => disconnected = true,
                Ok(_) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => break,
            }
        }
        assert!(disconnected, "owned process did not retire after its finite writer deadline");
        assert_eq!(unknown, 1, "possibly-sent attempt was retried or lost");
        assert!(!backend.send(Command::Cancel { attempt_id:"stalled-write".into() }));
        drop(backend);
        std::fs::remove_dir_all(home).unwrap();
    }
}
