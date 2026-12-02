//! Native conversation adapters for Codex, dsh, Grok and ML.AI.
//!
//! Verified against the installed CLI on this Windows host on 2026-11-12:
//! Codex CLI 0.167.1 app-server. The adapter only speaks the CLI's own
//! protocol; it does not create a second model loop or read auth.
//!
//! The backend owns its child processes and stdin. A reader thread per child
//! forwards newline-delimited JSON to the owner thread; the UI only sees typed
//! events and never blocks on a child.

use crate::diagnostics::{
    self, safe_provider, Diagnostic, Kind as DiagKind, Source as DiagSource, Stage as DiagStage,
};
use crate::model::{choose_effort, Choice, ModelChoice};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command as ProcessCommand, Stdio};
use fractal_control::process::{NativeProcessSpec, OwnedProcess};
use fractal_control::transport::{BoundedWriter, WriteReceipt};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[path = "grok_native.rs"]
pub(crate) mod grok_native;
use grok_native::Grok;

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
    /// Advertised native commands for this binding. `unknown` is not an empty menu.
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
    CodexHookFailure(crate::codex_tool_hint::CompletedFailure),
    CodexHookRun { thread: String, turn: String, run: String, started: bool },
    CodexResumeFailed { native_id: String, reason: CodexResumeFailure },
    DelegationProposed { rpc_id: Option<Value>, call: crate::proposal::ProposalCall },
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
    /// The task frame was definitely written to the launched official dsh
    /// process. No native session or turn id exists yet, so this receipt never
    /// carries one: the CLI's own session event supplies the native id later.
    TaskWritten {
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
    DelegationReceipt { rpc_id: Value, native_thread_id: String, turn_id: String, recorded: bool },
    Prepare { provider: String, cwd: String },
    Bind { model: String, effort: String, resume: Option<String> },
    Connect {
        provider: String,
        cwd: String,
        model: String,
        effort: String,
        resume: Option<String>,
        /// The dsh preset a verified switch mapped from the confirmed origin
        /// scope. `None` and a value the adapter cannot launch are refused,
        /// never widened.
        permission: Option<String>,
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

    /// The ordinary dsh surface takes the whole task as one stdin frame and
    /// reads until EOF, so the frame is written once and stdin closes behind
    /// it. A timeout or short write may have delivered part of the task, so the
    /// caller must report unknown delivery and never replay it.
    fn write_task(&mut self, text: &str) -> Result<WriteReceipt, String> {
        let mut bytes = text.as_bytes().to_vec();
        bytes.push(b'\n');
        let receipt = self.stdin.begin_write(bytes).map_err(|error| error.to_string())?;
        // Closing the queue makes the owned writer close stdin after flush.
        // Headless reads to EOF before it emits its first session event.
        self.stdin.close();
        Ok(receipt)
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

mod mlai;

enum Live {
    Codex(Codex),
    /// The ordinary dsh main surface. The binding is a native session, not a
    /// process: each ordinary turn is one official CLI launch that carries the
    /// task on stdin, and later turns resume the native id the first one
    /// reported.
    Headless(Headless),
    Grok(Grok),
}

/// Where a dsh launch failed. Before the child exists the task never reached a
/// process, so the input is definitely unwritten and may stay in the composer.
/// Once the child exists a failed stdin write may already be partial, so
/// delivery is unknown: the turn ends as `unknown` and nothing is replayed.
#[derive(Debug)]
enum SpawnFailure {
    Definite(String),
    Unknown(String),
}

const HEADLESS_INPUT_TIMEOUT: Duration = Duration::from_secs(30);

/// One native process per ordinary prompt, with a durable native session ID.
struct Headless {
    provider: &'static str,
    native_run: Option<String>,
    cwd: String,
    /// Connection epoch. Turn epochs are derived from it and never equal it.
    epoch: u64,
    /// Whether the current launch already published its matching session
    /// record; a resumed session confirms each turn exactly once.
    session_confirmed: bool,
    program: String,
    profile: String,
    permission_mode: String,
    approval: String,
    pending_input: Option<WriteReceipt>,
    /// Confirmed native id, bound only from the CLI's own session evidence.
    session_id: Option<String>,
    current_attempt: Option<String>,
    busy: bool,
    cancel_pending: bool,
    final_seen: bool,
    /// Status a final event claimed for this turn. Completion still requires
    /// the observed process exit; a final alone never ends the turn.
    final_outcome: Option<(String, String)>,
    text_open: bool,
    text: String,
    turns: u64,
    proc: Option<Proc>,
    dropped: Arc<AtomicU64>,
    proto_tx: crate::queue::Sender<Wire>,
    diag_tx: SyncSender<Wire>,
}

impl Headless {
    /// A reader fact from a finished turn can never touch the next turn: the
    /// connection generation occupies the high bits and the turn counter the
    /// low 20 bits, on disjoint fields, so two turns never share an epoch and
    /// no turn epoch equals a connection generation.
    fn next_epoch(&mut self) -> u64 {
        self.turns = self.turns.wrapping_add(1);
        (self.epoch << 20) | (self.turns & 0xF_FFFF)
    }

    fn current_epoch(&self) -> u64 {
        self.proc.as_ref().map(|proc| proc.epoch).unwrap_or(self.epoch)
    }

    /// The ordinary launch: the same `headless` profile and argv shape the
    /// adapter build derives, with the task as the only stdin frame.
    fn spawn_turn(&mut self, text: &str) -> Result<(), SpawnFailure> {
        let epoch = self.next_epoch();
        let mut cmd = if self.provider == "mlai" {
            mlai::command(&self.program, self.session_id.as_deref(), text).map_err(SpawnFailure::Definite)?
        } else {
            let mut cmd = ProcessCommand::new(&self.program);
            cmd.arg("--profile").arg(&self.profile).arg("--json");
            if let Some(session) = &self.session_id { cmd.arg("--session-id").arg(session); }
            cmd.arg("--permission-mode").arg(&self.permission_mode)
                .arg("--approval-policy").arg(&self.approval).arg("-");
            if let Some(home) = std::env::var_os("FRACTAL_DSH_HOME").filter(|h| !h.is_empty()) {
                cmd.env("DSH_HOME", home);
            }
            cmd
        };
        cmd.current_dir(&self.cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        self.native_run = None;
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);
        let cwd = PathBuf::from(&self.cwd);
        let mut proc = match spawn_command(
            cmd, self.provider, &self.cwd, epoch, &cwd, &self.proto_tx, &self.diag_tx, &self.dropped,
        ) {
            Ok(proc) => proc,
            Err(error) => return Err(SpawnFailure::Definite(error)),
        };
        // The child exists from here on: even a failed write keeps it retained,
        // because only its own exit and stream can say what it actually got.
        let written = proc.write_task(text).map_err(SpawnFailure::Unknown);
        self.proc = Some(proc);
        self.session_confirmed = false;
        self.final_seen = false;
        self.final_outcome = None;
        self.text_open = false;
        self.text.clear();
        self.pending_input = Some(written?);
        Ok(())
    }

    fn poll_input(&mut self, tx: &crate::queue::Sender<Event>, timeout: Duration) {
        // A cold npm launch on Windows took 12s to drain its first 5282-byte
        // frame. Keep Stop available while the pipe writer waits for the CLI.
        let Some(result) = self.pending_input.as_ref().and_then(|input| input.poll(timeout)) else { return };
        self.pending_input = None;
        match result {
            Ok(()) => {
                if let Some(attempt_id) = self.current_attempt.clone() {
                    let _ = tx.send(Event::TaskWritten { attempt_id });
                }
            }
            Err(error) => self.finish("unknown", format!("Исход передачи ввода {} неизвестен; автоматический повтор отключён: {error}", self.provider), tx),
        }
    }

    fn emit_done(&mut self, attempt: &str, tx: &crate::queue::Sender<Event>) {
        if self.text_open {
            self.text_open = false;
            let text = std::mem::take(&mut self.text);
            let _ = tx.send(Event::AssistantDone {
                id: attempt.to_string(),
                text,
            });
        } else {
            self.text.clear();
        }
    }

    /// Ends the current turn and retires its process. The binding survives.
    fn finish(&mut self, status: &str, detail: String, tx: &crate::queue::Sender<Event>) {
        let attempt = self.current_attempt.take().unwrap_or_default();
        self.pending_input = None;
        self.busy = false;
        self.cancel_pending = false;
        self.final_seen = false;
        self.emit_done(&attempt, tx);
        let _ = tx.send(Event::TurnDone {
            attempt_id: attempt,
            status: status.into(),
            detail,
        });
        if let Some(mut proc) = self.proc.take() {
            proc.kill();
        }
    }

    fn on_json(&mut self, value: Value, tx: &crate::queue::Sender<Event>, diag: &mut DiagEmitter) {
        if self.provider == "mlai" { self.observe_mlai(value, tx); return; }
        let Ok(line) = serde_json::to_string(&value) else {
            return;
        };
        let event = match crate::dsh_native::parse_live_line(&line) {
            Ok(event) => event,
            Err(error) => {
                let mut diagnostic = Diagnostic::new("dsh", self.current_epoch());
                diagnostic.stage = DiagStage::Turn;
                diagnostic.source = DiagSource::Stdout;
                diagnostic.set_kind(DiagKind::ProtocolInvalid);
                diag.emit(tx, diagnostic);
                if self.busy {
                    self.finish(
                        "unknown",
                        format!("неизвестный формат события dsh: {error}"),
                        tx,
                    );
                }
                return;
            }
        };
        match event {
            crate::dsh_native::LiveEvent::Session { session_id, cwd } => {
                // The native id is confirmed only when the CLI's own evidence
                // agrees with this turn's binding: the same id it was resumed
                // with (or the fresh id of a binding that had none), opened in
                // this session's own folder.
                if let Some(native_cwd) = cwd.as_deref() {
                    if !same_dir(native_cwd, &self.cwd) {
                        self.finish(
                            "failed",
                            "dsh открыл сессию в другой папке; привязка не подтверждена".into(),
                            tx,
                        );
                        return;
                    }
                }
                match self.session_id.as_deref() {
                    None => {
                        self.session_id = Some(session_id.clone());
                        self.session_confirmed = true;
                        let _ = tx.send(Event::SessionReady { native_id: session_id });
                    }
                    Some(bound) if bound == session_id => {
                        // A resumed turn re-opens the same native session; its
                        // matching record is this attempt's acceptance evidence,
                        // published once per launch and never a new id.
                        if !self.session_confirmed {
                            self.session_confirmed = true;
                            let _ = tx.send(Event::SessionReady { native_id: session_id });
                        }
                    }
                    Some(_) => {
                        // An unapproved native-thread change is refused, never
                        // adopted: the old binding stays the binding.
                        self.finish(
                            "failed",
                            "dsh вернул другой native id; прежняя привязка сохранена".into(),
                            tx,
                        );
                        return;
                    }
                }
            }
            crate::dsh_native::LiveEvent::Text { text, truncated } => {
                if !text.is_empty() {
                    let attempt = self.current_attempt.clone().unwrap_or_default();
                    if !self.text_open {
                        self.text_open = true;
                        let _ = tx.send(Event::AssistantStart { id: attempt.clone() });
                    }
                    self.text.push_str(&text);
                    let _ = tx.send(Event::AssistantDelta {
                        id: attempt,
                        delta: text,
                    });
                }
                if truncated {
                    let _ = tx.send(Event::Notice("ответ dsh усечён по лимиту".into()));
                }
            }
            crate::dsh_native::LiveEvent::ToolCall { call_id, tool, .. } => {
                let _ = tx.send(Event::Tool {
                    evidence: None,
                    id: call_id,
                    title: tool,
                    detail: String::new(),
                    status: "running".into(),
                });
            }
            crate::dsh_native::LiveEvent::ToolResult {
                call_id,
                status,
                result,
                truncated,
                ..
            } => {
                let _ = tx.send(Event::Tool {
                    evidence: None,
                    id: call_id,
                    title: String::new(),
                    detail: if truncated {
                        format!("{result}\n…(усечено)")
                    } else {
                        result
                    },
                    status: format!("{status:?}").to_ascii_lowercase(),
                });
            }
            crate::dsh_native::LiveEvent::Final {
                session_id,
                reason,
                text,
                truncated,
            } => {
                // A final event may carry the native id of a first turn. It is
                // confirmed here under the same rule as the session event; an
                // id that contradicts the binding ends the turn instead of
                // being adopted.
                if let Some(native_id) = session_id {
                    match self.session_id.as_deref() {
                        None => {
                            self.session_id = Some(native_id.clone());
                            let _ = tx.send(Event::SessionReady { native_id });
                        }
                        Some(bound) if bound == native_id => {}
                        Some(_) => {
                            self.finish(
                                "failed",
                                "dsh вернул другой native id; прежняя привязка сохранена".into(),
                                tx,
                            );
                            return;
                        }
                    }
                }
                if !text.is_empty() {
                    let attempt = self.current_attempt.clone().unwrap_or_default();
                    if !self.text_open {
                        self.text_open = true;
                        let _ = tx.send(Event::AssistantStart { id: attempt.clone() });
                    }
                    // `final.text` is the full committed answer and replaces
                    // whatever streamed, so it is never appended after the
                    // chunks: only an unstreamed answer is shown as one delta,
                    // and Done publishes the same text once.
                    if self.text.is_empty() {
                        let _ = tx.send(Event::AssistantDelta {
                            id: attempt,
                            delta: text.clone(),
                        });
                    }
                    self.text = text;
                }
                if truncated {
                    let _ = tx.send(Event::Notice("итог dsh усечён по лимиту".into()));
                }
                self.final_seen = true;
                // The turn status follows the durable reason, not its mere
                // presence: an official success final also carries a reason
                // (`completed`), and a final without one never committed an
                // answer.
                let (status, detail) = if self.cancel_pending {
                    ("cancelled".to_string(), "остановлено пользователем".to_string())
                } else {
                    match reason {
                        Some(reason) if reason.is_terminal_success() => {
                            ("completed".to_string(), String::new())
                        }
                        Some(reason) if reason.is_cancel() => (
                            "cancelled".to_string(),
                            format!("dsh завершил ход: {}", reason.as_str()),
                        ),
                        Some(
                            reason @ (crate::dsh_native::TurnReason::Failed
                            | crate::dsh_native::TurnReason::Error
                            | crate::dsh_native::TurnReason::MaxTurns),
                        ) => (
                            "failed".to_string(),
                            format!("dsh завершил ход: {}", reason.as_str()),
                        ),
                        Some(reason) => (
                            "unknown".to_string(),
                            format!("причина завершения dsh не распознана: {}", reason.as_str()),
                        ),
                        None => (
                            "unknown".to_string(),
                            "итог dsh без подтверждённой причины".to_string(),
                        ),
                    }
                };
                // A final event is a claim, not a completion: the turn ends
                // only when the process exit is observed too.
                self.final_outcome = Some((status, detail));
            }
            crate::dsh_native::LiveEvent::Status { .. }
            | crate::dsh_native::LiveEvent::Thinking { .. }
            | crate::dsh_native::LiveEvent::Unknown { .. } => {}
        }
    }
}

impl Live {
    fn poll_input(&mut self, tx: &crate::queue::Sender<Event>) {
        match self {
            Live::Codex(_) => {}
            Live::Headless(h) => h.poll_input(tx, HEADLESS_INPUT_TIMEOUT),
            Live::Grok(g) => g.poll_input(tx, HEADLESS_INPUT_TIMEOUT),
        }
    }

    fn epoch(&self) -> u64 {
        match self {
            Live::Codex(c) => c.proc.epoch,
            Live::Headless(d) => d.current_epoch(),
            Live::Grok(g) => g.proc.as_ref().map_or(g.epoch, |proc| proc.epoch),
        }
    }

    fn provider(&self) -> &str {
        match self {
            Live::Codex(_) => "codex",
            Live::Headless(d) => d.provider,
            Live::Grok(_) => "grok",
        }
    }

    fn dropped(&self) -> &Arc<AtomicU64> {
        match self {
            Live::Codex(c) => &c.proc.dropped,
            Live::Headless(d) => &d.dropped,
            Live::Grok(g) => &g.dropped,
        }
    }

    fn turn_active(&self) -> bool {
        match self {
            Live::Codex(c) => c.busy || c.current_attempt.is_some(),
            Live::Headless(d) => d.busy,
            Live::Grok(g) => g.active(),
        }
    }

    fn kill(&mut self) {
        match self {
            Live::Codex(c) => c.proc.kill(),
            Live::Headless(d) => {
                if let Some(proc) = d.proc.as_mut() {
                    proc.kill();
                }
            }
            Live::Grok(g) => {
                if let Some(proc) = g.proc.as_mut() {
                    proc.kill();
                }
            }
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
    CodexThread { resume: Option<String> },
    CodexTurn,
    CodexInterrupt,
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
    models: Vec<ModelChoice>,
    model_efforts: HashMap<String, Vec<Choice>>,
    permissions: HashMap<String, PermissionEntry>,
    timing: Timing,
    /// Captured by the next `turn/start` request and moved into its pending RPC.
    turn_components: Option<TurnComponents>,
}

fn close_live(_l: &mut Live) {
    // The common close seam is kept for every future adapter. Codex has no
    // protocol-level close handshake: the caller retires/kills its owned tree.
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
        if let Some(actor) = live.as_mut() { actor.poll_input(&event_tx); }
        let writer_fault = live.as_ref().is_some_and(|l| match l {
            Live::Codex(c) => c.proc.stdin.fault.get().is_some(),
            Live::Headless(d) => d
                .proc
                .as_ref()
                .is_some_and(|proc| proc.stdin.fault.get().is_some()),
            // Grok handles bounded stdin write failures on its own turn.
            Live::Grok(_) => false,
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
                // A dsh stop is the turn's own process ending, so there is no
                // protocol deadline that could expire into StopUnknown.
                Live::Headless(_) | Live::Grok(_) => None,
            };
            if let Some(d) = deadline {
                if Instant::now() >= d {
                    let attempt_id = match l {
                        Live::Codex(c) => {
                            c.cancel_deadline = None;
                            c.current_attempt.clone().unwrap_or_default()
                        }
                        Live::Headless(d) => {
                            d.cancel_pending = false;
                            d.current_attempt.clone().unwrap_or_default()
                        }
                        Live::Grok(_) => unreachable!("only Codex sets a Stop deadline"),
                    };
                    let _ = event_tx.send(Event::StopUnknown { attempt_id });
                }
            }
        }

        let saturated = proto_n == DRAIN_BUDGET || diag_n == DRAIN_BUDGET;
        if let Some(actor)=live.as_mut() {
            let proc=match actor {Live::Codex(c)=>Some(&mut c.proc),Live::Headless(d)=>d.proc.as_mut(),Live::Grok(_)=>None};
            if let Some(proc)=proc {
                if proc.activity_checked.elapsed()>=Duration::from_millis(200){proc.observe_activity(&event_tx,false);}
            }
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
                    Command::Prepare{provider,cwd}=>(Command::Connect{provider,cwd,model:String::new(),effort:String::new(),resume:None,permission:None},true),
                    other=>(other,false),
                };

                if let Command::Connect {
                    provider,
                    cwd,
                    model,
                    effort,
                    resume,
                    permission,
                } = cmd
                {
                    if prepare_only && provider.eq_ignore_ascii_case("grok") {
                        let _ = event_tx.send(Event::Error("Grok CLI starts on explicit input; no prewarm actor".into()));
                        continue;
                    }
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
                        permission.as_deref(),
                        generation,
                        &home,
                        &proto_tx,
                        &diag_tx,
                        &dropped_readers,
                        &event_tx,
                        &mut diag,
                    ) {
                        Ok(mut l) => {
                            match &mut l {
                                Live::Codex(c)=>c.proc.prepare_only=prepare_only,
                                // A dsh connection has nothing to warm: the
                                // binding appears with the first ordinary turn.
                                Live::Headless(_) | Live::Grok(_)=>{}
                            }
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
    if let Some(actor) = live.as_mut() { actor.poll_input(event_tx); }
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
            if let Live::Grok(g) = l {
                g.fail_unknown("Поток Grok CLI повреждён или превысил лимит.", event_tx);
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
                Live::Headless(d) => d.proc.as_mut().and_then(|proc| proc.try_exit_code()),
                Live::Grok(g) => g.proc.as_mut().and_then(|proc| proc.try_exit_code()),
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
            if let Live::Grok(g) = l {
                g.on_exit(exit, event_tx);
                return;
            }
            if let Live::Headless(d) = l {
                // One turn's process ending is not the connection ending: the
                // binding is the native session, and the next ordinary turn
                // resumes it. Completion needs both the final event and this
                // observed exit; anything else is never success, and nothing
                // is replayed.
                if d.busy {
                    let final_outcome = d.final_outcome.take();
                    match (final_outcome, exit) {
                        (Some((status, detail)), Some(0)) => {
                            if d.pending_input.is_some() {
                                d.finish("unknown", format!("{} завершился до подтверждения передачи задачи", d.provider), event_tx);
                                return;
                            }
                            let attempt = d.current_attempt.clone().unwrap_or_default();
                            // ML.AI supplies a run ID. dsh supplies a session ID and
                            // terminal, but no separate per-turn native ID.
                            let _ = event_tx.send(Event::NativeTerminal {
                                attempt_id: attempt,
                                status: status.clone(),
                                native_turn_id: d.native_run.clone(),
                            });
                            d.finish(&status, detail, event_tx);
                        }
                        (Some((_, detail)), Some(code)) => d.finish(
                            "failed",
                            format!("{detail} ({}: exit {code})", d.provider),
                            event_tx,
                        ),
                        (Some((_, detail)), None) => d.finish(
                            "unknown",
                            format!("{detail} ({}: выход процесса не подтверждён, повтор отключён)", d.provider),
                            event_tx,
                        ),
                        (None, _) => d.finish(
                            "unknown",
                            format!("{} завершился без итогового события", d.provider),
                            event_tx,
                        ),
                    }
                }
                let _ = event_tx.send(Event::Status(format!("{} готов к следующему ходу", d.provider)));
                return;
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
    permission: Option<&str>,
    epoch: u64,
    home: &Path,
    proto_tx: &crate::queue::Sender<Wire>,
    diag_tx: &SyncSender<Wire>,
    dropped_readers: &Arc<AtomicU64>,
    event_tx: &crate::queue::Sender<Event>,
    diag: &mut DiagEmitter,
) -> Result<Live, String> {
    let p = provider.to_ascii_lowercase();
    if p == "grok" {
        return Grok::bind(grok_executable(), cwd, resume, epoch, proto_tx.clone(),
            diag_tx.clone(), dropped_readers.clone(), event_tx).map(Live::Grok);
    }
    let _ = event_tx.send(Event::Status(format!("Запуск {p}…")));
    // The ordinary dsh route is one official CLI launch per turn, so the
    // connection is the binding and nothing is spawned here. The first turn's
    // own session event supplies the native id every later turn resumes.
    if matches!(p.as_str(), "dsh" | "mlai") {
        // The ordinary host selects the direct read-only ceiling or the
        // switch's mapped origin grant. A missing or unknown preset refuses.
        let permission_mode = match (p.as_str(), permission) {
            ("mlai", _) => "ask",
            ("dsh", Some(preset @ ("workspace-write" | "read-only"))) => preset,
            (_, other) => {
                let reason = format!("dsh: нет подтверждённого режима прав ({other:?}); запуск отклонён");
                let _ = event_tx.send(Event::Error(reason.clone()));
                return Err(reason);
            }
        };
        let (program, profile) = provider_identity(&p);
        if program.is_empty() || !Path::new(&program).is_file() {
            let mut event = Diagnostic::new(&p, epoch);
            event.stage = DiagStage::Spawn;
            event.source = DiagSource::Spawn;
            event.set_kind(DiagKind::SpawnFailed);
            diag.emit(event_tx, event);
            return Err(format!("{p} CLI не найден: {program}"));
        }
        let _ = event_tx.send(Event::Binding {
            executable: program.clone(),
            profile: profile.clone(),
        });
        let _ = event_tx.send(Event::Prepared {
            provider: p.clone(),
            stage: "connected".into(),
        });
        return Ok(Live::Headless(Headless {
            cwd: cwd.to_string(),
            epoch,
            session_confirmed: false,
            pending_input: None,
            provider: if p == "mlai" { "mlai" } else { "dsh" },
            native_run: None,
            program,
            profile,
            permission_mode: permission_mode.into(),
            approval: "never".into(),
            session_id: resume,
            current_attempt: None,
            busy: false,
            cancel_pending: false,
            final_seen: false,
            final_outcome: None,
            text_open: false,
            text: String::new(),
            turns: 0,
            proc: None,
            dropped: dropped_readers.clone(),
            proto_tx: proto_tx.clone(),
            diag_tx: diag_tx.clone(),
        }));
    }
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
                "capabilities": {"experimentalApi":true}
            });
            send_codex_request(&mut c, "initialize", params, Pending::CodexInit)?;
            Ok(Live::Codex(c))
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

/// Two spellings of the same folder are the same folder. Native cwd evidence is
/// compared after canonicalisation, and case-insensitively when only strings
/// are available.
fn same_dir(a: &str, b: &str) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a.eq_ignore_ascii_case(b),
    }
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

/// The working directory a batch shell actually keeps. `canonicalize` yields a
/// verbatim `\\?\C:\…` path that cmd.exe drops, starting the turn in its own
/// folder; a UNC share cannot be a process working directory for the shell at
/// all, so it is a typed refusal instead of a turn run somewhere else.
fn shell_launch_cwd(cwd: &Path) -> Result<PathBuf, String> {
    #[cfg(windows)]
    {
        let text = cwd.to_string_lossy();
        if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
            return Err(format!(
                "dsh: сетевой путь \\\\{share} не удерживается оболочкой как рабочий каталог; запуск отклонён"
            ));
        }
        let plain = text.strip_prefix(r"\\?\").unwrap_or(&text);
        if plain.starts_with(r"\\") {
            return Err(format!(
                "dsh: сетевой путь {plain} не удерживается оболочкой как рабочий каталог; запуск отклонён"
            ));
        }
        if plain.as_bytes().get(1) != Some(&b':') {
            return Err(format!("dsh: {plain} не локальный диск; запуск отклонён"));
        }
        return Ok(PathBuf::from(plain));
    }
    #[cfg(not(windows))]
    {
        let _ = cwd;
        Err("dsh: запуск через оболочку поддерживается только в Windows".into())
    }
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
            (grok_executable(), grok_native::PROFILE.into())
        }
        "dsh" => (dsh_executable(), "headless".into()),
        "mlai" => (mlai::executable(), "ask".into()),
        _ => (String::new(), String::new()),
    }
}

/// Ordinary Grok connectivity can be refused before a prompt is admitted.
pub(crate) fn check_grok_binding(executable: &str, native_id: Option<&str>) -> Result<(), String> {
    grok_native::check_binding(executable, native_id)
}

/// Executable path and profile selector for this host lifetime. The profile
/// value is the selector string, never profile or auth contents.
pub(crate) fn fixed_chat_mode(provider: &str) -> Option<&'static str> {
    match provider {
        "grok" => Some(grok_native::MODE),
        "mlai" => Some(mlai::MODE),
        _ => None,
    }
}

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
    let mut cwd_path = std::fs::canonicalize(&cwd_path).map_err(|e| format!("native cwd: {e}"))?;
    // A batch `dsh.cmd` runs through cmd.exe, which silently drops a verbatim
    // `\\?\C:\…` working directory and starts in C:\Windows instead. The launch
    // therefore gets a verified plain drive spelling, and a share the shell
    // cannot hold is refused rather than run in the wrong folder.
    let batch_launcher = program.extension().and_then(|ext| ext.to_str()).is_some_and(|ext|
        ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"));
    if matches!(provider, "dsh" | "mlai") && batch_launcher {
        cwd_path = shell_launch_cwd(&cwd_path)?;
    }
    let mut spec = NativeProcessSpec::new(program, cwd_path);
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
    let strict_stdout = provider == "grok";
    thread::spawn(move || {
        pump_native_stdout(stdout, epoch, &stdout_tx, &stdout_diag, &stdout_dropped, strict_stdout);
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

#[cfg(test)]
fn pump_stdout<R: Read>(
    reader: R,
    epoch: u64,
    proto: &crate::queue::Sender<Wire>,
    diag: &SyncSender<Wire>,
    dropped: &AtomicU64,
) {
    pump_native_stdout(reader, epoch, proto, diag, dropped, false);
}

fn pump_native_stdout<R: Read>(
    mut reader: R,
    epoch: u64,
    proto: &crate::queue::Sender<Wire>,
    diag: &SyncSender<Wire>,
    dropped: &AtomicU64,
    strict: bool,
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
                if strict && (faults.invalid_json > 0 || faults.invalid_utf8 > 0) {
                    let _ = send_proto(proto, Wire::Rejected { epoch, bytes: faults.bytes });
                    return;
                }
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
    if strict && (faults.invalid_json > 0 || faults.invalid_utf8 > 0 || faults.read_error) {
        let _ = send_proto(proto, Wire::Rejected { epoch, bytes: faults.bytes });
    }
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
    if let Command::DelegationReceipt { rpc_id, native_thread_id, turn_id, recorded } = cmd {
        if let Live::Codex(c) = l {
            let current = c.thread_id.as_deref() == Some(&native_thread_id) && c.turn_id.as_deref() == Some(&turn_id);
            respond_to_proposal(c, rpc_id, recorded && current);
        }
        return;
    }
    if let Command::Bind{model,effort,resume}=cmd {
        match l {
            Live::Codex(c)=>{
                if !c.proc.prepare_only {let _=tx.send(Event::Error("actor already has a native binding".into()));return;}
                c.selected_model=model;c.selected_effort=effort;c.resume=resume;c.proc.prepare_only=false;
                if c.proc.prepared {begin_codex_session(c,tx);}
            }
            Live::Grok(_) => {
                let _ = tx.send(Event::Error("Grok CLI starts on explicit input".into()));
            }
            Live::Headless(d)=>{
                // A headless binding is created by the first ordinary turn's own
                // session event; there is nothing to prepare here.
                let _=tx.send(Event::Error(format!("{} привязывается первым обычным ходом", d.provider)));
            }
        }
        return;
    }
    if let Command::Retire{attempt_id}=cmd {
        let confirmed=match l {
            Live::Codex(c)=>c.proc.retire(),
            Live::Headless(d)=>d.proc.as_mut().map(|proc| proc.retire()).unwrap_or(true),
            Live::Grok(g)=>g.retire(),
        };
        let _=tx.send(Event::Retired{attempt_id,confirmed});
        return;
    }
    if let Command::SlashPrompt{attempt_id,..}=cmd {
        // The connected adapter advertises no slash-prompt route. The typed
        // refusal keeps the input out of the ordinary prompt path.
        turn_failed(tx,&attempt_id,"this native route has no advertised slash prompt path");
        return;
    }
    if let Live::Grok(g) = l {
        g.handle(cmd, e1_fence.as_ref().zip(e1_input.as_ref()), tx);
        return;
    }
    match (l, cmd) {
        (
            Live::Headless(d),
            Command::Prompt {
                attempt_id,
                text,
                model: _,
                effort: _,
                expected_mode: _,
            },
        ) => {
            if d.busy {
                let _ = tx.send(Event::Error(
                    "ход уже идёт; ввод сохранён, дождитесь завершения или нажмите Stop".into(),
                ));
                return;
            }
            d.current_attempt = Some(attempt_id.clone());
            d.busy = true;
            d.cancel_pending = false;
            match d.spawn_turn(&text) {
                Ok(()) => d.poll_input(tx, HEADLESS_INPUT_TIMEOUT),
                Err(SpawnFailure::Definite(error)) => {
                    // The process never existed, so this is a definite
                    // unwritten input: it stays in the composer and nothing is
                    // replayed automatically.
                    d.current_attempt = None;
                    d.busy = false;
                    turn_failed(tx, &attempt_id, error);
                }
                Err(SpawnFailure::Unknown(error)) => {
                    // The child exists and may hold a partial task: the turn
                    // ends as unknown and is never replayed automatically.
                    d.finish("unknown", error, tx);
                }
            }
        }
        (Live::Headless(d), Command::Cancel { attempt_id }) => {
            if d.current_attempt.as_deref() != Some(attempt_id.as_str()) {
                let _ = tx.send(Event::Notice(
                    "остановка относится к другому ходу; ничего не отправлено".into(),
                ));
                return;
            }
            d.cancel_pending = true;
            let outcome = if d.pending_input.is_some() { "unknown" } else { "cancelled" };
            d.finish(
                outcome,
                "остановлено пользователем; исход хода неизвестен".into(),
                tx,
            );
        }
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
        (Live::Codex(_), Command::SetMode { .. }) => {
            let _ = tx.send(Event::Error("codex mode change has no verified set_mode path; nothing was sent".into()));
        }
        _ => {}
    }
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
        Live::Grok(g) => g.fail_unknown("Транспорт Grok CLI прерван.", tx),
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
        Live::Headless(d) => {
            // The binding itself is untouched; only the open turn is closed as
            // uncertain, and its process is retired.
            let attempt = d.current_attempt.take().unwrap_or_default();
            d.busy = false;
            d.cancel_pending = false;
            d.final_seen = false;
            d.text_open = false;
            d.text.clear();
            let _ = tx.send(Event::TurnDone {
                attempt_id: attempt,
                status: "unknown".into(),
                detail: detail.into(),
            });
            if let Some(proc) = d.proc.as_mut() {
                proc.kill();
            }
        }
    }
}

fn handle_json(l: &mut Live, v: Value, tx: &crate::queue::Sender<Event>, diag: &mut DiagEmitter) {
    // dsh speaks its own record stream (`type`/`sessionId`), not JSON-RPC: it
    // has no `method` or `id`, so it must be dispatched before the Codex arms.
    if let Live::Headless(d) = l {
        d.on_json(v, tx, diag);
        return;
    }
    if let Live::Grok(g) = l {
        g.on_json(v, tx);
        return;
    }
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
        Pending::CodexThread { resume: Some(_) } => "thread/resume",
        Pending::CodexThread { resume: None } => "thread/start",
        Pending::CodexTurn => "turn/start",
        Pending::CodexInterrupt => "turn/interrupt",
    }
    .into()
}

fn pending_stage(p: &Pending) -> DiagStage {
    match p {
        Pending::CodexInit | Pending::CodexAccount => DiagStage::Handshake,
        Pending::CodexModels => DiagStage::Catalog,
        Pending::CodexThread { .. } => DiagStage::Session,
        Pending::CodexTurn | Pending::CodexInterrupt => DiagStage::Turn,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub enum CodexResumeFailure {
    RolloutMissing,
    Archived,
    ProviderUnavailable,
    Unconfirmed,
}

impl CodexResumeFailure {
    fn from_rpc(native_id: &str, err: &Value) -> Self {
        if safe_rpc_code(err) != Some(-32600) { return Self::Unconfirmed; }
        let message = err.get("message").and_then(Value::as_str).unwrap_or("");
        if uuid::Uuid::parse_str(native_id).is_ok()
            && message.strip_prefix("no rollout found for thread id ") == Some(native_id)
        {
            return Self::RolloutMissing;
        }
        if uuid::Uuid::parse_str(native_id).is_ok()
            && message == format!("session {native_id} is archived. Run `codex unarchive {native_id}` to unarchive it first.")
        {
            return Self::Archived;
        }
        let provider = message.strip_prefix("This chat uses model provider “")
            .and_then(|rest| rest.strip_suffix("”, which is no longer configured. Restore this provider’s configuration to continue."));
        if provider.is_some_and(|name| !name.is_empty() && name.len() <= 128
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))) {
            return Self::ProviderUnavailable;
        }
        Self::Unconfirmed
    }

    pub(crate) fn detail(self) -> &'static str {
        match self {
            Self::RolloutMissing => "В профиле Codex отсутствует файл этой беседы. Восстановите файл в исходном профиле или выберите новый контекст в этой вкладке.",
            Self::Archived => "Эта беседа находится в архиве Codex. Верните её из архива Codex, если хотите продолжить по тому же адресу.",
            Self::ProviderUnavailable => "Провайдер этой беседы отсутствует в конфигурации Codex. Восстановите его в исходном профиле и повторите подключение.",
            Self::Unconfirmed => "codex_resume_unconfirmed: Codex не подтвердил подключение. Проверьте исходный профиль и повторите подключение. Привязка сохранена.",
        }
    }
}

/// Arbitrary provider text stays out of the public diagnostic.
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
        // The ordinary dsh surface has no JSON-RPC request ids to answer.
        Live::Headless(_) | Live::Grok(_) => return,
    };
    let Some(PendingRequest { kind: pending, epoch, attempt, components }) = pending else {
        return;
    };
    let error = v.get("error");
    let active_attempt = match &*l {
        Live::Codex(c) => c.current_attempt.as_deref(),
        Live::Headless(d) => d.current_attempt.as_deref(),
        Live::Grok(_) => None,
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
            Pending::CodexInit => {
                let duration = match l {
                    Live::Codex(c) => c.proc.spawned_at.elapsed(),
                    Live::Headless(d) => d
                        .proc
                        .as_ref()
                        .map(|proc| proc.spawned_at.elapsed())
                        .unwrap_or_default(),
                    Live::Grok(_) => Duration::ZERO,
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
                let Live::Codex(c) = l else { return };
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
            Pending::CodexTurn => {
                let Live::Codex(c) = l else { return };
                let attempt = c.current_attempt.take().unwrap_or_default();
                let timing = c.timing.turn_at.take();
                emit_turn_timing(tx, diag, "codex", c.proc.epoch, timing,
                    Some(attempt.clone()), false);
                c.busy = false;
                c.turn_id = None;
                c.cancel_deadline = None;
                let _ = tx.send(Event::TurnDone { attempt_id:attempt, status:"unknown".into(), detail:format!("{safe_text}; possibly sent, no retry") });
            }
            Pending::CodexThread { resume: Some(native_id) } => {
                let reason = CodexResumeFailure::from_rpc(&native_id, err);
                let detail = reason.detail();
                let _ = tx.send(Event::CodexResumeFailed { native_id, reason });
                let _ = tx.send(Event::Disconnected(detail.into()));
            }
            Pending::CodexThread { resume: None } => {
                let _ = tx.send(Event::Disconnected(safe_text));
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
        (Live::Codex(c), Pending::CodexThread { resume }) => {
            let thread = result.get("thread").cloned().unwrap_or(Value::Null);
            let id = thread.get("id").and_then(|v| v.as_str()).unwrap_or("");
            if id.is_empty() || resume.as_deref().is_some_and(|expected| id != expected) {
                let _ = tx.send(Event::Disconnected("Codex не подтвердил запрошенный адрес беседы. Привязка сохранена.".into()));
                return;
            }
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
            c.thread_id = Some(id.to_string());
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
        _ => {}
    }
}

impl Codex {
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
                let method = if let Some(thread_id) = &resume {
                    params["threadId"] = json!(thread_id);
                    params["excludeTurns"] = json!(true);
                    // Codex persists dynamic tools at thread creation. Older rollouts
                    // accept a scoped MCP config on resume, without profile edits.
                    if let Ok(exe) = std::env::current_exe() {
                        params["config"][crate::proposal::MCP_CONFIG_KEY] = json!({
                            "command":exe,"args":["proposal-mcp"],"enabled":true,
                            "enabled_tools":[crate::proposal::MCP_TOOL]
                        });
                    }
                    "thread/resume"
                } else {
                    params["dynamicTools"] = json!([crate::proposal::dynamic_tool()]);
                    "thread/start"
                };
                if let Err(e) = send_codex_request(c, method, params, Pending::CodexThread { resume }) {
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

fn handle_notification(l: &mut Live, v: Value, tx: &crate::queue::Sender<Event>, diag: &mut DiagEmitter) {
    let method = v.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let params = v.get("params").cloned().unwrap_or(Value::Null);
    match l {
        Live::Codex(c) => handle_codex_notification(c, method, &params, tx, diag),
        // dsh streams line events, never JSON-RPC notifications.
        Live::Headless(_) | Live::Grok(_) => {}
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
        // Initial identity and scope are accepted only from our matched RPC response.
        if c.thread_id.is_none() { return; }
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
        "hook/started" | "hook/completed" => {
            if let Some((thread, turn, run)) = crate::codex_tool_hint::hook_run(&p) {
                let _ = tx.send(Event::CodexHookRun { thread, turn, run, started: method == "hook/started" });
            }
        }
        "item/completed" => {
            let item = p.get("item").cloned().unwrap_or(Value::Null);
            let id = item.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let typ = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if typ == "mcpToolCall" && crate::proposal::is_mcp_receipt(&item) {
                if let Some(call) = proposal_from_native(c, p["threadId"].as_str().unwrap_or(""),
                    p["turnId"].as_str().unwrap_or(""), id, &item["arguments"]) {
                    let _ = tx.send(Event::DelegationProposed { rpc_id:None, call });
                }
            }
            if let Some(fact) = crate::codex_tool_hint::native_failure(&p, &item,
                c.thread_id.as_deref().unwrap_or(""), c.turn_id.as_deref().unwrap_or(""), c.current_attempt.as_deref().unwrap_or("")) {
                let _ = tx.send(Event::CodexHookFailure(fact));
            }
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

fn emit_tool_activity(tx:&crate::queue::Sender<Event>,id:&str,pending:bool) {
    let id=(!id.is_empty()&&id.len()<=512).then(||id.to_string());
    let _=tx.send(Event::ToolActivity{id,pending});
}

fn respond_to_proposal(c: &mut Codex, rpc_id: Value, recorded: bool) {
    let text = if recorded { "Workbench recorded this proposal for the user. No worker has been started. End this turn and wait for the user's choice." }
        else { "Workbench could not record this proposal in the current project conversation. No work was issued." };
    let _ = c.proc.write(&codex_message(json!({"id":rpc_id,"result":{"success":recorded,"contentItems":[{"type":"inputText","text":text}]}})));
}

fn proposal_from_native(c: &Codex, thread: &str, turn: &str, call_id: &str, args: &Value) -> Option<crate::proposal::ProposalCall> {
    if !c.busy || thread.is_empty() || turn.is_empty() || c.thread_id.as_deref() != Some(thread)
        || c.turn_id.as_deref() != Some(turn) || call_id.is_empty() || call_id.len() > 256 { return None; }
    let (goal, criteria) = crate::proposal::arguments(args)?;
    Some(crate::proposal::ProposalCall {
        attempt_id:c.current_attempt.clone()?,thread_id:thread.into(),turn_id:turn.into(),
        call_id:call_id.into(),goal,criteria,
    })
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
        // dsh asks for permission through its own addressed lane, not JSON-RPC
        // server requests, so there is nothing to answer here.
        Live::Headless(_) | Live::Grok(_) => {}
        Live::Codex(c) => {
            if method == "item/tool/call" {
                let call = (params["tool"] == "fractal_delegate" && params["namespace"].is_null())
                    .then(|| proposal_from_native(c, params["threadId"].as_str()?, params["turnId"].as_str()?,
                        params["callId"].as_str()?, &params["arguments"])).flatten();
                if let Some(call) = call {
                    if tx.send(Event::DelegationProposed { rpc_id:Some(id.clone()), call }).is_ok() { return; }
                }
                respond_to_proposal(c, id, false);
                return;
            }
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
}

#[cfg(test)]
#[allow(irrefutable_let_patterns)]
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
        // Consumer boundary: only an update attributable to the bound native
        // thread and turn may start an assistant message or a delta.
        let (tx, rx) = event_channel();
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

    #[test]
    fn stale_native_response_cannot_overwrite_the_current_request() {
        let mut c = test_support::test_codex(unreachable_proc());
        c.proc.epoch = 8;
        c.thread_id = Some("thread".into());
        c.current_attempt = Some("current-attempt".into());
        c.busy = true;
        // A response captured for a previous connection epoch may still be in
        // the pending map. It must not change the current request's state.
        c.pending.insert(7, PendingRequest::capture(Pending::CodexTurn, 7, Some("stale-attempt".into())));
        c.next_id = 8;
        let mut live = Live::Codex(c);
        let (tx, rx) = event_channel();
        let mut diag = DiagEmitter::new();
        handle_response(&mut live, 7, json!({"id":7,"error":{"code":-1}}), &tx, &mut diag);
        let Live::Codex(c) = live else { unreachable!() };
        assert_eq!(c.current_attempt.as_deref(), Some("current-attempt"));
        assert!(c.busy);
        assert_eq!(c.next_id, 8);
        assert!(rx.try_recv().is_err());
        let event = diag.drain().into_iter().find(|event| event.source == DiagSource::Rpc).unwrap();
        assert_eq!(event.epoch, 7);
        assert!(event.history_only);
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
    fn codex_resume_classifies_only_the_native_answer_for_the_requested_id() {
        let id = "01234567-89ab-4cde-8123-456789abcdef";
        let failure = |code, message: &str| CodexResumeFailure::from_rpc(id, &json!({"code":code,"message":message}));
        assert_eq!(failure(-32600,&format!("no rollout found for thread id {id}")),CodexResumeFailure::RolloutMissing);
        for (code,message) in [(-32600,"no rollout found for thread id somebody-else"),(-32600,"no rollout found"),
            (-32600,"no rollout found for thread id 01234567-89ab-4cde-8123-456789abcdef additional text"),
            (-32600,"arbitrary provider error"),(-32601,&format!("no rollout found for thread id {id}"))] {
            assert_eq!(failure(code,message),CodexResumeFailure::Unconfirmed);
        }
        assert_eq!(failure(-32600,"This chat uses model provider “loopback”, which is no longer configured. Restore this provider’s configuration to continue."),CodexResumeFailure::ProviderUnavailable);
    }

    #[test]
    fn codex_resume_requires_its_own_rpc_identity_and_scope_before_ready() {
        let expected = "01234567-89ab-4cde-8123-456789abcdef";
        for returned in [expected, "unrelated-native-id"] {
            let home = test_home("resume-rpc-binding");
            let body = format!(r#"
import sys,json
r=json.loads(sys.stdin.readline())
assert r['method']=='thread/resume' and r['params']['threadId']=='{expected}'
assert r['params']['excludeTurns'] and r['params']['sandbox']=='workspace-write'
print(json.dumps({{'method':'thread/started','params':{{'thread':{{'id':'unrelated-notification'}}}}}}),flush=True)
print(json.dumps({{'id':r['id'],'result':{{'thread':{{'id':'{returned}'}},'cwd':r['params']['cwd'],'sandbox':{{'type':'readOnly'}}}}}}),flush=True)
"#);
            let mut peer = python_peer(&home, &body);
            peer.creation_flags(CREATE_NO_WINDOW);
            let (initial, _) = event_channel();
            let (events, _) = collect_until_closed(&home,peer,6,|c| {
                c.cwd=home.to_string_lossy().into_owned();
                c.resume=Some(expected.into());
                begin_codex_session(c,&initial);
            });
            let ready: Vec<_> = events.iter().filter_map(|e| if let Event::SessionReady{native_id}=e {Some(native_id.as_str())} else {None}).collect();
            if returned == expected { assert_eq!(ready, [expected]); } else { assert!(ready.is_empty()); }
            assert!(!events.iter().any(|e| matches!(e,Event::TurnStarted{..}|Event::AssistantStart{..})));
            std::fs::remove_dir_all(home).unwrap();
        }
    }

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
    fn late_turn_rpc_after_a_new_attempt_keeps_its_send_attempt() {
        let mut c = test_support::test_codex(unreachable_proc());
        c.proc.epoch = 8;
        c.thread_id = Some("thread".into());
        c.current_attempt = Some("new-attempt".into());
        c.next_id = 8;
        c.pending.insert(1, PendingRequest::capture(Pending::CodexTurn, 8, Some("old-attempt".into())));
        let mut live = Live::Codex(c);
        let (tx, rx) = event_channel();
        let mut diag = DiagEmitter::new();
        handle_response(&mut live, 1, json!({"id":1,"error":{
            "code":-32603,"message":"SECRET_OLD_TURN"}}), &tx, &mut diag);
        let event = diag.drain().into_iter().find(|event| event.source == DiagSource::Rpc).unwrap();
        assert_eq!(event.epoch, 8);
        assert_eq!(event.attempt.as_deref(), Some("old-attempt"),
            "old RPC was attributed to the newer attempt");
        assert!(event.history_only);
        assert!(rx.try_iter().all(|event| !matches!(event, Event::Error(_))));
        let Live::Codex(c) = &live else { unreachable!() };
        assert_eq!(c.current_attempt.as_deref(), Some("new-attempt"),
            "retired failure ended a new attempt");
    }

    #[test]
    fn retired_turn_success_does_not_advance_a_new_attempt() {
        let mut c = test_support::test_codex(unreachable_proc());
        c.proc.epoch = 8;
        c.thread_id = Some("thread".into());
        c.current_attempt = Some("new-attempt".into());
        c.next_id = 8;
        c.pending.insert(1, PendingRequest::capture(Pending::CodexTurn, 8, Some("old-attempt".into())));
        c.pending.insert(2, PendingRequest::capture(Pending::CodexTurn, 8, Some("new-attempt".into())));
        let mut live = Live::Codex(c);
        let (tx, rx) = event_channel();
        let mut diag = DiagEmitter::new();
        handle_response(&mut live, 1, json!({"id":1,"result":{"turn":{"id":"old-turn"}}}), &tx, &mut diag);
        let Live::Codex(c) = &live else { unreachable!() };
        assert_eq!(c.next_id, 8, "retired success dispatched a new native request");
        assert_eq!(c.current_attempt.as_deref(), Some("new-attempt"));
        assert_eq!(c.turn_id, None);
        assert!(!c.busy);
        assert!(c.pending.contains_key(&2), "current request lost its response owner");
        assert!(!rx.try_iter().any(|event| matches!(event, Event::TurnStarted{..}|Event::TurnAccepted{..})));
    }

    #[test]
    fn turn_error_without_a_proven_origin_stays_history() {
        let mut c = test_support::test_codex(unreachable_proc());
        c.proc.epoch = 8;
        c.thread_id = Some("thread".into());
        c.current_attempt = Some("active-attempt".into());
        c.busy = true;
        // A turn-stage error arrived without the exact attempt that would prove
        // it belongs to the open turn. It is history, not the current cause.
        c.pending.insert(1, PendingRequest::capture(Pending::CodexTurn, 8, None));
        let mut live = Live::Codex(c);
        let (tx, rx) = event_channel();
        let mut diag = DiagEmitter::new();
        handle_response(&mut live, 1, json!({"id":1,"error":{
            "code":-32603,"message":"SECRET_UNPROVEN"}}), &tx, &mut diag);
        let event = diag.drain().into_iter().find(|event| event.source == DiagSource::Rpc)
            .expect("history fact");
        assert_eq!(event.epoch, 8);
        assert!(event.attempt.is_none());
        assert!(event.history_only, "unproven RPC origin became a current connection cause");
        assert!(!event.summary().contains("SECRET_UNPROVEN"));
        assert!(rx.try_iter().all(|event| !matches!(event, Event::Error(_))));
        let Live::Codex(c) = &live else { unreachable!() };
        assert_eq!(c.current_attempt.as_deref(), Some("active-attempt"));
        assert!(c.busy);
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
            let result = proc.write(&json!({"jsonrpc":"2.0","id":1,"method":"fixture/prompt",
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

    #[test]
    fn grok_binding_rejects_missing_image_and_non_uuid_address() {
        assert!(check_grok_binding("", None).unwrap_err().contains("grok.exe"));
        let exe = std::env::current_exe().unwrap();
        let exe = exe.to_str().unwrap();
        assert!(check_grok_binding(exe, Some("same title")).unwrap_err().contains("UUID"));
        assert!(check_grok_binding(exe, Some("e44457f6-b512-4ce8-994c-0230f357c7d9")).is_ok());
    }

    /// A real official-shaped peer process: it takes the task on stdin, reports
    /// its own native session, emits one final and exits 0. Completion must
    /// come from that observed final+exit, and the terminal fact must name this
    /// turn's own attempt with no synthesized native turn id.
    #[test]
    fn dsh_real_process_final_and_exit_emit_native_terminal_for_the_same_attempt() {
        let home = tempfile::tempdir().unwrap();
        let work = home.path().to_string_lossy().to_string();
        let script = home.path().join("dsh-peer.cmd");
        // The peer reports the folder the shell actually received, so a launch
        // that silently lands in C:\Windows fails this test instead of passing.
        let mut body = String::from("@echo off\r\nmore >nul\r\n");
        for line in [
            r#"{"type":"session","sessionId":"native-real-1","cwd":"%CD:\=/%"}"#.to_string(),
            r#"{"type":"final","sessionId":"native-real-1","reason":{"kind":"completed"},"text":"done"}"#.to_string(),
        ] {
            body.push_str(&format!("echo {line}\r\n"));
        }
        body.push_str("exit /b 0\r\n");
        std::fs::write(&script, body).unwrap();

        let (proto_tx, proto_rx) = wire_channel();
        let (diag_tx, diag_rx) = mpsc::sync_channel::<Wire>(DIAG_WIRE_CAPACITY);
        let (event_tx, event_rx) = event_channel();
        let mut dsh = Headless {
            provider: "dsh",
            native_run: None,
            cwd: work.clone(),
            epoch: 1,
            session_confirmed: false,
            pending_input: None,
            program: script.to_string_lossy().to_string(),
            profile: "headless".into(),
            permission_mode: "workspace-write".into(),
            approval: "never".into(),
            session_id: None,
            current_attempt: None,
            busy: false,
            cancel_pending: false,
            final_seen: false,
            final_outcome: None,
            text_open: false,
            text: String::new(),
            turns: 0,
            proc: None,
            dropped: Arc::new(AtomicU64::new(0)),
            proto_tx: proto_tx.clone(),
            diag_tx: diag_tx.clone(),
        };
        let mut live = Some(Live::Headless(dsh));
        let mut diag = DiagEmitter::new();
        // The ordinary route: a plain GUI send, exactly as the composer issues.
        handle_command(live.as_mut().unwrap(), Command::Prompt {
            attempt_id: "attempt-real".into(),
            text: "задача".into(),
            model: String::new(),
            effort: String::new(),
            expected_mode: String::new(),
        }, &event_tx, &mut diag);
        let deadline = Instant::now() + Duration::from_secs(15);
        // Closed keeps the retained binding alive, so the pump ends on the
        // observed terminal fact, not on channel disconnection.
        let mut terminal_seen = false;
        loop {
            assert!(Instant::now() < deadline, "dsh peer did not close its pipes");
            while let Ok(wire) = diag_rx.try_recv() {
                handle_wire(&mut live, wire, &mut diag, &event_tx);
            }
            match proto_rx.recv_timeout(Duration::from_millis(50)) {
                Ok(wire) => handle_wire(&mut live, wire, &mut diag, &event_tx),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            if let Some(Live::Headless(d)) = &live {
                if !d.busy && d.proc.is_none() {
                    terminal_seen = true;
                }
            }
            if terminal_seen { break; }
        }
        // The exit status may land on the diagnostic channel just after the
        // terminal fact; give it one bounded drain before asserting.
        let drain_deadline = Instant::now() + Duration::from_millis(300);
        while Instant::now() < drain_deadline {
            match diag_rx.try_recv() {
                Ok(wire) => handle_wire(&mut live, wire, &mut diag, &event_tx),
                Err(_) => break,
            }
        }
        drop(event_tx);
        let events: Vec<_> = event_rx.try_iter().collect();
        let diagnostics: Vec<_> = diag.drain();
        let Some(Live::Headless(d)) = live else { panic!("the dsh binding did not survive the turn") };
        assert!(d.proc.is_none(), "the finished process is retired");
        assert_eq!(d.session_id.as_deref(), Some("native-real-1"), "the id is the CLI's own evidence");
        assert!(events.iter().any(|event| matches!(event, Event::TaskWritten { attempt_id } if attempt_id == "attempt-real")),
            "the write receipt names this very attempt: {events:?}");
        assert!(events.iter().all(|event| !matches!(event, Event::TurnStarted { .. })),
            "no native turn id is invented before the CLI reports one: {events:?}");
        assert!(events.iter().any(|event| matches!(event, Event::SessionReady { native_id } if native_id == "native-real-1")),
            "the native id came from the session event: {events:?}");
        let terminals: Vec<_> = events.iter().filter_map(|event| match event {
            Event::NativeTerminal { attempt_id, status, native_turn_id } => Some((attempt_id.clone(), status.clone(), native_turn_id.clone())),
            _ => None,
        }).collect();
        assert_eq!(terminals, vec![("attempt-real".to_string(), "completed".to_string(), None)],
            "one terminal fact for this very attempt, with no invented native turn id");
        assert!(events.iter().any(|event| matches!(event, Event::TurnDone { attempt_id, status, .. } if attempt_id == "attempt-real" && status == "completed")),
            "{events:?}");
        assert!(events.iter().any(|event| matches!(event, Event::AssistantDone { id, text } if id == "attempt-real" && text == "done")),
            "{events:?}");
        assert!(diagnostics.iter().any(|diagnostic| diagnostic.source == DiagSource::Exit && diagnostic.code == Some(0)),
            "the process exit was actually observed: {diagnostics:?}");
        let _ = std::fs::remove_dir_all(home);
    }

    /// A resumed turn re-opens the id it was launched with. That matching
    /// record is this attempt's acceptance evidence, published once per launch,
    /// while the binding id stays exactly what the CLI reported earlier.
    #[test]
    fn dsh_resumed_turn_publishes_its_matching_session_evidence_once() {
        let cwd = std::env::current_dir().unwrap().to_string_lossy().to_string();
        let (proto_tx, _proto_rx) = wire_channel();
        let (diag_tx, _diag_rx) = mpsc::sync_channel::<Wire>(DIAG_WIRE_CAPACITY);
        let (event_tx, event_rx) = event_channel();
        let mut dsh = Headless {
            provider: "dsh",
            native_run: None,
            cwd: cwd.clone(),
            epoch: 1,
            session_confirmed: false,
            pending_input: None,
            program: "unused".into(),
            profile: "headless".into(),
            permission_mode: "read-only".into(),
            approval: "never".into(),
            session_id: Some("native-resumed-1".into()),
            current_attempt: Some("attempt-resumed".into()),
            busy: true,
            cancel_pending: false,
            final_seen: false,
            final_outcome: None,
            text_open: false,
            text: String::new(),
            turns: 0,
            proc: None,
            dropped: Arc::new(AtomicU64::new(0)),
            proto_tx,
            diag_tx,
        };
        let mut diag = DiagEmitter::new();
        let record = serde_json::json!({
            "type": "session", "sessionId": "native-resumed-1", "cwd": cwd.replace('\\', "/")
        });
        dsh.on_json(record.clone(), &event_tx, &mut diag);
        dsh.on_json(record, &event_tx, &mut diag);
        let events: Vec<_> = event_rx.try_iter().collect();
        assert_eq!(events.iter().filter(|event| matches!(event, Event::SessionReady { native_id } if native_id == "native-resumed-1")).count(), 1,
            "the matching record confirms the resumed attempt exactly once: {events:?}");
        assert!(events.iter().all(|event| !matches!(event, Event::NativeTerminal { .. })),
            "session evidence is not a terminal fact: {events:?}");
        assert_eq!(dsh.session_id.as_deref(), Some("native-resumed-1"), "the binding id is unchanged");
    }

    /// A stdin timeout after the child exists may have delivered part of the
    /// task. That is unknown delivery: one `TurnDone` unknown for this attempt,
    /// no written receipt and no replay of the input.
    #[test]
    fn dsh_stdin_timeout_is_unknown_delivery_and_is_not_replayed() {
        let home = test_home("dsh-stalled-stdin");
        let work = home.to_string_lossy().to_string();
        let script = home.join("dsh-stall.cmd");
        // The frame is admitted and larger than a pipe buffer; the child never reads it.
        std::fs::write(&script, "@echo off\r\nping -n 8 127.0.0.1 >nul\r\nexit /b 0\r\n").unwrap();
        let (proto_tx, _proto_rx) = wire_channel();
        let (diag_tx, _diag_rx) = mpsc::sync_channel::<Wire>(DIAG_WIRE_CAPACITY);
        let (event_tx, event_rx) = event_channel();
        let dsh = Headless {
            provider: "dsh",
            native_run: None,
            cwd: work,
            epoch: 1,
            session_confirmed: false,
            pending_input: None,
            program: script.to_string_lossy().to_string(),
            profile: "headless".into(),
            permission_mode: "workspace-write".into(),
            approval: "never".into(),
            session_id: None,
            current_attempt: None,
            busy: false,
            cancel_pending: false,
            final_seen: false,
            final_outcome: None,
            text_open: false,
            text: String::new(),
            turns: 0,
            proc: None,
            dropped: Arc::new(AtomicU64::new(0)),
            proto_tx,
            diag_tx,
        };
        let mut live = Live::Headless(dsh);
        let mut diag = DiagEmitter::new();
        handle_command(&mut live, Command::Prompt {
            attempt_id: "attempt-stall".into(),
            text: "x".repeat(64 * 1024),
            model: String::new(),
            effort: String::new(),
            expected_mode: String::new(),
        }, &event_tx, &mut diag);
        let Live::Headless(turn) = &mut live else { unreachable!() };
        assert!(turn.pending_input.is_some(), "the cold write has not completed; the actor is available for Stop");
        turn.poll_input(&event_tx, Duration::ZERO);
        turn.poll_input(&event_tx, Duration::ZERO);
        drop(event_tx);
        let events: Vec<_> = event_rx.try_iter().collect();
        assert!(events.iter().all(|event| !matches!(event, Event::TaskWritten { .. } | Event::TurnStarted { .. })),
            "a timed-out frame is never a written or started receipt: {events:?}");
        let done: Vec<_> = events.iter().filter_map(|event| match event {
            Event::TurnDone { attempt_id, status, .. } => Some((attempt_id.clone(), status.clone())),
            _ => None,
        }).collect();
        assert_eq!(done, vec![("attempt-stall".to_string(), "unknown".to_string())],
            "the turn ends unknown once and is not replayed: {events:?}");
        assert!(events.iter().all(|event| !matches!(event, Event::AssistantStart { .. } | Event::NativeTerminal { .. })),
            "nothing claims a native turn: {events:?}");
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
