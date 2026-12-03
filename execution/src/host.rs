//! Demand-started single execution host.
//!
//! One serial reactor owns state.json (version3), the native session map, the
//! memory consumer, and command admission. Native adapters and the coordinated
//! work coordinator run behind typed channels; no reader/writer thread mutates
//! authority state or the store. The IPC door is bounded and never on the native
//! pump path.

#[path = "host_proposals.rs"]
mod proposals;
#[path = "host_archive.rs"]
mod archive;

use crate::admission::{self, ScopeKind, WriteScope};
use crate::backend::{Backend, Command as NativeCommand, Event as NativeEvent, InputIdentity, PermissionRequest, TurnComponents};
#[cfg(windows)]
use crate::managed_terminal::{ManagedTerminal, PtySpec};
use crate::diagnostics::DiagBatch;
use crate::handoff::{
    E1Admission, E1Context, E1Memory, E1NativeBinding, E1Packet, E1RuleChange, E1RuleCommand,
    E1RuleReceipt, E1Scope, E1TurnIdentity, MemoryHooks, NormalizedEvent, ToolRecord, TurnContext,
    TurnOutcome,
};
use crate::ipc::{self, ServerHandle, ServerIncoming};
#[cfg(windows)]
use crate::native_bridge::{
    AdmitDecision as BridgeAdmitDecision, BridgeEvent as NativeBridgeEvent, BridgeHandle,
    BridgeLease, LeaseOwner as BridgeLeaseOwner, PermissionOwner as BridgePermissionOwner,
    StartArgs as BridgeStartArgs,
};
use crate::memory::AutomaticMemory;
use crate::model::{
    new_id, now_ms, AppState, ChatMessage, CommandReceipt,
    ReceiptRecord, SentTurn, Session, WorkFactRecord, WorkRecord, MODE_ADDRESSED_RETURN_V1, MODE_CODEX_DSH_PRIVATE_V1,
    STATE_VERSION,
};
use crate::presentation::{self, AttachmentRef, ChatSendResult, ConfigView, DraftAck, NativeCommand as SlashCommand, RuntimeView, SafeCause, TimingView};
use crate::protocol::{
    bounded_snapshot_state, CatalogView, CommandEnvelope, PermissionView, ProviderStatus, Snapshot,
    WireReply, OP_ACTIVITY_PAGE, OP_ATTACHMENT_PREPARE, OP_ATTACHMENT_REMOVE, OP_CHAT_CONFIG,
    OP_CHAT_NATIVE, OP_CHAT_PERMISSION, OP_CHAT_SEND, OP_CHAT_STOP, OP_DRAFT_SET, OP_HISTORY,
    OP_MEMORY_RULE, OP_MEMORY_STATE, OP_PROJECT_CREATE, OP_PROJECT_ENSURE, OP_PROJECT_LIST, OP_PROVIDER_STATUS, OP_SESSION_CLOSE,
    OP_SESSION_CONTINUE, OP_SESSION_CREATE, OP_SESSION_INSPECT, OP_SESSION_LIST,
    OP_SESSION_PREPARE, OP_SESSION_SELECT, OP_SESSION_SWITCH_PROVIDER, OP_SESSION_RESTART_NATIVE, OP_SHUTDOWN, OP_SNAPSHOT, OP_TERMINAL_LEASE,
    OP_TERMINAL_OPEN, OP_TERMINAL_ATTACH, OP_TERMINAL_SNAPSHOT, OP_TERMINAL_WRITE, OP_TERMINAL_RESIZE, OP_TERMINAL_CLOSE,
    OP_TERMINAL_BACKGROUND, OP_TERMINAL_TERMINATE, OP_WINDOW_CLOSE,
    OP_VIEWER_SAVE, OP_WORK_INSPECT, OP_WORK_READ,
    OP_WORK_REVOKE, OP_WORK_START, OP_WORK_STATUS, OP_WORK_STOP, PROTOCOL,
};
use crate::store;
use crate::work::{self, Bridge, BridgeCommand, BridgeEvent, GeneralWorkRequest, ReturnPermit};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PROMPT_LIMIT_CHARS: usize = 120_000;
const GOAL_LIMIT_BYTES: usize = 16 * 1024;
const WORK_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const WORK_POLL_INTERVAL: Duration = Duration::from_millis(200);
const SAVE_INTERVAL: Duration = Duration::from_millis(500);
const IDLE_GRACE: Duration = Duration::from_secs(20);
const CLOSING_GRACE: Duration = Duration::from_secs(5);
const ACTOR_IDLE_TTL: Duration = Duration::from_secs(45);
const MAX_ORDINARY_ACTORS: usize = 4;
const MAX_RECEIPTS: usize = 500;
const MAX_TIMINGS: usize = 16;

#[derive(Clone)]
struct QueuedPrompt {
    admitted_at: Instant,
    attempt_id: String,
    original: String,
    requested_model: String,
    requested_effort: String,
    requested_mode: String,
    config_revision: u64,
    ctx: TurnContext,
    instructions: crate::instructions::InstructionSnapshot,
    attachment_block: String,
    attachment_ids: Vec<(String, u64, String)>,
    native_command: bool,
    draft_cleared: bool,
    draft_revision_after: u64,
    /// E1 identity, context and the already prepared (not yet admitted) memo.
    /// The final admission runs immediately before the native write; a packet
    /// that is not admitted is dropped whole and ordinary text still goes.
    e1: Option<E1Envelope>,
}

#[derive(Clone)]
struct E1Envelope {
    identity: E1TurnIdentity,
    context: E1Context,
    packet: Option<E1Packet>,
}

#[derive(Clone)]
struct E1Delivery {
    attempt_id: String,
    context: E1Context,
    packet: E1Packet,
}

#[derive(Clone)]
struct E1Mark {
    attempt_id: String,
    context: E1Context,
    mark: fractal_mem::E1WithdrawalMark,
}

#[cfg(test)]
pub(crate) trait E1WithdrawalHooks {
    fn e1_confirm_delivery(
        &mut self,
        context: &E1Context,
        confirm: &fractal_mem::E1DeliveryConfirm,
    ) -> Result<(), String>;
    fn e1_withdrawal_mark(
        &mut self,
        context: &E1Context,
        repeat_basis: Option<&str>,
    ) -> Result<Option<fractal_mem::E1WithdrawalMark>, String>;
    fn e1_stage_mark(
        &mut self,
        context: &E1Context,
        mark: &fractal_mem::E1WithdrawalMark,
    ) -> Result<(), String>;
    fn e1_release_unwritten_mark(
        &mut self,
        context: &E1Context,
        mark: &fractal_mem::E1WithdrawalMark,
    ) -> Result<(), String>;
    fn e1_confirm_mark(
        &mut self,
        context: &E1Context,
        mark: &fractal_mem::E1WithdrawalMark,
    ) -> Result<(), String>;
}

#[cfg(test)]
pub(crate) trait E1CandidateHooks {
    fn e1_rule_candidates(
        &mut self,
        context: &E1Context,
        content: Option<&str>,
    ) -> Result<fractal_mem::E1RuleCandidates, String>;
}

struct TurnState {
    codex_hook_failures: Vec<crate::codex_tool_hint::CompletedFailure>,
    attempt_id: Option<String>,
    pending_attempt: Option<String>,
    ctx: Option<TurnContext>,
    confirmed: bool,
    assistant: String,
    assistant_id: Option<String>,
    writer_thread: Option<String>,
    writer_components: Option<TurnComponents>,
    tools: Vec<ToolRecord>,
    started_at: Option<Instant>,
    last_status: String,
    last_detail: String,
    native_command: bool,
    draft_cleared: bool,
    draft_revision_after: u64,
}

impl Default for TurnState {
    fn default() -> Self {
        Self {
            codex_hook_failures: Vec::new(),
            attempt_id: None,
            pending_attempt: None,
            ctx: None,
            confirmed: false,
            assistant: String::new(),
            assistant_id: None,
            writer_thread: None,
            writer_components: None,
            tools: Vec::new(),
            started_at: None,
            last_status: String::new(),
            last_detail: String::new(),
            native_command: false,
            draft_cleared: false,
            draft_revision_after: 0,
        }
    }
}

#[cfg(windows)]
#[derive(Clone)]
struct EphemeralTerminalReceipt {
    op: String,
    target_hash: String,
    payload_hash: String,
    result: serde_json::Value,
    terminal_id: String,
    renderer_token: String,
    input_generation: u64,
    renderer_owner: Option<(String, u64)>,
    closed: bool,
}

#[cfg(windows)]
struct HostedTerminal {
    terminal_id: String,
    terminal: ManagedTerminal,
    renderer_token: String,
    renderer_owner: Option<(String, u64)>,
    revision: u64,
    initial_input: Option<Vec<u8>>,
    initial_sent: bool,
    alive: bool,
}

#[cfg(windows)]
#[derive(Clone)]
struct TerminalCloseHandback {
    terminal_id: String,
    renderer_token: String,
    owner_client_id: String,
    owner_generation: u64,
    epoch: u64,
    input_generation: u64,
    endpoint: String,
    thread_id: String,
    result: serde_json::Value,
}

struct LiveSession {
    native_user_started: bool,
    owned_active: Option<u32>,
    owned_baseline: Option<u32>,
    pending_tools: HashSet<String>,
    opaque_tools: bool,
    cleanup_pending: bool,
    cleanup_requested: bool,
    cleanup_attempt: Option<String>,
    scope_expanded: bool,
    backend: Option<Backend>,
    events: Option<crate::queue::Receiver<NativeEvent>>,
    connected: bool,
    connection_epoch: u64,
    native_epoch: u64,
    backend_started: bool,
    native_restart_pending: bool,
    catalog: CatalogView,
    queued: Option<QueuedPrompt>,
    turn: TurnState,
    permissions: VecDeque<PermissionRequest>,
    permission_replies: HashSet<String>,
    context_used: u64,
    context_size: u64,
    capabilities: serde_json::Value,
    status: String,
    diagnostic: Option<crate::diagnostics::Diagnostic>,
    last_attempt: Option<String>,
    diagnostics_lost: u64,
    memory: AutomaticMemory,
    /// Test-only E1 seam override. Production uses the host's real
    /// `AutomaticMemory` (memory.rs) through the same trait.
    e1_fixture: Option<Box<dyn E1Memory>>,
    /// Exact admitted packet awaiting the successful turn/start response.
    e1_delivery: Option<E1Delivery>,
    /// Exact withdrawal mark written with the current attempt, awaiting the
    /// successful turn/start response. Kept while the outcome is unknown so a
    /// later ordinary send cannot duplicate the same mark.
    e1_mark: Option<E1Mark>,
    /// Test-only hooks for the concrete AutomaticMemory methods that are not
    /// part of the published E1Memory trait.
    #[cfg(test)]
    e1_withdrawal_fixture: Option<Box<dyn E1WithdrawalHooks>>,
    #[cfg(test)]
    e1_candidate_fixture: Option<Box<dyn E1CandidateHooks>>,
    /// Shared with the native actor: the final admission is re-checked there at
    /// the actual `turn/start` serialization.
    e1_fence: crate::backend::E1Fence,
    /// Host-issued generation of the client whose accepted input owns this
    /// logical session.
    e1_client_generation: u64,
    /// IPC handshake generation that owns the current input generation. It is
    /// separate so a GUI disconnect can still invalidate a memo after the host
    /// issued a new input generation on handback.
    e1_owner_client_generation: u64,
    /// Actual GUI owner incarnation for this session. A second connected
    /// client cannot inherit it merely by being registered.
    gui_owner_client_id: String,
    gui_owner_generation: u64,
    seen_context_compactions: HashSet<String>,
    binding_cwd: String,
    binding_policy: String,
    binding_provider: String,
    binding_executable: String,
    binding_profile: String,
    binding_native: String,

    /// Auth observation from this exact session/actor instance. Cleared when
    /// the backend is dropped; a global last-known cache is separate.
    provider_auth: Option<ProviderAuthObservation>,
    /// Private app-server endpoint reported by the socket transport; the next
    /// native-TUI pass uses it to attach `codex resume --remote`.
    socket_endpoint: String,
    /// Native TUI bridge for this session. It listens on its own private
    /// endpoint and forwards ordinary native RPC to the same app-server.
    #[cfg(windows)]
    bridge: Option<BridgeHandle>,
    #[cfg(windows)]
    bridge_events: Option<crate::queue::Receiver<NativeBridgeEvent>>,
    #[cfg(windows)]
    bridge_lease: BridgeLease,
    #[cfg(windows)]
    bridge_endpoint: String,
    #[cfg(windows)]
    bridge_active: bool,
    #[cfg(windows)]
    bridge_peer_generation: u64,
    #[cfg(windows)]
    bridge_connection_seq: u64,
    #[cfg(windows)]
    resume_threads: Arc<Mutex<HashSet<String>>>,
    #[cfg(windows)]
    hosted: Option<HostedTerminal>,
    #[cfg(windows)]
    hosted_background: bool,
    #[cfg(windows)]
    hosted_recovery_deadline: Option<Instant>,
    #[cfg(windows)]
    close_handback: Option<TerminalCloseHandback>,
    #[cfg(windows)]
    input_generation: u64,
    /// GUI-visible bridge approvals: permission id -> (bridge key, native method).
    #[cfg(windows)]
    bridge_permissions: HashMap<String, (String, String)>,
    /// "gui" or "terminal": only the current lease owner may submit ordinary
    /// input.
    input_lease: String,
    scope_kind: ScopeKind,
    scope_confirmed: bool,
    scope_reason: String,
    effective_model: String,
    effective_effort: String,
    effective_mode: String,
    config_pending: bool,
    mode_route: String,
    mode_pending: bool,
    modes: Vec<presentation::CapabilityView>,
    instruction_attempt: Option<String>,
    idle_since: Option<Instant>,
    phase: String,
    timings: Vec<TimingView>,
    instructions: Vec<crate::presentation::InstructionDelivery>,
    spawn_started: Option<Instant>,
    commands: Vec<SlashCommand>,
    commands_status: String,
}

impl LiveSession {
    fn e1_rule(&mut self, command: &E1RuleCommand) -> Result<E1RuleReceipt, String> {
        match self.e1_fixture.as_mut() {
            Some(fixture) => fixture.e1_rule(command),
            None => self.memory.e1_rule(command),
        }
    }

    fn e1_prepare(&mut self, context: &E1Context) -> Option<E1Packet> {
        match self.e1_fixture.as_mut() {
            Some(fixture) => fixture.e1_prepare(context),
            None => self.memory.e1_prepare(context),
        }
    }

    fn e1_admit(&mut self, context: &E1Context, packet: &E1Packet) -> Result<(), String> {
        match self.e1_fixture.as_mut() {
            Some(fixture) => fixture.e1_admit(context, packet),
            None => self.memory.e1_admit(context, packet),
        }
    }

    fn e1_confirm_delivery(
        &mut self,
        context: &E1Context,
        confirm: &fractal_mem::E1DeliveryConfirm,
    ) -> Result<(), String> {
        #[cfg(test)]
        if let Some(fixture) = self.e1_withdrawal_fixture.as_mut() {
            return fixture.e1_confirm_delivery(context, confirm);
        }
        self.memory.e1_confirm_delivery(context, confirm)
    }

    fn e1_rule_candidates(
        &mut self,
        context: &E1Context,
        content: Option<&str>,
    ) -> Result<fractal_mem::E1RuleCandidates, String> {
        #[cfg(test)]
        if let Some(fixture) = self.e1_candidate_fixture.as_mut() {
            return fixture.e1_rule_candidates(context, content);
        }
        self.memory.e1_rule_candidates(context, content)
    }

    fn e1_withdrawal_mark(
        &mut self,
        context: &E1Context,
        repeat_basis: Option<&str>,
    ) -> Result<Option<fractal_mem::E1WithdrawalMark>, String> {
        #[cfg(test)]
        if let Some(fixture) = self.e1_withdrawal_fixture.as_mut() {
            return fixture.e1_withdrawal_mark(context, repeat_basis);
        }
        self.memory.e1_withdrawal_mark(context, repeat_basis)
    }

    fn e1_stage_mark(
        &mut self,
        context: &E1Context,
        mark: &fractal_mem::E1WithdrawalMark,
    ) -> Result<(), String> {
        #[cfg(test)]
        if let Some(fixture) = self.e1_withdrawal_fixture.as_mut() {
            return fixture.e1_stage_mark(context, mark);
        }
        self.memory.e1_stage_mark(context, mark)
    }

    fn e1_release_unwritten_mark(
        &mut self,
        context: &E1Context,
        mark: &fractal_mem::E1WithdrawalMark,
    ) -> Result<(), String> {
        #[cfg(test)]
        if let Some(fixture) = self.e1_withdrawal_fixture.as_mut() {
            return fixture.e1_release_unwritten_mark(context, mark);
        }
        self.memory.e1_release_unwritten_mark(context, mark)
    }

    fn e1_confirm_mark(
        &mut self,
        context: &E1Context,
        mark: &fractal_mem::E1WithdrawalMark,
    ) -> Result<(), String> {
        #[cfg(test)]
        if let Some(fixture) = self.e1_withdrawal_fixture.as_mut() {
            return fixture.e1_confirm_mark(context, mark);
        }
        self.memory.e1_confirm_mark(context, mark)
    }

    fn new(
        home: &Path,
        memory_epoch: Arc<std::sync::atomic::AtomicU64>,
        e1_gate: Arc<Mutex<()>>,
    ) -> Self {
        Self {
            backend: None,
            native_user_started: false,
            owned_active: None,
            owned_baseline: None,
            pending_tools: HashSet::new(),
            opaque_tools: false,
            cleanup_pending: false,
            cleanup_requested: false,
            cleanup_attempt: None,
            scope_expanded: false,
            events: None,
            connected: false,
            connection_epoch: 0,
            native_epoch: 0,
            backend_started: false,
            native_restart_pending: false,
            catalog: CatalogView::default(),
            queued: None,
            turn: TurnState::default(),
            permissions: VecDeque::new(),
            permission_replies: HashSet::new(),
            context_used: 0,
            context_size: 0,
            capabilities: serde_json::Value::Null,
            status: String::new(),
            diagnostic: None,
            last_attempt: None,
            diagnostics_lost: 0,
            memory: AutomaticMemory::new(home),
            e1_fixture: None,
            e1_delivery: None,
            e1_mark: None,
            #[cfg(test)]
            e1_withdrawal_fixture: None,
            #[cfg(test)]
            e1_candidate_fixture: None,
            e1_fence: crate::backend::E1Fence::with_epoch_gate(
                Some(home.to_path_buf()),
                memory_epoch,
                e1_gate,
            ),
            e1_client_generation: 0,
            e1_owner_client_generation: 0,
            gui_owner_client_id: String::new(),
            gui_owner_generation: 0,
            seen_context_compactions: HashSet::new(),
            binding_cwd: String::new(),
            binding_policy: String::new(),
            binding_provider: String::new(),
            binding_executable: String::new(),
            binding_profile: String::new(),
            binding_native: String::new(),

            provider_auth: None,
            socket_endpoint: String::new(),
            #[cfg(windows)]
            bridge: None,
            #[cfg(windows)]
            bridge_events: None,
            #[cfg(windows)]
            bridge_lease: BridgeLease::new(),
            #[cfg(windows)]
            bridge_endpoint: String::new(),
            #[cfg(windows)]
            bridge_active: false,
            #[cfg(windows)]
            bridge_peer_generation: 0,
            #[cfg(windows)]
            bridge_connection_seq: 0,
            #[cfg(windows)]
            resume_threads: Arc::new(Mutex::new(HashSet::new())),
            #[cfg(windows)]
            hosted: None,
            #[cfg(windows)]
            hosted_background: false,
            #[cfg(windows)]
            hosted_recovery_deadline: None,
            #[cfg(windows)]
            close_handback: None,
            #[cfg(windows)]
            input_generation: 0,
            #[cfg(windows)]
            bridge_permissions: HashMap::new(),
            input_lease: "gui".into(),
            scope_kind: ScopeKind::Unbounded,
            scope_confirmed: false,
            scope_reason: String::new(),
            effective_model: String::new(),
            effective_effort: String::new(),
            effective_mode: String::new(),
            config_pending: false,
            mode_route: String::new(),
            mode_pending: false,
            modes: Vec::new(),
            instruction_attempt: None,
            idle_since: None,
            phase: "detached".into(),
            timings: Vec::new(),
            instructions: Vec::new(),
            spawn_started: None,
            commands: Vec::new(),
            commands_status: "unknown".into(),
        }
    }

    fn busy(&self) -> bool {
        self.queued.is_some() || self.turn.pending_attempt.is_some() || self.turn.attempt_id.is_some() || self.native_background_pending() || self.cleanup_pending || !self.permissions.is_empty()
    }
    fn terminal_endpoint(&self) -> &str {
        #[cfg(windows)]
        if !self.bridge_endpoint.is_empty() {
            return &self.bridge_endpoint;
        }
        &self.socket_endpoint
    }
    fn bridge_retained(&self) -> bool {
        #[cfg(windows)]
        { self.bridge_active }
        #[cfg(not(windows))]
        { false }
    }
    fn hosted_retained(&self) -> bool {
        #[cfg(windows)]
        { self.hosted.as_ref().is_some_and(|hosted| hosted.alive) }
        #[cfg(not(windows))]
        { false }
    }
    fn native_background_pending(&self)->bool {
        !self.pending_tools.is_empty() || self.opaque_tools
    }
    fn owned_scope_unresolved(&self)->bool {
        self.native_user_started && match (self.owned_baseline,self.owned_active) {
            (_,Some(0))=>false,(Some(baseline),Some(active))=>active>baseline,_=>true,
        }
    }
    fn scope_retained(&self)->bool {self.busy()||self.owned_scope_unresolved()}
    fn hold_reason(&self)->Option<String> {
        let reason=if self.cleanup_pending {Some("cleanup_pending")}
        else if !self.permissions.is_empty(){Some("pending_permission")}
        else if self.native_background_pending(){Some("known_native_tasks")}
        else if self.queued.is_some()||self.turn.attempt_id.is_some()||self.turn.pending_attempt.is_some(){Some("active_attempt")}
        else if self.owned_scope_unresolved(){Some("owned_processes_unresolved")}
        else {None};reason.map(str::to_string)
    }
    fn idle_phase(&self)->&'static str {
        if self.cleanup_pending {"cleanup_pending"}
        else if !self.permissions.is_empty(){"permission_wait"}
        else if self.native_background_pending(){"background_pending"}
        else if self.owned_scope_unresolved(){"scope_held"}
        else {"idle"}
    }
}

/// Why a finished primary's owner could not be moved into retained custody.
/// The refusal is typed so the caller has to surface it; taking custody by
/// overwriting a still-running previous owner is never silent.
#[derive(Clone, Debug, PartialEq, Eq)]
enum RetainRefusal {
    /// The same logical session still has an earlier retained owner holding
    /// real processes. That owner is the existing writer, so the new provider
    /// keeps the current binding instead of replacing it.
    PriorOwnerUnsettled { session_id: String, active: Option<u32>, baseline: Option<u32> },
}

impl std::fmt::Display for RetainRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PriorOwnerUnsettled { session_id, active, baseline } => write!(
                f,
                "session {session_id} still has an earlier native owner holding real processes (active {active:?}, baseline {baseline:?}); the current binding stays in use"
            ),
        }
    }
}

pub struct HostOptions {
    pub home: PathBuf,
    pub cwd: Option<PathBuf>,
    /// Provisional crash-recovery grace for orphan non-background PTYs.
    /// Production default is not accepted until measured by Root.
    pub recovery_grace: Duration,
}

/// The confirmed IPC connection that issued the command currently in the
/// reactor. `client_generation` is host-issued at the hello, not the native
/// connection epoch.
#[derive(Clone, Default)]
struct ClientContext {
    client_id: String,
    generation: u64,
    /// Effective ordinary owner for a linked control lane.
    owner_client_id: Option<String>,
    owner_generation: Option<u64>,
}

impl ClientContext {
    fn effective_owner(&self) -> (&str, u64) {
        match (&self.owner_client_id, self.owner_generation) {
            (Some(id), Some(generation)) => (id.as_str(), generation),
            _ => (&self.client_id, self.generation),
        }
    }
}

struct PreparedActor {
    backend: Backend,
    events: crate::queue::Receiver<NativeEvent>,
    cwd: String,
    executable: String,
    profile: String,
    created: Instant,
    phase: String,
    native_epoch: u64,
    catalog: CatalogView,
    capabilities: serde_json::Value,
}

#[derive(Clone)]
struct ProviderAuthObservation {
    auth: String,
    reason: Option<String>,
    source: String,
    observed_at: u64,
    connection_epoch: u64,
    executable: String,
    profile: String,
}

pub struct Host {
    backend_factory: Arc<dyn Fn(PathBuf, crate::queue::Sender<NativeEvent>)->Backend + Send + Sync>,
    home: PathBuf,
    /// Validated once at startup under the writer lease and used for the whole
    /// host lifetime. A later on-disk damage cannot switch live writes to a
    /// synthetic namespace; restart with bad metadata is refused instead.
    memory_owner: String,
    _lease: File,
    epoch: u64,
    seq: u64,
    state: AppState,
    journal: crate::journal::Journal,
    diagnostics: crate::health::Health,
    live: HashMap<String, LiveSession>,
    warm: HashMap<String, PreparedActor>,
    /// Finished primary owners moved out of the active map by a same-session
    /// provider change. Each keeps its whole LiveSession (Receiver, roots,
    /// owned scope), so its queue stays open and its native job is not killed;
    /// events are polled for its own lifecycle only, and it is shut down at a
    /// real quiescent census or returned as the exact binding on rollback.
    retained: HashMap<String, LiveSession>,
    bridge: Bridge,
    observer: work::Observer,
    pending_inspect: Option<String>,
    /// Address carried into the internal start by a confirmed card decision.
    /// Never populated from a client payload.
    pending_passport: Option<crate::model::PassportAddress>,
    admitting_project: Option<String>,
    server: ServerHandle,
    notices: VecDeque<String>,
    status_line: String,
    process_label: String,
    process_text: String,
    dirty: bool,
    last_save: Instant,
    last_work_poll: Instant,
    work_stop: Option<Arc<AtomicBool>>,
    work_session: Option<String>,
    shutdown: bool,
    no_clients_since: Option<Instant>,
    closing_since: Option<Instant>,
    recovery_grace: Duration,
    client: Option<ClientContext>,
    /// One memory epoch for the whole authority; all tabs share it.
    e1_memory_epoch: Arc<std::sync::atomic::AtomicU64>,
    /// Serializes rule commit + epoch publication with the actor's final
    /// admission check + bounded write. Released before any native RPC wait.
    e1_gate: Arc<Mutex<()>>,
    /// Ephemeral, current-epoch replay of terminal capability results. Never
    /// serialized; durable receipts carry only redacted metadata.
    #[cfg(windows)]
    ephemeral_terminal: HashMap<String, EphemeralTerminalReceipt>,
    /// Monotonic generation minted for native bridge peers/input ownership.
    bridge_generation: u64,
    /// Last read-only native account observation per provider. It never holds
    /// account IDs, email, tokens or profile contents.
    provider_auth: HashMap<String, ProviderAuthObservation>,
    /// Confirmed IPC connections by client_id, used to invalidate a queued
    /// admission when its input owner leaves before the native write.
    attached_clients: HashMap<String, u64>,
}

pub fn run(options: HostOptions) -> Result<(), String> {
    let recovery_grace = options.recovery_grace;
    let home = ipc::canonical_home(&options.home).map_err(|e| format!("authority home unavailable: {e}"))?;
    let default_cwd = options
        .cwd
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| home.join("projects").join("default")));
    // Validate the composite home before creating a project/lease/journal or
    // changing host epoch. SQLite sees only a bounded private DB+WAL copy.
    let checked = store::load_writer(&home, &default_cwd).map_err(|e| format!("state preflight refused: {e}"))?;
    fractal_control::Store::preflight(&home).map_err(|e| format!("control preflight refused: {e}"))?;
    crate::journal::Journal::preflight(&home, authority_initialized(&checked.state)).map_err(|e| format!("command journal preflight refused: {e}"))?;

    // Authority-store consistency check before creating a fresh writer. A
    // control database without state2 is a foreign/legacy writer home.
    let class = store::classify(&home);
    let control = home.join("control.db");
    if matches!(class, store::StateClass::Fresh) && control.exists() {
        if std::fs::metadata(&control).map(|m| m.len() > 0).unwrap_or(true) {
            return Err("control authority exists without state version3; no silent fallback or migration".into());
        }
    }
    if matches!(class, store::StateClass::Fresh) && home.join("mem").join("store.db").exists() {
        return Err("memory store without state version3 is inspect-only; no automatic import into a fresh host".into());
    }
    let _lease = store::claim_home(&home).map_err(|e| format!("cannot claim state writer lease: {e}"))?;
    let loaded = store::load_writer(&home, &default_cwd).map_err(|e| format!("state load refused: {e}"))?;
    // Confirmed Fresh/Current under the held writer lease, before the first
    // save/open of memory: a genuinely new Workbench gets its own UUID record
    // once; a confirmed existing home without metadata keeps the exact legacy
    // `local:<home_key>`; invalid metadata is a hard error, never a fallback.
    let memory_owner = initial_memory_owner(&home, &class)?;
    let mut state = loaded.state;
    // A new host epoch has no Live.hosted object. Durable terminal_alive is
    // historical intent/metadata until this host reconciles an actual PTY.
    reconcile_durable_terminal_liveness(&mut state);
    let journal = crate::journal::Journal::open(&home, authority_initialized(&state))
        .map_err(|e| format!("command journal refused: {e}"))?;
    let recovered = if state.clean_shutdown { 0 } else { store::recover_interrupted(&mut state) };
    state.host_epoch_last = state.host_epoch_last.saturating_add(1).max(1);
    let epoch = state.host_epoch_last;
    state.clean_shutdown = false;
    state.version = STATE_VERSION;
    store::save(&home, &state).map_err(|e| format!("initial state save failed: {e}"))?;

    let bridge = work::start(&home).map_err(|e| format!("control bridge refused: {e}"))?;
    let server = ipc::start_server(&home, epoch).map_err(|e| format!("IPC endpoint failed: {e}"))?;
    let observer = work::Observer::start(&home)?;
    let work_session = state.works.iter().rev().find(|w| {
        w.terminal_at_ms.is_none() && w.revoke_adopted_at_ms.is_none() && w.mode == MODE_ADDRESSED_RETURN_V1
    }).map(|w| w.session_id.clone());
    let mut host = Host {
        home: home.clone(),
        memory_owner,
        _lease,
        epoch,
        seq: 0,
        state,
        journal,
        diagnostics: crate::health::Health::new(&home),
        backend_factory: Arc::new(Backend::spawn),
        live: HashMap::new(),
        warm: HashMap::new(),
        retained: HashMap::new(),
        bridge,
        observer,
        pending_inspect: None,
        pending_passport: None,
        admitting_project: None,
        server,
        notices: VecDeque::new(),
        status_line: if recovered > 0 {
            format!("Восстановлено после завершения: {recovered} незавершённых фактов помечены unknown; повтора нет")
        } else {
            "Host ready".into()
        },
        process_label: String::new(),
        process_text: String::new(),
        dirty: false,
        last_save: Instant::now(),
        last_work_poll: Instant::now() - WORK_POLL_INTERVAL,
        work_stop: None,
        work_session,
        shutdown: false,
        no_clients_since: None,
        closing_since: None,
        recovery_grace,
        client: None,
        e1_memory_epoch: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        e1_gate: Arc::new(Mutex::new(())),
        #[cfg(windows)]
        ephemeral_terminal: HashMap::new(),
        bridge_generation: 0,
        provider_auth: HashMap::new(),
        attached_clients: HashMap::new(),
    };
    host.notice("Host epoch запущен; fresh state version3; focus does not prepare a native actor");
    host.run_loop()
}

/// Confirmed startup memory identity. Called only under the held writer lease
/// after `classify`/`load_writer`. A Fresh home is a genuinely new Workbench
/// (foreign control/mem were refused earlier) and gets one UUID; Current/Legacy
/// keeps its metadata or the exact historical `local:<home_key>`; invalid
/// metadata is refused instead of being reinterpreted.
fn initial_memory_owner(home: &Path, class: &store::StateClass) -> Result<String, String> {
    if matches!(class, store::StateClass::Fresh) {
        let owner = crate::workbench_owner::owner_id(home)
            .map_err(|error| format!("fresh workbench owner init failed: {error}"))?;
        return Ok(owner_identity(&owner));
    }
    match crate::workbench_owner::read_record(home) {
        Ok(Some(record)) => Ok(owner_identity(&record.owner_id)),
        Ok(None) => Ok(format!("local:{}", ipc::home_key(home))),
        Err(error) => Err(format!("workbench owner metadata rejected: {error}")),
    }
}

fn authority_initialized(state: &AppState) -> bool {
    state.host_epoch_last > 0 || !state.receipts.is_empty() || !state.works.is_empty()
        || state.iter_sessions().any(|s| !s.messages.is_empty() || s.native_session_id.is_some() || s.in_flight.is_some())
}

#[cfg(test)]
#[path = "host_tests.rs"]
mod tests;
#[path = "host_warm.rs"]
mod warm;

impl Host {
    fn run_loop(&mut self) -> Result<(), String> {
        let mut last_tick = Instant::now();
        while !self.shutdown {
            for _ in 0..32 {
                match self.server.incoming.try_recv() {
                    Ok(ServerIncoming::Connected { client_id, client_generation, .. }) => {
                        self.attached_clients.insert(client_id, client_generation);
                        self.no_clients_since = None;
                        self.closing_since = None;
                    }
                    Ok(ServerIncoming::Command { client_id, client_generation, owner_client_id, owner_generation, command, reply }) => {
                        if std::env::var_os("FRACTAL_DEBUG_IPC").is_some() {
                            eprintln!("fractal host: command id={} op={}", command.request_id, command.op);
                        }
                        let op = command.op.clone();
                        let mut response = self.handle_command_with_client(
                            command,
                            Some(ClientContext { client_id, generation: client_generation, owner_client_id, owner_generation }),
                        );
                        if !matches!(op.as_str(), OP_SNAPSHOT | OP_HISTORY | OP_WORK_STATUS | OP_WORK_INSPECT | OP_PROVIDER_STATUS) {
                            self.seq = self.seq.saturating_add(1);
                        }
                        response.snapshot_seq = self.seq;
                        if op != OP_HISTORY {
                            match crate::protocol::bound_snapshot(self.snapshot(Some(self.seq))) {
                                Ok(snapshot) => response.snapshot = Some(snapshot),
                                Err(error) => {
                                    response.snapshot = None;
                                    response.receipt.code = "projection_too_large".into();
                                    response.receipt.message.push_str(&format!("; reset required: {error}"));
                                    if op == OP_SNAPSHOT { response.receipt.outcome = "rejected".into(); }
                                }
                            }
                        }
                        fit_terminal_reply(&mut response);
                        if reply.try_send(response).is_err() {
                            if std::env::var_os("FRACTAL_DEBUG_IPC").is_some() {
                                eprintln!("fractal host: client reply channel closed");
                            }
                        }
                    }
                    Ok(ServerIncoming::Disconnected { client_id }) => {
                        self.note_client_gone(&client_id);
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        self.shutdown = true;
                        break;
                    }
                }
            }
            let changed = self.poll_native() | self.poll_native_bridge() | self.poll_hosted() | self.poll_warm() | self.poll_bridge() | self.poll_work() | self.drive_addressed_return() | self.diagnostics.poll();
            if changed { self.seq = self.seq.saturating_add(1); }
            if self.dirty && self.last_save.elapsed() >= SAVE_INTERVAL {
                self.save_state()?;
            }
            if last_tick.elapsed() >= Duration::from_millis(200) {
                last_tick = Instant::now();
                self.update_idle_grace();
            }
            if self.shutdown {
                break;
            }
            std::thread::sleep(Duration::from_millis(12));
        }
        self.graceful_shutdown()
    }

    fn record_closing_unknown(&mut self) -> bool {
        let mut unknown = false;
        for (id, live) in &self.live {
            let attempt = live.turn.attempt_id.clone()
                .or_else(|| live.turn.pending_attempt.clone())
                .or_else(|| live.queued.as_ref().map(|queued| queued.attempt_id.clone()));
            let Some(attempt) = attempt else { continue; };
            unknown = true;
            let thread = live.turn.ctx.as_ref()
                .and_then(|ctx| ctx.native_session_id.clone())
                .or_else(|| (!live.binding_native.is_empty()).then(|| live.binding_native.clone()))
                .unwrap_or_default();
            let turn = self.state.session(id)
                .and_then(|session| session.last_sent.as_ref())
                .filter(|sent| sent.attempt_id == attempt)
                .map(|sent| sent.native_turn_id.clone())
                .filter(|turn| !turn.is_empty());
            if let Some(session) = self.state.session_mut(id) {
                session.last_outcome = Some(crate::model::ObservedOutcome {
                    attempt_id: attempt,
                    state: "unknown".into(),
                    source: crate::model::OutcomeSource::TransportFailure,
                    observed_at: now_ms(),
                    connection_epoch: Some(live.connection_epoch),
                    native_session_id: (!thread.is_empty()).then_some(thread),
                    native_turn_id: turn,
                    cause: None,
                });
                session.recovery_state = "unknown".into();
                session.recovery_basis = session.recovery_basis.saturating_add(1);
            }
        }
        unknown
    }

    fn graceful_shutdown(&mut self) -> Result<(), String> {
        let active_work = self.state.live_work().is_some() || self.work_session.is_some();
        let direct_unknown = self.record_closing_unknown();
        if active_work {
            // The coordinator owns native children; host exit would make the
            // outcome unknown. Keep the shutdown honest rather than fake success.
            if let Some(work) = self.state.live_work().cloned() {
                if let Some(record) = self.state.work_mut(&work.work_id) {
                    record.stage = "unknown".into();
                    record.stage_label = "host завершается; исход неизвестен".into();
                    record.terminal_status = "host_shutdown_during_work".into();
                    record.needs_human = true;
                    record.can_stop = false;
                    record.updated_at_ms = now_ms();
                }
            }
        }
        let _ = self.bridge.tx.send(BridgeCommand::Shutdown);
        for live in self.live.values_mut() {
            #[cfg(windows)]
            if let Some(hosted) = live.hosted.as_mut() {
                hosted.terminal.stop();
                hosted.alive = false;
            }
            if let Some(backend) = &live.backend {
                backend.shutdown();
            }
        }
        self.server.stop();
        self.state.clean_shutdown = !active_work && !direct_unknown;
        self.state.host_epoch_last = self.epoch;
        store::save(&self.home, &self.state).map_err(|e| format!("state save failed: {e}"))?;
        if !self.server.drain_shutdown_replies() {
            eprintln!("fractal host: shutdown receipt delivery unconfirmed; no command replay");
        }
        eprintln!(
            "fractal host: shutdown home={} epoch={} clean={} active_work={}",
            self.home.display(),
            self.epoch,
            self.state.clean_shutdown,
            active_work
        );
        Ok(())
    }

    fn save_state(&mut self) -> Result<(), String> {
        match store::save(&self.home, &self.state) {
            Ok(()) => {
                self.dirty = false;
                self.last_save = Instant::now();
                Ok(())
            }
            Err(e) => {
                self.log_error("state save", &e.to_string());
                Err(format!("state save failed: {e}"))
            }
        }
    }

    fn log_error(&mut self, context: &str, error: &str) {
        // Preserve the full available safe exception text before showing a
        // concise status. No raw native RPC/auth/reasoning data is logged.
        eprintln!("fractal host error [{context}]: {error}");
        let concise = short_chars(error, 400);
        self.status_line = format!("{context}: {concise}");
    }

    fn notice(&mut self, text: impl Into<String>) {
        while self.notices.len() >= 32 {
            self.notices.pop_front();
        }
        self.notices.push_back(text.into());
    }

    fn snapshot(&mut self, reply_seq: Option<u64>) -> Snapshot {
        let (state, truncated) = bounded_snapshot_state(&self.state);
        let catalogs = self
            .live
            .iter()
            .filter(|(id, _)| self.selected_live(id).is_some())
            .map(|(id, live)| {
                (
                    id.clone(),
                    CatalogView {
                        models: live.catalog.models.clone(),
                        efforts: live.catalog.efforts.clone(),
                        current_model: live.catalog.current_model.clone(),
                        current_effort: live.catalog.current_effort.clone(),
                        provider_reported: live.catalog.provider_reported.clone(),
                    },
                )
            })
            .collect::<BTreeMap<_, _>>();
        let mut permissions = Vec::new();
        for (session_id, live) in &self.live {
            if self.selected_live(session_id).is_none() { continue; }
            for request in &live.permissions {
                permissions.push(PermissionView {
                    session_id: session_id.clone(),
                    connection_epoch: live.connection_epoch,
                    request: request.clone(),
                });
            }
        }
        let contexts = self
            .live
            .iter()
            .map(|(id, live)| {
                (
                    id.clone(),
                    crate::protocol::ContextView {
                        used: live.context_used,
                        size: live.context_size,
                    },
                )
            })
            .collect::<BTreeMap<_, _>>();
        let (status_line, process_label, process_text) = self.active_surfaces();
        Snapshot {
            protocol: PROTOCOL,
            kind: "snapshot".into(),
            home: self.home.display().to_string(),
            host_epoch: self.epoch,
            seq: reply_seq.unwrap_or(self.seq),
            state,
            catalogs,
            contexts,
            connected_sessions: self
                .live
                .iter()
                .filter(|(_, live)| live.connected)
                .map(|(id, _)| id.clone())
                .collect(),
            permissions,
            status_line,
            process_label,
            process_text,
            notices: self.notices.iter().cloned().collect(),
            history_truncated: truncated,
            runtime: self.runtime_map(),
            runtime_truncated: self.live.len() > 8,
        }
        .redacted()
    }

    fn runtime_map(&self) -> BTreeMap<String, RuntimeView> {
        let mut ids: Vec<String> = self.live.keys().cloned().collect();
        if let Some(selected) = &self.state.active_session {
            ids.sort_by_key(|id| id != selected);
        }
        ids.truncate(8);
        ids.into_iter().filter_map(|id| self.runtime_view(&id).map(|view| (id, view))).collect()
    }

    fn runtime_view(&self, session_id: &str) -> Option<RuntimeView> {
        let live = self.live.get(session_id)?;
        let session = self.state.session(session_id);
        Some(RuntimeView {
            outcome:session.and_then(|s|s.last_outcome.clone()),
            native_background_pending:live.native_background_pending(),
            actor_pinned:Some(actor_pinned(session_id,self.work_session.as_deref(),session.is_some_and(|s|s.is_work()),live)),
            scope_hold_reason:live.hold_reason(),
            owned_active_processes:live.owned_active,
            owned_baseline_processes:live.owned_baseline,
            session_id: session_id.into(),
            actor_id: session.and_then(|s| s.native_session_id.clone()).or_else(|| live.backend.as_ref().map(|_| format!("actor-{session_id}"))),
            attempt_id: live.turn.attempt_id.clone().or(live.queued.as_ref().map(|q| q.attempt_id.clone())).or_else(||live.cleanup_attempt.clone()),
            connection_epoch: live.backend.as_ref().map(|_| live.connection_epoch),
            host_epoch: self.epoch,
            phase: if live.phase.is_empty() { "detached".into() } else { live.phase.clone() },
            busy: live.busy() || live.cleanup_pending || session.is_some_and(|s| s.in_flight.is_some()),
            ready: !live.cleanup_pending && live.connected && (!live.catalog.models.is_empty() || matches!(live.binding_provider.as_str(), "dsh" | "grok" | "mlai")),
            observed_at: now_ms(),
            cause: safe_cause(live),
            timings: live.timings.clone(),
        })
    }

    fn active_surfaces(&self) -> (String, String, String) {
        let session = self.state.active_session().map(|s| s.id.clone());
        if let Some(id) = session {
            if let Some(live) = self.live.get(&id) {
                let diagnostic = live.diagnostic.as_ref().map(|d| d.summary()).unwrap_or_default();
                let mut status = if diagnostic.is_empty() {
                    if live.status.is_empty() { self.status_line.clone() } else { live.status.clone() }
                } else {
                    diagnostic.clone()
                };
                if self.diagnostics.fault { status.push_str(&format!(" · {}", crate::diagnostics::SNAPSHOT_FAULT_LABEL)); }
                let process = if self.state.session(&id).map(|s| s.in_flight.is_some()).unwrap_or(false) {
                    short_chars(&status, 360)
                } else {
                    short_chars(&status, 360)
                };
                return (status, if diagnostic.is_empty() { String::new() } else { "Система".into() }, process);
            }
        }
        (self.status_line.clone(), String::new(), short_chars(&self.status_line, 360))
    }

    fn begin_closing(&mut self, reason: &str) {
        if self.closing_since.is_some() { return; }
        self.closing_since = Some(Instant::now());
        let ids = self.live.keys().cloned().collect::<Vec<_>>();
        for id in ids {
            let Some(live) = self.live.get_mut(&id) else { continue; };
            live.status = format!("Closing: {}", short_chars(reason, 160));
            {
                let gate = live.e1_fence.gate();
                let _gate = gate.lock().unwrap_or_else(|error| error.into_inner());
                live.e1_fence.set_closing();
            }
            #[cfg(windows)]
            if let Some(bridge) = &live.bridge {
                bridge.set_closing(reason);
            }
            if !live.bridge_retained() {
                if let Some(attempt) = live.turn.attempt_id.clone().or_else(|| live.queued.as_ref().map(|q| q.attempt_id.clone())) {
                    if let Some(backend) = &live.backend {
                        let _ = backend.send(NativeCommand::Cancel { attempt_id: attempt });
                    }
                }
            }
        }
        self.notice(format!("Closing: {}", short_chars(reason, 160)));
    }

    fn update_idle_grace(&mut self) {
        self.expire_idle_actors(Instant::now());
        let clients = self.server.client_count();
        let bridge_clients = self.live.values().filter(|live| live.bridge_retained()).count();
        let hosted_clients = self.live.values().filter(|live| live.hosted_retained()).count();
        // A retained writer is unsettled work: the host stays alive for it.
        if clients + bridge_clients + hosted_clients > 0 || !self.retained.is_empty() {
            self.no_clients_since = None;
            self.closing_since = None;
            return;
        }
        let now = Instant::now();
        let since = *self.no_clients_since.get_or_insert(now);
        self.expire_idle_actors(now);
        let work_live = self.state.live_work().is_some() || self.work_session.is_some();
        let direct_live = self.live.values().any(|live| live.scope_retained() || live.bridge_retained());
        // The last real client starts a bounded Closing. Accepted work is not
        // an indefinite host lease: exact turns are interrupted, and Unknown
        // is retained if no terminal arrives within the closing grace.
        if work_live {
            // Independently authorized work is a real retainer until its
            // terminal/revoke; ordinary GUI-only turns do not enter this set.
            return;
        }
        if since.elapsed() >= IDLE_GRACE && self.closing_since.is_none() {
            self.begin_closing("last real client left");
        }
        let closing_live = self.closing_since.is_some();
        if !closing_live && !work_live && !direct_live && since.elapsed() >= IDLE_GRACE {
            self.shutdown = true;
        } else if self.closing_since.is_some_and(|started| started.elapsed() >= CLOSING_GRACE) {
            self.shutdown = true;
        }
    }
}

fn reconcile_durable_terminal_liveness(state: &mut AppState) {
    for project in &mut state.projects {
        for session in &mut project.sessions {
            session.terminal_alive = false;
        }
    }
    for session in &mut state.unbound_sessions {
        session.terminal_alive = false;
    }
}

/// Human-readable refusal that names the refused owner and the mechanism that
/// actually enforces the claim, not only the session id.
fn claim_refusal_message(refusal: &admission::ClaimRefusal) -> String {
    format!(
        "busy: {} {} ({})",
        refusal.reason,
        refusal.other_owner.label(),
        refusal.other_enforcement.coverage()
    )
}

fn declared_basis(command: &CommandEnvelope) -> Result<Vec<crate::source_impact::BasisLink>, String> {
    match command.payload.get("basis") {
        None => Ok(Vec::new()),
        Some(value) => serde_json::from_value(value.clone())
            .map_err(|error| format!("invalid declared basis: {error}")),
    }
}

fn classify_basis(
    project_root: &Path,
    basis: &[crate::source_impact::BasisLink],
    impact: Option<&serde_json::Value>,
) -> Result<Option<crate::source_impact::SourceImpact>, String> {
    if basis.is_empty() {
        return Ok(None);
    }
    let envelope = impact.ok_or_else(|| "declared basis requires the fgraph impact envelope".to_string())?;
    let classification = crate::source_impact::relate_envelope(envelope, basis)?;
    if classification.related_works.is_empty() {
        let reasons: Vec<String> = classification.not_causal.iter()
            .map(|item| format!("{}:{}", item.work_id, item.reason)).collect();
        return Err(format!(
            "Основание не подтверждено: freshness={}, coverage={}, not_causal=[{}]",
            classification.freshness, classification.coverage, reasons.join("; ")
        ));
    }
    crate::source_impact::check_current_file(project_root, &classification.fragment)?;
    Ok(Some(classification))
}

/// Fail-closed owner namespace. Only a genuinely absent metadata file on an
/// existing legacy Workbench falls back to the historical path-derived id.
/// Invalid/IO/mismatched metadata gets a non-matching sentinel so stored rules
/// can never resolve through a silently reinterpreted owner.
/// Host-lifetime owner: the startup-validated identity always wins. Disk is
/// consulted only when no validated identity exists (diagnostic fallback).
fn e1_owner_id_from(home: &Path, validated: &str) -> String {
    if validated.is_empty() {
        e1_owner_namespace(home)
    } else {
        validated.to_string()
    }
}

fn e1_owner_namespace(home: &Path) -> String {
    match crate::workbench_owner::owner_id(home) {
        Ok(owner_id) => owner_identity(&owner_id),
        Err(crate::workbench_owner::OwnerError::ProvenanceMissing) => format!("local:{}", ipc::home_key(home)),
        Err(error) => {
            eprintln!("fractal host: owner metadata rejected ({}): {error}", error.code());
            format!("invalid-owner:{}", error.code())
        }
    }
}

fn owner_identity(owner_id: &str) -> String {
    if owner_id.starts_with("local:") {
        owner_id.to_string()
    } else {
        format!("local:{owner_id}")
    }
}

fn short_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Child native CLIs and cmd.exe shims receive ordinary Win32 paths. The
/// authority keeps canonical extended paths for its own comparisons.
fn normalize_windows_path(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path.to_path_buf()
}

fn sha256(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn canonical_json(value: &serde_json::Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".into())
}

#[cfg(windows)]
fn native_bridge_event_cost(event: &NativeBridgeEvent) -> usize {
    serde_json::to_string(event).map(|value| value.len()).unwrap_or(1024)
}

#[cfg(windows)]
fn bridge_input_text(params: &serde_json::Value) -> String {
    let Some(items) = params.get("input").and_then(|value| value.as_array()) else {
        return String::new();
    };
    let mut texts = Vec::new();
    for item in items {
        if item.get("type").and_then(|value| value.as_str()) == Some("text") {
            if let Some(text) = item.get("text").and_then(|value| value.as_str()) {
                if !text.is_empty() {
                    texts.push(text.to_string());
                }
            }
        }
    }
    texts.join("\n\n")
}

#[cfg(windows)]
fn native_bridge_upstream(endpoint: &str) -> Option<PathBuf> {
    let path = endpoint.strip_prefix("unix://").unwrap_or(endpoint);
    (!path.is_empty()).then(|| PathBuf::from(path.replace('/', "\\")))
}

fn session_id_from(command: &CommandEnvelope) -> Option<String> {
    command
        .target
        .get("session_id")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .or_else(|| command.payload.get("session_id").and_then(|v| v.as_str()).map(str::to_string))
}

#[cfg(windows)]
fn hosted_snapshot_json(snapshot: crate::managed_terminal::PtySnapshot, terminal_id: &str, revision: u64, encoding: Option<&str>) -> Result<serde_json::Value, String> {
    // Keep the producer's VT cells, styles, cursor and selection intact, along
    // with every legacy snapshot field. Only host identity is added here.
    let mut value = crate::terminal_wire::encode_snapshot(&snapshot, encoding)?;
    value["terminal_id"] = terminal_id.into();
    value["revision"] = revision.into();
    Ok(value)
}

#[cfg(windows)]
fn terminal_cell_encoding(command: &CommandEnvelope) -> Result<Option<&str>, String> {
    match command.payload.get("cell_encoding") {
        None => Ok(None),
        Some(serde_json::Value::String(value)) if value == crate::terminal_wire::PACKED_V1 => Ok(Some(value)),
        _ => Err("unsupported terminal cell_encoding; use packed-v1 or omit the field for legacy cells".into()),
    }
}

/// Terminal replies already contain their complete VT projection. Do not let
/// a redundant ordinary app snapshot turn a valid terminal reply into a lost
/// oversized IPC frame. The ordinary state remains available through snapshot.
fn fit_terminal_reply(reply: &mut WireReply) {
    if !matches!(reply.receipt.op.as_str(), OP_TERMINAL_OPEN | OP_TERMINAL_ATTACH | OP_TERMINAL_SNAPSHOT) { return; }
    if serde_json::to_vec(reply).is_ok_and(|bytes| bytes.len() > crate::protocol::MAX_FRAME_BYTES) {
        reply.snapshot = None;
    }
    if serde_json::to_vec(reply).is_ok_and(|bytes| bytes.len() > crate::protocol::MAX_FRAME_BYTES) {
        reply.receipt = CommandReceipt::rejected(&reply.receipt.request_id, &reply.receipt.op, reply.receipt.seq,
            "projection_too_large", "complete terminal reply exceeds the IPC frame; request packed-v1 or a smaller viewport");
    }
}

fn sanitized_terminal_receipt(op: &str, receipt: &CommandReceipt) -> CommandReceipt {
    let mut stored = receipt.clone();
    if matches!(op, OP_TERMINAL_OPEN | OP_TERMINAL_ATTACH | OP_TERMINAL_BACKGROUND) {
        if let Some(object) = stored.result.as_object_mut() {
            object.remove("renderer_token");
            if let Some(snapshot) = object.get_mut("snapshot").and_then(serde_json::Value::as_object_mut) {
                snapshot.remove("text");
                snapshot.remove("cells");
                snapshot.remove("cell_data");
            }
        }
    }
    stored
}

fn target_hash(command: &CommandEnvelope) -> String {
    sha256(&canonical_json(&command.target))
}

fn payload_hash(command: &CommandEnvelope) -> String {
    sha256(&canonical_json(&command.payload))
}

impl Host {
    fn note_client_gone(&mut self, client_id: &str) {
        #[cfg(windows)]
        for live in self.live.values_mut() {
            if let Some(hosted) = live.hosted.as_mut() {
                if hosted.renderer_owner.as_ref().is_some_and(|owner| owner.0 == client_id) {
                    hosted.renderer_owner = None;
                    hosted.renderer_token.clear();
                    if hosted.alive && !live.hosted_background {
                        live.hosted_recovery_deadline = Some(Instant::now() + self.recovery_grace);
                    }
                }
            }
        }
        if let Some(generation) = self.attached_clients.remove(client_id) {
            for live in self.live.values_mut() {
                if live.e1_owner_client_generation == generation
                    || (live.gui_owner_generation == generation && live.gui_owner_client_id == client_id)
                {
                    // The accepted ordinary input keeps its durable attempt, but
                    // its optional memo can no longer be admitted under a gone
                    // client incarnation.
                    live.e1_client_generation = 0;
                    live.e1_owner_client_generation = 0;
                    live.gui_owner_client_id.clear();
                    live.gui_owner_generation = 0;
                    live.e1_fence.invalidate_client();
                }
            }
        }
        if !self.live.values().any(|live| live.bridge_retained()) {
            self.no_clients_since = Some(Instant::now());
        }
    }

    fn handle_command_with_client(&mut self, command: CommandEnvelope, client: Option<ClientContext>) -> WireReply {
        let previous = std::mem::replace(&mut self.client, client);
        let reply = self.handle_command(command);
        self.client = previous;
        reply
    }

    fn handle_command(&mut self, command: CommandEnvelope) -> WireReply {
        let op = command.op.clone();
        let request_id = command.request_id.clone();
        if op.len() > 64 {
            return self.reply(CommandReceipt::rejected(&short_chars(&request_id, 100), &short_chars(&op, 50), self.seq,
                "invalid_operation", "operation name exceeds its wire budget; no effect"), None);
        }
        if request_id.is_empty() || request_id.len() > 160 {
            return self.reply(CommandReceipt::rejected(&short_chars(&request_id, 100), &short_chars(&op, 100), self.seq,
                "invalid_request_id", "request ID must be 1..160 bytes; no effect"), None);
        }
        if command.protocol != PROTOCOL || command.kind != "command" {
            return self.reply(
                CommandReceipt::rejected(&request_id, &op, self.seq, "protocol_mismatch", "unsupported wire protocol"),
                None,
            );
        }
        if command.expected_epoch != Some(self.epoch) {
            return self.reply(self.reject(&command, "stale_epoch", "host epoch mismatch; reset/reattach required, no replay"), None);
        }
        if command.op == OP_SNAPSHOT {
            let receipt = CommandReceipt::accepted(&request_id, &op, self.seq, "snapshot");
            let snapshot = self.snapshot(Some(self.seq));
            return self.reply(receipt, Some(snapshot));
        }
        if command.op == crate::protocol::OP_CODEX_TOOL_HINT {
            let mut receipt = CommandReceipt::accepted(&request_id, &op, self.seq, "scoped memory lookup");
            receipt.result = self.codex_tool_hint(&command.payload).unwrap_or_else(|| serde_json::json!({}));
            return self.reply(receipt, None);
        }
        if command.op == OP_TERMINAL_SNAPSHOT {
            let receipt = self.command_terminal_snapshot(&command);
            return self.reply(receipt, None);
        }
        if command.op == OP_HISTORY {
            let receipt = crate::history::handle(&self.state, &command, self.seq);
            return self.reply(receipt, None);
        }
        if matches!(command.op.as_str(), OP_PROJECT_LIST | OP_SESSION_LIST | OP_SESSION_INSPECT | crate::protocol::OP_SESSION_ARCHIVE_INSPECT | OP_ACTIVITY_PAGE) {
            let receipt = self.query(&command);
            return self.reply(receipt, None);
        }
        let th = target_hash(&command);
        let ph = payload_hash(&command);
        if let Some(existing) = self.journal.lookup(&request_id).cloned()
        {
            if existing.op == op && existing.target_hash == th && existing.payload_hash == ph {
                // Renderer mutations revalidate the current capability. A stored
                // work.read body is not a right after the binding or grant changes.
                if !matches!(op.as_str(), OP_TERMINAL_OPEN | OP_TERMINAL_ATTACH | OP_TERMINAL_CLOSE | OP_TERMINAL_RESIZE | OP_WORK_READ) {
                    let result = serde_json::from_str(&existing.result_json)
                        .unwrap_or(serde_json::Value::Null);
                    let receipt = CommandReceipt {
                        request_id: existing.request_id,
                        op: existing.op,
                        outcome: existing.outcome,
                        code: existing.code,
                        message: existing.message,
                        seq: existing.seq,
                        at_ms: existing.at_ms,
                        result,
                    };
                    return self.reply(receipt, None);
                }
            } else {
                let receipt = CommandReceipt::rejected(
                    &request_id,
                    &op,
                    self.seq.saturating_add(1),
                    "request_id_conflict",
                    "same request_id with different op/target/payload was refused before effect",
                );
                return self.reply(receipt, None);
            }
        }
        if let Some(expected) = command.expected_seq {
            if expected != self.seq {
                let receipt = CommandReceipt::rejected(
                    &request_id,
                    &op,
                    self.seq,
                    "stale_revision",
                    "expected snapshot sequence is stale; request a new snapshot",
                );
                return self.reply(receipt, None);
            }
        }
        #[cfg(windows)]
        if matches!(op.as_str(), OP_TERMINAL_OPEN | OP_TERMINAL_ATTACH | OP_TERMINAL_CLOSE) {
            if let Some(receipt) = self.terminal_replay(&command, &th, &ph) {
                return self.reply(receipt, None);
            }
        }

        let read_only = matches!(op.as_str(), OP_WORK_STATUS | OP_WORK_INSPECT | OP_MEMORY_STATE | OP_PROVIDER_STATUS);
        if request_id.is_empty() || request_id.len() > 160 {
            return self.reply(self.reject(&command, "invalid_request_id", "request ID must be 1..160 bytes"), None);
        }
        let emergency = matches!(op.as_str(), OP_CHAT_STOP | OP_WORK_STOP | OP_WORK_REVOKE | OP_SHUTDOWN);
        let mut durable = !read_only;
        if !read_only {
            let mut presend = CommandReceipt::accepted(&request_id, &op, self.seq, "admission persisted; possibly sent outcome unknown; never retry");
            presend.outcome = "unknown".into();
            presend.code = "presend".into();
            if let Err(error) = self.persist_receipt(&presend, &th, &ph) {
                if emergency {
                    durable = false;
                    self.notice("Журнал команд недоступен; разрешены только точная остановка/отзыв прав и завершение host.");
                } else {
                    return self.reply(self.reject(&command, "storage_failed", format!("presend journal not durable; no effect: {error}")), None);
                }
            }
        }
        let header_target=session_id_from(&command);
        let header_before=header_target.as_deref().and_then(|id|self.session_summary(id)).and_then(|v|serde_json::to_value(v).ok());
        let mut receipt = match op.as_str() {
            OP_PROJECT_ENSURE => self.command_project(&command),
            OP_PROJECT_CREATE => self.command_project_create(&command),
            OP_SESSION_CREATE => self.command_new_session(&command),
            OP_SESSION_SELECT => self.command_select_session(&command),
            OP_SESSION_CLOSE => self.command_close_session(&command),
            OP_SESSION_PREPARE => self.command_prepare(&command),
            OP_SESSION_CONTINUE => self.command_continue(&command),
            OP_SESSION_SWITCH_PROVIDER => self.command_switch_provider(&command),
            OP_SESSION_RESTART_NATIVE => self.command_restart_native(&command),
            OP_VIEWER_SAVE => self.command_viewer_save(&command),
            OP_DRAFT_SET => self.command_draft(&command),
            OP_CHAT_SEND => self.command_chat_send(&command),
            OP_CHAT_STOP => self.command_chat_stop(&command),
            OP_CHAT_PERMISSION => self.command_permission(&command),
            OP_CHAT_CONFIG => self.command_config(&command),
            OP_CHAT_NATIVE => self.command_native(&command),
            OP_MEMORY_RULE => self.command_memory_rule(&command),
            OP_MEMORY_STATE => self.command_memory_state(&command),
            OP_TERMINAL_LEASE => self.command_terminal_lease(&command),
            OP_TERMINAL_OPEN => self.command_terminal_open(&command),
            OP_TERMINAL_ATTACH => self.command_terminal_attach(&command),
            OP_TERMINAL_SNAPSHOT => self.command_terminal_snapshot(&command),
            OP_TERMINAL_WRITE => self.command_terminal_write(&command),
            OP_TERMINAL_RESIZE => self.command_terminal_resize(&command),
            OP_TERMINAL_CLOSE => self.command_terminal_close(&command),
            OP_TERMINAL_BACKGROUND => self.command_terminal_background(&command),
            OP_TERMINAL_TERMINATE => self.command_terminal_terminate(&command),
            OP_WINDOW_CLOSE => self.command_window_close(&command),
            OP_ATTACHMENT_PREPARE => self.command_attachment_prepare(&command),
            OP_ATTACHMENT_REMOVE => self.command_attachment_remove(&command),
            OP_WORK_START => self.command_work_start(&command),
            crate::protocol::OP_WORK_PROPOSAL_DECIDE => self.decide_proposal(&command),
            OP_WORK_STATUS | OP_WORK_INSPECT => self.command_work_view(&command),
            OP_WORK_READ => self.command_work_read(&command),
            OP_PROVIDER_STATUS => self.command_provider_status(&command),
            OP_WORK_REVOKE => self.command_work_revoke(&command),
            OP_WORK_STOP => self.command_work_stop(&command),
            OP_SHUTDOWN => self.command_shutdown(&command),
            _ => CommandReceipt::rejected(
                &request_id,
                &op,
                self.seq.saturating_add(1),
                "unsupported_operation",
                "unknown operation; no effect",
            ),
        };
        if receipt.outcome == "accepted" {
            let source = command.payload.get("source_session_id").and_then(|v| v.as_str());
            let submitted = command.payload.get("source_draft").and_then(|v| v.as_str());
            if let (Some(source), Some(submitted)) = (source, submitted) {
                if submitted.starts_with('/') {
                    if let Some(session) = self.state.session_mut(source) {
                        if session.draft == submitted { session.draft.clear(); self.dirty = true; }
                    }
                }
            }
        }
        let header_after=header_target.as_deref().and_then(|id|self.session_summary(id)).and_then(|v|serde_json::to_value(v).ok());
        if header_before!=header_after {self.state.index_revision=self.state.index_revision.saturating_add(1);self.dirty=true;}
        #[cfg(windows)]
        if matches!(op.as_str(), OP_TERMINAL_OPEN | OP_TERMINAL_ATTACH | OP_TERMINAL_CLOSE) {
            self.remember_terminal_receipt(&command, &receipt, &th, &ph);
        }
        if durable {
            let stored = sanitized_terminal_receipt(&op, &receipt);
            if let Err(error) = self.persist_receipt(&stored, &th, &ph) {
                receipt.outcome = "unknown".into();
                receipt.code = "receipt_not_durable".into();
                receipt.message = format!("effect may have occurred; final receipt not durable; no retry: {error}");
            }
        }
        self.reply(receipt, None)
    }

    fn reply(&mut self, receipt: CommandReceipt, snapshot: Option<Snapshot>) -> WireReply {
        WireReply {
            protocol: PROTOCOL,
            kind: "reply".into(),
            receipt,
            snapshot_seq: self.seq,
            snapshot,
        }
    }

    fn remember_receipt(&mut self, receipt: &CommandReceipt, th: &str, ph: &str) {
        if receipt.request_id.is_empty() {
            return;
        }
        let result_json = serde_json::to_string(&receipt.result).unwrap_or_else(|_| "null".into());
        let record = ReceiptRecord {
            request_id: receipt.request_id.clone(),
            op: receipt.op.clone(),
            target_hash: th.into(),
            payload_hash: ph.into(),
            outcome: receipt.outcome.clone(),
            code: receipt.code.clone(),
            message: receipt.message.clone(),
            seq: receipt.seq,
            at_ms: receipt.at_ms,
            result_json,
        };
        if let Some(existing) = self
            .state
            .receipts
            .iter_mut()
            .find(|r| r.request_id == request_id_key(&record))
        {
            *existing = record;
        } else {
            self.state.receipts.push(record);
        }
        while self.state.receipts.len() > MAX_RECEIPTS {
            self.state.receipts.remove(0);
        }
        self.dirty = true;
    }

    fn persist_receipt(&mut self, receipt: &CommandReceipt, th: &str, ph: &str) -> std::io::Result<()> {
        let record = ReceiptRecord {
            request_id:receipt.request_id.clone(), op:receipt.op.clone(),
            target_hash:th.into(), payload_hash:ph.into(), outcome:receipt.outcome.clone(),
            code:receipt.code.clone(), message:receipt.message.clone(), seq:receipt.seq,
            at_ms:receipt.at_ms, result_json:serde_json::to_string(&receipt.result).unwrap_or_else(|_| "null".into()),
        };
        self.journal.append(record)?;
        self.remember_receipt(receipt, th, ph);
        Ok(())
    }

    fn reject(&self, command: &CommandEnvelope, code: &str, message: impl Into<String>) -> CommandReceipt {
        CommandReceipt::rejected(
            &command.request_id,
            &command.op,
            self.seq.saturating_add(1),
            code,
            message,
        )
    }

    fn command_project(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let Some(path) = command.payload.get("path").and_then(|v| v.as_str()) else {
            return self.reject(command, "invalid_argument", "project path missing");
        };
        let path = match std::fs::canonicalize(path) {
            Ok(path) if path.is_dir() => path,
            _ => return self.reject(command, "invalid_argument", "project directory unavailable; no fallback"),
        };
        if let Err(error) = fractal_control::scope::separate_home(&self.home, &path) {
            return self.reject(command, "scope_rejected", format!("project overlaps authority home: {error}"));
        }
        let project_id = self.state.ensure_project(&path);
        if let Err(e) = self.save_state() {
            return self.reject(command, "storage_failed", e);
        }
        let mut receipt = CommandReceipt::accepted(
            &command.request_id, &command.op, self.seq.saturating_add(1), "existing project opened; no session was created",
        );
        receipt.result = serde_json::json!({"project_id": project_id});
        receipt
    }

    fn command_project_create(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let Some(parent) = command.payload.get("parent_path").and_then(|v| v.as_str()) else {
            return self.reject(command, "invalid_argument", "parent_path is required");
        };
        let Some(name) = command.payload.get("name").and_then(|v| v.as_str()) else {
            return self.reject(command, "invalid_argument", "name is required");
        };
        if !valid_child_name(name) {
            return self.reject(command, "invalid_argument", "project name must be one new path component");
        }
        let parent = match std::fs::canonicalize(parent) {
            Ok(path) if path.is_dir() => path,
            _ => return self.reject(command, "invalid_argument", "parent directory unavailable; no fallback"),
        };
        let target = parent.join(name);
        if target.exists() {
            return self.reject(command, "already_exists", "project directory already exists; it was not adopted");
        }
        if let Err(error) = std::fs::create_dir(&target) {
            return self.reject(command, "storage_failed", format!("project directory was not created: {error}"));
        }
        let target = match std::fs::canonicalize(&target) {
            Ok(path) => path,
            Err(error) => return self.reject(command, "storage_failed", format!("created project could not be canonicalized: {error}")),
        };
        if let Err(error) = fractal_control::scope::separate_home(&self.home, &target) {
            let _ = std::fs::remove_dir(&target);
            return self.reject(command, "scope_rejected", format!("new project overlaps authority home: {error}"));
        }
        let project_id = self.state.ensure_project(&target);
        if let Err(e) = self.save_state() {
            return self.reject(command, "storage_failed", e);
        }
        let mut receipt = CommandReceipt::accepted(&command.request_id, &command.op, self.seq.saturating_add(1), "project directory created");
        receipt.result = serde_json::json!({"project_id": project_id, "path": target});
        receipt
    }

    fn command_new_session(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let provider = command
            .payload
            .get("provider")
            .and_then(|v| v.as_str())
            .unwrap_or("codex")
            .to_string();
        if !crate::model::PROVIDERS.contains(&provider.as_str()) {
            return self.reject(command, "unsupported_provider", "unknown provider");
        }
        let id = match command.payload.get("project_id") {
            Some(serde_json::Value::Null) => {
                let id = self.state.new_unbound_session(&provider);
                match create_scratch(&self.home, &id) {
                    Ok(path) => {
                        if let Some(session) = self.state.session_mut(&id) {
                            session.scratch_path = path.to_string_lossy().to_string();
                        }
                        id
                    }
                    Err(error) => {
                        self.state.unbound_sessions.retain(|s| s.id != id);
                        self.state.presentation.open_sessions.retain(|s| s != &id);
                        if self.state.presentation.selected_session.as_deref() == Some(id.as_str()) { self.state.presentation.selected_session = None; }
                        if self.state.active_session.as_deref() == Some(id.as_str()) { self.state.active_session = None; }
                        return self.reject(command, "scope_rejected", error);
                    }
                }
            }
            Some(serde_json::Value::String(project_id)) => {
                if !self.state.projects.iter().any(|p| p.id == *project_id) {
                    return self.reject(command, "no_project", "exact project not found");
                }
                self.state.active_project = Some(project_id.clone());
                match self.state.new_session(&provider) {
                    Some(id) => id,
                    None => return self.reject(command, "no_project", "no active project"),
                }
            }
            _ => return self.reject(command, "invalid_argument", "project_id must be a string or null"),
        };
        if let Err(e) = self.save_state() {
            return self.reject(command, "storage_failed", e);
        }
        let mut receipt = CommandReceipt::accepted(&command.request_id, &command.op, self.seq.saturating_add(1), "logical session created; native prepare was not started");
        receipt.result = serde_json::json!({"session_id": id});
        receipt
    }

    fn command_select_session(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let Some(id) = session_id_from(command) else {
            return self.reject(command, "invalid_argument", "session_id missing");
        };
        let Some(session) = self.state.session(&id).cloned() else {
            return self.reject(command, "not_found", "session not found");
        };
        if !self.state.select_session(&id) {
            return self.reject(command, "not_found", "session not found");
        }
        let _ = session;
        if let Err(e) = self.save_state() {
            return self.reject(command, "storage_failed", e);
        }
        CommandReceipt::accepted(&command.request_id, &command.op, self.seq.saturating_add(1), "session selected; no prepare, prompt, or stop")
    }

    fn command_close_session(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let Some(id) = session_id_from(command) else {
            return self.reject(command, "invalid_argument", "session_id missing");
        };
        if self.state.session(&id).is_none() { return self.reject(command, "not_found", "session not found"); }
        self.state.presentation.open_sessions.retain(|s| s != &id);
        if self.state.presentation.selected_session.as_deref() == Some(id.as_str()) {
            self.state.presentation.selected_session = None;
        }
        self.state.presentation.revision = self.state.presentation.revision.saturating_add(1);
        self.dirty = true;
        if let Err(e) = self.save_state() { return self.reject(command, "storage_failed", e); }
        CommandReceipt::accepted(&command.request_id, &command.op, self.seq.saturating_add(1), "tab closed; history and native attempt were kept")
    }

    fn command_prepare(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let Some(id) = session_id_from(command) else {
            return self.reject(command, "invalid_argument", "session_id missing");
        };
        let Some(session) = self.state.session(&id).cloned() else {
            return self.reject(command, "not_found", "session not found");
        };
        if session.is_work() {
            return CommandReceipt::accepted(&command.request_id, &command.op, self.seq.saturating_add(1), "coordinated session keeps its owner; ordinary warm was not started");
        }
        let recheck = command.payload.get("recheck_native_id");
        if let Some(expected) = recheck {
            if session.provider != "codex" || expected.as_str().is_none_or(str::is_empty)
                || expected.as_str() != session.native_session_id.as_deref() {
                return self.reject(command, "stale_binding", "the native conversation address has changed");
            }
        }
        if session.context_lost_reason == "codex_rollout_missing" && recheck.is_none() {
            let mut receipt = CommandReceipt::accepted(&command.request_id, &command.op, self.seq, "Файл беседы отсутствует. Ожидается выбор пользователя.");
            receipt.result = serde_json::json!({"prepared":[],"cause":"codex_rollout_missing","sent":false});
            return receipt;
        }
        if let Err(error) = self.ensure_backend_for_binding(&id, false) {
            return self.reject(command, "native_unavailable", error);
        }
        let mut prepared=vec![id.clone()];let mut omitted=Vec::new();
        let cwd=match self.session_cwd(&id){Ok(v)=>v,Err(e)=>return self.reject(command,"scope_rejected",e)};
        if command.payload.get("prewarm_others").and_then(|v|v.as_bool())==Some(true) {
            for provider in crate::model::PROVIDERS {
                if provider==session.provider.as_str(){continue;}
                match self.prepare_provider(provider,&cwd) {
                    Ok(())=>prepared.push(format!("provider:{provider}")),Err(e)=>omitted.push(format!("{provider}:{e}")),
                }
            }
        }
        let mut receipt = CommandReceipt::accepted(&command.request_id, &command.op, self.seq.saturating_add(1), "prepare started; no model turn");
        receipt.result = serde_json::json!({"prepared": prepared, "omitted": omitted, "auth_ready": false});
        receipt
    }

    fn command_continue(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let request: presentation::ContinueRequest=match serde_json::from_value(command.payload.clone()) {
            Ok(v)=>v, Err(_)=>return self.reject(command,"invalid_argument","continue requires kind and numeric basis_revision"),
        };
        let Some(id)=session_id_from(command) else { return self.reject(command,"invalid_argument","session_id missing"); };
        let Some(source)=self.state.session(&id) else { return self.reject(command,"not_found","session not found"); };
        let source_basis=source.recovery_basis;
        if source.is_work() { return self.reject(command,"unsupported","private coordinated recovery retains its control owner; it cannot become an ordinary chat"); }
        if source_basis!=request.basis_revision { return self.reject(command,"stale_revision","recovery facts changed; inspect them before a new choice"); }
        let running=self.live.get(&id).is_some_and(|v| v.busy());
        let observed=source.observed_recovery(running).to_string();
        if request.kind=="reattach" {
            if observed!="running" || !self.live.get(&id).is_some_and(|l|l.backend.is_some()) {
                return self.reject(command,"not_available","no live owned attempt to reattach");
            }
            let mut receipt=CommandReceipt::accepted(&command.request_id,&command.op,self.seq,"same live attempt attached; no prompt");
            receipt.result=serde_json::json!({"kind":"reattach","outcome":"attached","session_id":id,"sent":false,"runtime":self.runtime_view(&id)});
            return receipt;
        }
        if request.kind=="inspect" {
            let inspect=self.session_inspect(command);
            if inspect.outcome!="accepted" { return inspect; }
            let mut receipt=CommandReceipt::accepted(&command.request_id,&command.op,self.seq,"current recovery facts inspected; unknown effects are not replayed");
            receipt.result=serde_json::json!({"kind":"inspect","outcome":"inspected","session_id":id,"sent":false,"basis_revision":source_basis,"observed_state":observed,"view":inspect.result});
            return receipt;
        }
        if request.kind!="new_linked" { return self.reject(command,"unsupported","choose explicit new_linked to prepare a safe continuation context; no automatic native replay"); }
        if observed=="running" { return self.reject(command,"busy","the old attempt remains owned; reattach or stop it first"); }
        if !matches!(observed.as_str(),"unknown"|"interrupted") { return self.reject(command,"not_available","there is no unfinished context to continue"); }
        let project_id=self.state.project_of_session(&id).map(|p|p.id.clone());
        let attempt=source.messages.iter().rev().find_map(|m|m.id.strip_prefix("user-").map(str::to_string));
        let (text,truncated)=linked_reference(source);
        let reference=crate::model::LinkedContext { origin:"linked_history".into(),source_session_id:id.clone(),
            source_attempt_id:attempt.clone(),source_recovery_basis:source_basis,sha256:sha256(&text),text,truncated,created_at:now_ms() };
        let mut linked=Session::new(&source.provider,&format!("Продолжение · {}",short_chars(&source.display_title(),60)));
        linked.model=source.model.clone(); linked.effort=source.effort.clone();
        // Mode, native binding, grants and trust deliberately start fresh.
        linked.linked_context=Some(reference.clone());
        let linked_id=linked.id.clone();
        let undo=(source.continuation_kind.clone(),source.continuation_outcome.clone(),source.continuation_attempt.clone(),source.continuation_linked.clone(),source_basis,source.updated_at);
        let previous_index=self.state.index_revision;
        if project_id.is_none() {
            match create_scratch(&self.home,&linked_id) { Ok(path)=>linked.scratch_path=path.to_string_lossy().into_owned(),
                Err(e)=>return self.reject(command,"storage_failed",e) }
        }
        let mut notice=ChatMessage::new("notice","FRACTAL",&format!("Контекст продолжения подготовлен из сессии {}. Предыдущие неизвестные действия не повторены. Новый запрос отправляется явно.",source.display_title()));
        notice.meta=serde_json::json!({"origin":"linked_history","source_session_id":id,"source_attempt_id":attempt,"reference_sha256":reference.sha256,"truncated":reference.truncated}).to_string();
        linked.messages.push(notice);
        let scratch=(!linked.scratch_path.is_empty()).then(||PathBuf::from(&linked.scratch_path));
        if let Some(project_id)=&project_id {
            self.state.projects.iter_mut().find(|p|&p.id==project_id).unwrap().sessions.insert(0,linked);
        } else { self.state.unbound_sessions.insert(0,linked); }
        if let Some(original)=self.state.session_mut(&id) {
            original.continuation_kind="new_linked".into(); original.continuation_outcome="context_prepared".into();
            original.continuation_attempt=attempt.clone().unwrap_or_default(); original.continuation_linked=linked_id.clone();
            original.recovery_basis=original.recovery_basis.saturating_add(1);
        }
        self.state.index_revision=self.state.index_revision.saturating_add(1);
        self.dirty=true;
        if let Err(error)=self.save_state() {
            if let Some(project_id)=&project_id {self.state.projects.iter_mut().find(|p|&p.id==project_id).unwrap().sessions.retain(|s|s.id!=linked_id);}
            else {self.state.unbound_sessions.retain(|s|s.id!=linked_id);}
            if let Some(original)=self.state.session_mut(&id) {
                original.continuation_kind=undo.0;original.continuation_outcome=undo.1;original.continuation_attempt=undo.2;original.continuation_linked=undo.3;original.recovery_basis=undo.4;original.updated_at=undo.5;
            }
            self.state.index_revision=previous_index;
            if let Some(path)=scratch {let _=std::fs::remove_dir(path);}
            return self.reject(command,"storage_failed",error);
        }
        let mut receipt=CommandReceipt::accepted(&command.request_id,&command.op,self.seq.saturating_add(1),"контекст продолжения подготовлен; модель не запускалась");
        receipt.result=serde_json::json!({"kind":"new_linked","outcome":"context_prepared","session_id":linked_id,"linked_id":linked_id,
            "source_session_id":id,"source_attempt_id":attempt,"source_attempt":attempt.clone().unwrap_or_default(),
            "basis_revision":self.state.session(&id).map(|s|s.recovery_basis).unwrap_or(source_basis),"sent":false,"replayable":false});
        receipt
    }

    fn command_viewer_save(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let Some(expected) = command.payload.get("expected_revision").and_then(|v| v.as_u64()) else {
            return self.reject(command, "invalid_argument", "expected_revision is required");
        };
        if self.state.presentation.revision != expected {
            return self.reject(command, "stale_revision", "viewer revision changed; the saved view was not overwritten");
        }
        let open = match command.payload.get("open_sessions").and_then(|v| v.as_array()) {
            Some(items) => items.iter().filter_map(|v| v.as_str().map(str::to_string)).collect::<Vec<_>>(),
            None => return self.reject(command, "invalid_argument", "open_sessions is required"),
        };
        if open.iter().any(|id| self.state.session(id).is_none()) {
            return self.reject(command, "not_found", "viewer lists an unknown session; nothing was created");
        }
        let selected_session = match command.payload.get("selected_session") {
            Some(serde_json::Value::Null) | None => None,
            Some(serde_json::Value::String(id)) if self.state.session(id).is_some() => Some(id.clone()),
            _ => return self.reject(command, "not_found", "selected session is unknown"),
        };
        let selected_project = match command.payload.get("selected_project") {
            Some(serde_json::Value::Null) | None => None,
            Some(serde_json::Value::String(id)) if self.state.projects.iter().any(|p| &p.id == id) => Some(id.clone()),
            _ => return self.reject(command, "not_found", "selected project is unknown"),
        };
        self.state.presentation.open_sessions = open;
        self.state.presentation.selected_session = selected_session;
        self.state.presentation.selected_project = selected_project;
        self.state.presentation.revision = self.state.presentation.revision.saturating_add(1);
        self.dirty = true;
        if let Err(e) = self.save_state() { return self.reject(command, "storage_failed", e); }
        let mut receipt = CommandReceipt::accepted(&command.request_id, &command.op, self.seq.saturating_add(1), "default view saved");
        receipt.result = serde_json::json!({"revision": self.state.presentation.revision});
        receipt
    }

    fn command_draft(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let request:presentation::DraftSetRequest=match serde_json::from_value(command.payload.clone()) {
            Ok(v)=>v,Err(_)=>return self.reject(command,"invalid_argument","draft requires text, numeric revision and String client_edit_id"),
        };
        let Some(id)=session_id_from(command) else { return self.reject(command,"invalid_argument","session_id missing"); };
        if request.client_edit_id.is_empty() || request.client_edit_id.len()>160 { return self.reject(command,"invalid_argument","client_edit_id must be 1..160 bytes"); }
        if request.text.chars().count()>PROMPT_LIMIT_CHARS { return self.reject(command,"too_large","draft exceeds its text budget"); }
        let Some(session)=self.state.session(&id) else { return self.reject(command,"not_found","session not found"); };
        if session.draft_revision!=request.expected_draft_revision { return self.reject(command,"stale_revision","a newer draft is already stored"); }
        if let Some(refs)=&request.attachment_refs {
            if refs.iter().any(|r|!session.attachments.iter().any(|a|crate::attachments::to_ref(a)==*r)) {
                return self.reject(command,"stale_attachment","draft contains an unaccepted attachment revision");
            }
        }
        let changed=session.draft!=request.text || session.draft_edit_id!=request.client_edit_id;
        if changed {
            let before=session.clone();
            let session=self.state.session_mut(&id).unwrap();
            let Some(revision)=session.draft_revision.checked_add(1) else {return self.reject(command,"revision_exhausted","draft revision is exhausted");};
            session.draft=request.text; session.draft_revision=revision;
            session.draft_edit_id=request.client_edit_id.clone(); session.draft_restore_guard=None;
            session.updated_at=now_ms(); self.dirty=true;
            if let Err(error)=self.save_state() { *self.state.session_mut(&id).unwrap()=before; return self.reject(command,"storage_failed",error); }
        }
        let mut receipt=CommandReceipt::accepted(&command.request_id,&command.op,self.seq.saturating_add(1),"draft saved");
        receipt.result=serde_json::to_value(DraftAck{session_id:id.clone(),draft_revision:self.state.session(&id).unwrap().draft_revision,client_edit_id:request.client_edit_id,cleared:false}).unwrap();
        receipt
    }

    fn command_config(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        if let Err((code, message)) = validate_config_fields(&command.payload) {
            return self.reject(command, code, message);
        }
        let trust_update = match command.payload.get("session_trust") {
            Some(value) => match value.as_bool() {
                Some(value) => Some(value),
                None => return self.reject(command, "invalid_argument", "session_trust must be a boolean"),
            },
            None => None,
        };
        let mut native_payload = command.payload.clone();
        if let Some(fields) = native_payload.as_object_mut() { fields.remove("session_trust"); }
        let request:presentation::ChatConfigRequest=match serde_json::from_value(native_payload) {
            Ok(v)=>v,Err(_)=>return self.reject(command,"invalid_argument","config payload types/fields are invalid"),
        };
        let Some(id) = session_id_from(command) else {
            return self.reject(command, "invalid_argument", "session_id missing");
        };
        if self.state.session(&id).map(Session::is_work).unwrap_or(false) {
            return self.reject(command, "unsupported", "coordinated work mode has frozen primary/worker config");
        }
        let Some(expected) = command.payload.get("expected_config_revision").and_then(|v| v.as_u64()) else {
            return self.reject(command, "invalid_argument", "expected_config_revision is required");
        };
        let busy = self.state.session(&id).is_some_and(|s| s.in_flight.is_some()) || self.live.get(&id).is_some_and(|l| l.busy());
        if busy {
            return self.reject(command, "busy", "actor is busy; this attempt keeps its settings");
        }
        let Some(session) = self.state.session(&id).cloned() else {
            return self.reject(command, "not_found", "session not found");
        };
        if session.config_revision != expected {
            return self.reject(command, "stale_revision", "config revision changed before this request");
        }
        let catalog = self.selected_live(&id).map(|l| l.catalog.clone()).unwrap_or_default();
        let mut model = session.model.clone();
        let mut effort = session.effort.clone();
        let mut mode = session.requested_mode.clone();
        if let Some(value) = command.payload.get("model").and_then(|v| v.as_str()) {
            if !catalog.models.iter().any(|m| m.id == value) {
                return self.reject(command, "unsupported", "model is not in the provider-reported catalog");
            }
            model = value.to_string();
        }
        if let Some(wanted)=request.effort.as_deref() {
            // Effort options belong to the selected model. An empty list is
            // unknown/unsupported for that model, never the provider aggregate.
            let efforts = catalog.models.iter().find(|m| m.id == model).map(|m| m.efforts.clone()).unwrap_or_default();
            let default_effort = catalog.models.iter().find(|m| m.id == model).map(|m| m.default_effort.as_str()).unwrap_or("");
            match presentation::confirmed_effort(&efforts, default_effort, wanted) {
                Some(value) => effort = value,
                None => return self.reject(command, "unsupported", "effort is not offered for this model"),
            }
        }
        if let Some(value)=request.mode.as_deref() {
            if !self.mode_request_supported(&id, &session.provider, value) {
                let reason = self.live.get(&id).map(|live| live.mode_route.as_str()).unwrap_or("");
                let detail = if reason.is_empty() {
                    "requested mode has no verified adapter effect"
                } else {
                    "requested mode is not an advertised supported route"
                };
                return self.reject(command, "unsupported", detail);
            }
            mode = value.to_string();
        }
        let Some(target) = self.state.session_mut(&id) else {
            return self.reject(command, "not_found", "session not found");
        };
        target.model = model.clone();
        target.effort = effort.clone();
        target.requested_mode = mode.clone();
        if let Some(trust) = trust_update { target.session_trust = trust; }
        target.config_revision = target.config_revision.saturating_add(1);
        target.updated_at = now_ms();
        let revision = target.config_revision;
        if let Err(e)=self.save_state() {
            if let Some(target)=self.state.session_mut(&id) {
                target.model=session.model;target.effort=session.effort;target.requested_mode=session.requested_mode;
                target.session_trust=session.session_trust;
                target.config_revision=session.config_revision;target.updated_at=session.updated_at;
            }
            return self.reject(command,"storage_failed",e);
        }
        if let Some(live) = self.live.get_mut(&id).filter(|live| (live.binding_provider.is_empty() || live.binding_provider == session.provider)
            && (request.model.is_some() || request.effort.is_some() || request.mode.is_some())) {
            live.config_pending = true;
            if !mode.is_empty()&&mode==live.effective_mode {live.binding_policy=mode.clone();}
            if let Some(backend)=&live.backend {
                if request.mode.is_some() && !mode.is_empty() && matches!(live.mode_route.as_str(),"session/set_mode"|"session/set_config_option") {
                    live.mode_pending=backend.send(NativeCommand::SetMode { mode_id: mode.clone() });
                }
                backend.send(NativeCommand::SetConfig { model: model.clone(), effort: effort.clone() });
                backend.send(NativeCommand::ModelSelected { model: model.clone() });
            }
        }
        let mut receipt = CommandReceipt::accepted(&command.request_id, &command.op, self.seq.saturating_add(1), "next-turn config accepted");
        receipt.result = serde_json::to_value(self.config_view(&id)).unwrap_or(serde_json::json!({"revision": revision}));
        receipt
    }


    /// Bounded prior-conversation payload for both dsh first-input paths: the
    /// first ordinary send after a switch and the first child-driven input.
    /// User text is carried only when its own row shows the native turn began
    /// (`done`, set on TurnStarted); unconfirmed, stopped or failed input is
    /// local to the user's tab and draft and is never forwarded. An empty
    /// history never blocks a new explicit input.
    fn switch_continuation(session: &crate::model::Session) -> String {
        const BODY_LIMIT: usize = 1_200;
        const TOTAL_LIMIT: usize = 7_000;
        let mut lines: Vec<String> = Vec::new();
        let mut used = 0usize;
        for message in session.messages.iter().rev() {
            let label = match message.role.as_str() {
                "you" if message.status == "done" => "ВЫ",
                "assistant" => "АГЕНТ",
                _ => continue,
            };
            let body = message.body.trim();
            if body.is_empty() { continue; }
            let mut text: String = body.chars().take(BODY_LIMIT).collect();
            if body.chars().count() > BODY_LIMIT { text.push('…'); }
            let line = format!("{label}: {text}");
            used += line.chars().count() + 1;
            lines.push(line);
            if used >= TOTAL_LIMIT { break; }
        }
        if lines.is_empty() { return String::new(); }
        lines.reverse();
        let mut context = String::from("[Контекст продолжения этой логической сессии после проверенного переключения адаптера. Ниже — только её собственная история; нативная нить Codex не переносится и её адрес не передаётся. Продолжи незавершённую работу, не переспрашивая уже решённое.]\n");
        for line in lines { context.push_str(&line); context.push('\n'); }
        context
    }

    fn first_dsh_context(session: Option<&crate::model::Session>) -> &str {
        session
            .filter(|session| session.provider == "dsh" && session.native_session_id.is_none())
            .and_then(|session| session.switch_origin.as_ref())
            .map(|origin| origin.continuation.as_str())
            .unwrap_or("")
    }

    fn command_restart_native(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let Some(id) = session_id_from(command) else {
            return self.reject(command, "invalid_argument", "session_id missing");
        };
        let Some(session) = self.state.session(&id) else {
            return self.reject(command, "not_found", "session not found");
        };
        let expected = command.payload.get("expected_native_id").and_then(|v| v.as_str());
        if expected.is_none_or(str::is_empty) || expected != session.native_session_id.as_deref() {
            return self.reject(command, "stale_binding", "the native conversation address has changed");
        }
        if command.payload.get("confirm_new_context").and_then(|v| v.as_bool()) != Some(true)
            || session.is_work() || session.provider != "codex" || session.context_lost_reason != "codex_rollout_missing" {
            return self.reject(command, "not_available", "a confirmed missing Codex conversation and explicit consent are required");
        }
        if session.in_flight.is_some()
            || self.state.works.iter().any(|work| work.session_id == id && (work.terminal_at_ms.is_none() || work.delivery_state == "pending"))
            || self.retained.get(&id).is_some_and(|owner| owner.owned_scope_unresolved())
            || self.live.get(&id).is_some_and(|l| l.busy() || l.backend.is_some() || l.native_restart_pending
                || l.input_lease != "gui" || l.e1_fence.is_closing()) {
            return self.reject(command, "busy", "the current native binding is in use");
        }
        if !self.current_client_valid_for(&id) {
            return self.reject(command, "stale_client", "input belongs to another GUI client");
        }
        if let Err(error) = self.bind_gui_owner(&id) {
            return self.reject(command, "lease_held", error);
        }
        // Keep the durable address until thread/start confirms a new native ID.
        if let Err(error) = self.ensure_backend_for_binding(&id, true) {
            return self.reject(command, "native_unavailable", error);
        }
        if let Some(live) = self.live.get_mut(&id) { live.native_restart_pending = true; }
        let mut receipt = CommandReceipt::accepted(&command.request_id, &command.op, self.seq.saturating_add(1), "Подготовка нового контекста Codex в этой вкладке.");
        receipt.result = serde_json::json!({"session_id":id,"binding":"preparing","sent":false});
        receipt
    }

    fn command_switch_provider(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let Some(id) = session_id_from(command) else {
            return self.reject(command, "invalid_argument", "session_id missing");
        };
        let target = command.payload.get("provider").and_then(|value| value.as_str()).unwrap_or("").trim().to_ascii_lowercase();
        if target.is_empty() {
            return self.reject(command, "invalid_argument", "provider is required");
        }
        if !crate::model::PROVIDERS.contains(&target.as_str()) {
            return self.reject(command, "invalid_argument", format!("unknown provider {target:?}"));
        }
        let Some(session) = self.state.session(&id).cloned() else {
            return self.reject(command, "not_found", "session not found");
        };
        if session.is_work() {
            return self.reject(command, "unsupported", "coordinated work keeps its immutable origin; ordinary input can start a separate session");
        }
        if session.provider == target {
            let mut receipt = CommandReceipt::accepted(&command.request_id, &command.op, self.seq.saturating_add(1), "provider already selected; nothing changed");
            receipt.result = serde_json::json!({
                "session_id": id,
                "provider": session.provider,
                "native_session_id": session.native_session_id,
                "changed": false,
            });
            return receipt;
        }
        if !(session.provider == "codex" && target == "dsh") {
            return self.reject(command, "unsupported", format!("only the verified codex -> dsh switch exists; {} -> {target} has no verified route; binding unchanged", session.provider));
        }
        if session.in_flight.is_some() || self.live.get(&id).is_some_and(|live| live.busy()) {
            return self.reject(command, "busy", "a native turn is pending or active; finish it or confirm Stop first; binding unchanged");
        }
        if self.live.get(&id).is_some_and(|live| live.cleanup_pending) {
            return self.reject(command, "busy", "the old possibly-sent attempt still owns cleanup; inspect that exact attempt first; binding unchanged");
        }
        // The dsh launch reproduces the confirmed Codex scope exactly: read-only
        // over this workspace, or a write confined to this one workspace
        // directory. Anything else — extra roots, unbounded access, a binding
        // whose scope was never confirmed — is refused before the binding
        // moves, and the Codex lane stays usable exactly as it was.
        let Some((scope, scope_confirmed)) = self.live.get(&id).map(|live| (live.scope_kind.clone(), live.scope_confirmed)) else {
            return self.reject(command, "unsupported", "no live Codex binding confirms this session's scope; dsh rights would be guessed; binding unchanged");
        };
        let cwd = match self.session_cwd(&id) {
            Ok(cwd) => cwd,
            Err(error) => return self.reject(command, "unsupported", format!("{error}; binding unchanged")),
        };
        let scope = match &scope {
            ScopeKind::ReadOnly { root } => crate::dsh_native::ConfirmedScope::ReadOnly { root },
            ScopeKind::Limited { roots } => crate::dsh_native::ConfirmedScope::Limited { roots },
            ScopeKind::Unbounded => crate::dsh_native::ConfirmedScope::Unbounded,
        };
        let rights = match crate::dsh_native::request_for_confirmed_scope(scope, scope_confirmed, Path::new(&cwd)) {
            Ok(rights) => rights,
            Err(reason) => return self.reject(command, "unsupported", format!("{reason}; binding unchanged")),
        };
        let (executable, profile) = crate::backend::provider_identity(&target);
        if executable.is_empty() || !Path::new(&executable).is_file() {
            return self.reject(command, "native_unavailable", format!("dsh CLI is not installed at {executable:?}; {} binding unchanged", session.provider));
        }
        let continuation = Self::switch_continuation(&session);
        let continuation_chars = continuation.chars().count();
        let origin_provider = session.provider.clone();
        let origin_native = session.native_session_id.clone();
        let origin_mode = session.requested_mode.clone();
        let origin_model = session.model.clone();
        let origin_effort = session.effort.clone();
        let Some(target_session) = self.state.session_mut(&id) else {
            return self.reject(command, "not_found", "session not found");
        };
        if let Some(native) = origin_native.clone() {
            if !target_session.native_thread_history.contains(&native) {
                target_session.native_thread_history.push(native);
            }
        }
        target_session.provider = target.clone();
        // The Codex thread address stops being current here. It survives only
        // as the readable origin receipt and is never handed to dsh.
        target_session.native_session_id = None;
        target_session.native_binding_provisional = true;
        // A Codex-requested mode is not a verified dsh effect, and a Codex
        // model/effort is not a dsh setting. The active session clears all
        // three instead of claiming them; the origin record keeps them for a
        // rollback or a switch back.
        target_session.requested_mode = String::new();
        target_session.model = String::new();
        target_session.effort = String::new();
        // The launch preset is the mapped confirmed scope, carried in durable
        // state so the next ordinary send starts dsh with those exact rights.
        target_session.dsh_permission = Some(rights.preset.as_str().to_string());
        target_session.switch_origin = Some(crate::model::SwitchOrigin {
            provider: origin_provider.clone(),
            native_session_id: origin_native.clone(),
            requested_mode: origin_mode,
            model: origin_model,
            effort: origin_effort,
            continuation,
        });
        target_session.config_revision = target_session.config_revision.saturating_add(1);
        target_session.updated_at = now_ms();
        let revision = target_session.config_revision;
        if let Err(error) = self.save_state() {
            if let Some(target) = self.state.session_mut(&id) {
                target.provider = session.provider.clone();
                target.native_session_id = session.native_session_id.clone();
                target.native_binding_provisional = session.native_binding_provisional;
                target.switch_origin = session.switch_origin.clone();
                target.native_thread_history = session.native_thread_history.clone();
                target.requested_mode = session.requested_mode.clone();
                target.model = session.model.clone();
                target.effort = session.effort.clone();
                target.dsh_permission = session.dsh_permission.clone();
                target.config_revision = session.config_revision;
                target.updated_at = session.updated_at;
            }
            return self.reject(command, "storage_failed", error);
        }
        // The old Codex backend stays live and untouched: it is the exact
        // usable binding a definite failure of the first dsh candidate still
        // restores. It is dropped only once dsh confirms its own native id.
        let mut receipt = CommandReceipt::accepted(&command.request_id, &command.op, self.seq.saturating_add(1), "dsh prepared; the next explicit input carries the continuation context and confirms its own native id");
        receipt.result = serde_json::json!({
            "session_id": id,
            "provider": target,
            "changed": true,
            "binding": "prepared",
            "native_session_id": serde_json::Value::Null,
            "origin_provider": origin_provider,
            "origin_native_session_id": origin_native,
            "origin_requested_mode": session.requested_mode,
            "origin_model": session.model,
            "origin_effort": session.effort,
            "mode_contract": format!("{}/never", rights.preset.as_str()),
            "executable": executable,
            "profile": profile,
            "continuation_chars": continuation_chars,
            "config_revision": revision,
        });
        receipt
    }

    fn command_native(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let Some(id) = session_id_from(command) else {
            return self.reject(command, "invalid_argument", "session_id missing");
        };
        let request:presentation::NativeCommandRequest=match serde_json::from_value(command.payload.clone()) {
            Ok(v)=>v,Err(_)=>return self.reject(command,"invalid_argument","native command requires command_id, arguments, expected_config_revision"),
        };
        let name=request.command_id.as_str();
        let arguments = command.payload.get("arguments").and_then(|v| v.as_str()).unwrap_or("");
        if !crate::bounded::safe_component(name) || name.contains(' ') {
            return self.reject(command, "invalid_argument", "native command name is not an offered identifier");
        }
        if arguments.len() > 4000 || arguments.contains(['\n', '\r']) {
            return self.reject(command, "invalid_argument", "native command arguments are not a single typed line");
        }
        let Some(expected) = command.payload.get("expected_config_revision").and_then(|v| v.as_u64()) else {
            return self.reject(command, "invalid_argument", "expected_config_revision is required");
        };
        let Some(session) = self.state.session(&id).cloned() else {
            return self.reject(command, "not_found", "session not found");
        };
        if session.config_revision != expected {
            return self.reject(command, "stale_revision", "config revision changed; command was not sent");
        }
        if session.in_flight.is_some() || self.live.get(&id).is_some_and(|live| live.busy()) {
            return self.reject(command, "busy", "actor is busy; command was not sent");
        }
        let status = self.live.get(&id).map(|live| live.commands_status.clone()).unwrap_or_else(|| "unknown".into());
        if status != "available" {
            return self.reject(command, "unsupported", format!("native command dispatch is {status}; no command was invented or sent"));
        }
        let offered = self.live.get(&id).and_then(|live| live.commands.iter().find(|item| item.id == name && item.supported).cloned());
        let Some(_offered) = offered else {
            return self.reject(command, "unsupported", "command was not offered by this native session");
        };
        if let Err(error) = self.admit_ordinary(&id) {
            return self.reject(command, "busy", error);
        }
        let text = if arguments.is_empty() { format!("/{name}") } else { format!("/{name} {arguments}") };
        let mut send = command.clone();
        send.op = OP_CHAT_NATIVE.into();
        send.payload = serde_json::json!({
            "text": text,
            "expected_draft_revision": session.draft_revision,
            "expected_config_revision": expected,
            "client_edit_id": command.payload.get("client_edit_id").and_then(|v| v.as_str()).unwrap_or(""),
            "attachment_refs": [],
        });
        self.queue_chat(&send,false,true)
    }

    fn command_attachment_prepare(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let Some(id) = session_id_from(command) else {
            return self.reject(command, "invalid_argument", "session_id missing");
        };
        let Some(path) = command.payload.get("path").and_then(|v| v.as_str()) else {
            return self.reject(command, "invalid_argument", "attachment path is required");
        };
        let Some(session) = self.state.session(&id) else {
            return self.reject(command, "not_found", "session not found");
        };
        if session.attachments.len() >= 8 {
            return self.reject(command, "too_large", "attachment stage limit reached");
        }
        let revision = session.attachments.len() as u64 + 1;
        let staged = match crate::attachments::stage(&self.home, &id, Path::new(path), revision) {
            Ok(staged) => staged,
            Err(error) => {
                let code = if error.contains("exceeds") { "too_large" } else { "unsupported" };
                return self.reject(command, code, error);
            }
        };
        let public = crate::attachments::to_ref(&staged);
        let Some(session) = self.state.session_mut(&id) else {
            return self.reject(command, "not_found", "session not found");
        };
        session.attachments.push(staged);
        session.updated_at = now_ms();
        self.dirty = true;
        if let Err(e) = self.save_state() { return self.reject(command, "storage_failed", e); }
        let mut receipt = CommandReceipt::accepted(&command.request_id, &command.op, self.seq.saturating_add(1), "attachment staged; no prompt was sent");
        receipt.result = serde_json::to_value(public).unwrap_or(serde_json::Value::Null);
        receipt
    }

    fn command_attachment_remove(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let Some(id) = session_id_from(command) else {
            return self.reject(command, "invalid_argument", "session_id missing");
        };
        let Some(attachment_id) = command.payload.get("id").and_then(|v| v.as_str()) else {
            return self.reject(command, "invalid_argument", "attachment id is required");
        };
        let Some(revision) = command.payload.get("revision").and_then(|v| v.as_u64()) else {
            return self.reject(command, "invalid_argument", "attachment revision is required");
        };
        let Some(session) = self.state.session_mut(&id) else {
            return self.reject(command, "not_found", "session not found");
        };
        let Some(pos) = session.attachments.iter().position(|a| a.id == attachment_id && a.revision == revision) else {
            return self.reject(command, "not_found", "attachment revision is not staged");
        };
        if let Err(error) = crate::attachments::validate_record(&id, &session.attachments[pos]) {
            return self.reject(command, "stale_attachment", error);
        }
        let removed = session.attachments.remove(pos);
        session.updated_at = now_ms();
        if let Err(error) = crate::attachments::delete_staged(&self.home, &removed) {
            session.attachments.insert(pos, removed);
            return self.reject(command, "storage_failed", error);
        }
        self.dirty = true;
        CommandReceipt::accepted(&command.request_id, &command.op, self.seq.saturating_add(1), "staged attachment removed; source file was kept")
    }

    fn command_permission(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let Some(id)=session_id_from(command) else {return self.reject(command,"invalid_argument","session_id missing");};
        let Some(permission_id)=command.payload.get("permission_id").and_then(|v|v.as_str()) else {return self.reject(command,"invalid_argument","permission_id missing");};
        let Some(option)=command.payload.get("option_id").or_else(||command.payload.get("option")).and_then(|v|v.as_str()) else {return self.reject(command,"invalid_argument","exact option is required");};
        if !self.current_client_valid_for(&id) {return self.reject(command,"stale_client","approval belongs to another confirmed GUI client");}
        let Some(live)=self.selected_live(&id) else {return self.reject(command,"not_found","no live binding for the selected provider");};
        if live.input_lease != "gui" {return self.reject(command,"lease_held","native TUI owns approval and Stop");}
        if command.payload.get("connection_epoch").and_then(|v|v.as_u64())!=Some(live.connection_epoch) {return self.reject(command,"stale_connection","permission belongs to another native epoch");}
        let Some(request)=live.permissions.iter().find(|p|p.id==permission_id).cloned() else {return self.reject(command,"not_found","permission is not current");};
        if live.permission_replies.contains(permission_id) {return self.reject(command,"possibly_sent","this reply was admitted; outcome pending/unknown, no retry");}
        let Some(offered)=request.options.iter().find(|o|o.id==option) else {return self.reject(command,"invalid_argument","native did not offer this option");};
        let grants=offered.kind.starts_with("allow");
        let bridge_permission = live.bridge_permissions.get(permission_id).cloned();
        if grants {
            if live.cleanup_pending {return self.reject(command,"busy","unknown owned cleanup blocks new grants");}
            let candidate = admission::Claim {
                scope: admission::scope_unbounded(&id),
                owner: admission::ClaimOwner::own(),
                enforcement: admission::Enforcement::HostCooperative,
            };
            let others=match self.active_claims(&id){Ok(v)=>v,Err(e)=>return self.reject(command,"busy",e)};
            match admission::claims_conflict(&candidate,&others) {
                Ok(None)=>{},Ok(Some(e))=>return self.reject(command,"busy",format!("permission may expand scope: {}",claim_refusal_message(&e))),
                Err(e)=>return self.reject(command,"busy",e),
            }
        }
        if offered.kind=="allow_always" {
            let provider=self.state.session(&id).map(|s|s.provider.clone()).unwrap_or_default();
            // Codex's exact acceptForSession decision is session-scoped. For
            // any other provider allow_always does not prove where the choice
            // is persisted; stay fail-closed without assuming another protocol.
            let profile_unknown=!(provider=="codex"&&option=="acceptForSession");
            let already_restricted=self.state.native_scope_restrictions.contains(&provider);
            if profile_unknown&&!already_restricted {self.state.native_scope_restrictions.push(provider.clone());}
            let previous=self.state.session(&id).is_some_and(|s|s.permission_scope_expanded);
            if let Some(session)=self.state.session_mut(&id){session.permission_scope_expanded=true;self.dirty=true;}
            if let Err(error)=self.save_state() {
                if let Some(session)=self.state.session_mut(&id){session.permission_scope_expanded=previous;}
                if !already_restricted {self.state.native_scope_restrictions.retain(|p|p!=&provider);}
                return self.reject(command,"storage_failed",error);
            }
        }
        if let Some((key, method)) = bridge_permission {
            let result = match method.as_str() {
                "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                    serde_json::json!({"decision": option})
                }
                _ => return self.reject(command, "unsupported", "bridge approval method has no exact GUI result mapping"),
            };
            let admitted = self.live.get(&id)
                .and_then(|live| live.bridge.as_ref())
                .is_some_and(|bridge| bridge.permission_result(&key, result));
            if !admitted { return self.reject(command, "native_unavailable", "bridge permission reply was not admitted"); }
            if grants {
                if let Some(live) = self.live.get_mut(&id) { live.scope_expanded = true; }
            }
            if let Some(live) = self.live.get_mut(&id) { live.permission_replies.insert(permission_id.into()); }
            return CommandReceipt::accepted(&command.request_id,&command.op,self.seq.saturating_add(1),"exact bridge permission submitted; native outcome pending");
        }
        let live=self.live.get_mut(&id).unwrap();
        let admitted=live.backend.as_ref().is_some_and(|b|b.send(NativeCommand::Permission{id:permission_id.into(),option:option.into()}));
        if !admitted {return self.reject(command,"native_unavailable","permission reply was not admitted");}
        if grants {live.scope_expanded=true;}
        live.permission_replies.insert(permission_id.into());
        CommandReceipt::accepted(&command.request_id,&command.op,self.seq.saturating_add(1),"exact offered permission submitted; native outcome pending")
    }

}

fn request_id_key(record: &ReceiptRecord) -> &str {
    &record.request_id
}

impl Host {
    fn ensure_backend(&mut self, session_id: &str) -> Result<(), String> {
        if self.state.session(session_id).is_some_and(|s| s.context_lost_reason == "codex_rollout_missing") {
            return Err("codex_rollout_missing".into());
        }
        self.ensure_backend_for_binding(session_id, false)
    }

    fn ensure_backend_for_binding(&mut self, session_id: &str, restart_missing: bool) -> Result<(), String> {
        if self.live.get(session_id).is_some_and(|l|l.cleanup_pending) {
            return Err("the old possibly-sent actor still owns cleanup; inspect or stop that exact attempt".into());
        }
        let Some(session) = self.state.session(session_id).cloned() else {
            return Err("session not found".into());
        };
        if session.is_work() {
            return Ok(());
        }
        let resume = if restart_missing { None } else { session.native_resume_id()?.map(str::to_owned) };
        let (executable, profile) = crate::backend::provider_identity(&session.provider);
        if session.provider == "grok" {
            crate::backend::check_grok_binding(&executable, session.native_session_id.as_deref())?;
            if let Some(id) = session.native_session_id.as_deref() {
                if self.state.iter_sessions().any(|other| other.id != session_id && other.provider == "grok"
                    && other.native_session_id.as_deref().is_some_and(|other_id| other_id.eq_ignore_ascii_case(id)))
                {
                    return Err("UUID Grok CLI привязан к нескольким вкладкам. Продолжение отклонено.".into());
                }
            }
        }
        if !self.live.contains_key(session_id) {
            self.live.insert(session_id.to_string(), LiveSession::new(&self.home, self.e1_memory_epoch.clone(), self.e1_gate.clone()));
        }
        let cwd = self.session_cwd(session_id)?;
        let policy = if session.requested_mode.is_empty() { "unspecified".to_string() } else { session.requested_mode.clone() };
        let native_id = session.native_session_id.clone().unwrap_or_default();
        if self.live.get(session_id).is_some_and(|live| live.backend.is_some()) {
            let compatible = self.live.get(session_id).is_some_and(|live| {
                live.binding_provider == session.provider
                    && live.binding_cwd == cwd
                    && live.binding_policy == policy
                    && live.binding_executable == executable
                    && live.binding_profile == profile
                    && (live.binding_native.is_empty() || native_id.is_empty() || live.binding_native == native_id)
            });
            if compatible {
                if let Some(live) = self.live.get_mut(session_id) {
                    if !live.busy() { live.idle_since = Some(Instant::now()); }
                }
                return Ok(());
            }
            let live = self.live.get(session_id).expect("existing backend");
            let pinned = actor_pinned(session_id, self.work_session.as_deref(), session.is_work(), live);
            let prepared_switch = session.provider == "dsh"
                && live.binding_provider == "codex"
                && session.switch_origin.as_ref().is_some_and(|origin|
                    origin.provider == "codex" && origin.native_session_id.is_some());
            if live.busy() || (pinned && !prepared_switch) {
                return Err("pinned actor keeps its cwd/profile/policy binding".into());
            }
            if prepared_switch && (pinned || live.native_user_started) {
                self.retain_backend(session_id).map_err(|refusal| refusal.to_string())?;
            } else {
                self.check_retained_owner(session_id).map_err(|refusal| refusal.to_string())?;
                self.drop_backend(session_id);
            }
        }
        self.expire_idle_actors(Instant::now());
        let used = self.live.values().filter(|live| live.backend.is_some()).count()+self.warm.len()+self.retained.len();
        if used >= MAX_ORDINARY_ACTORS && !self.warm.is_empty() && !self.warm.contains_key(&session.provider) {
            if let Some(victim)=self.warm.keys().next().cloned(){self.warm.remove(&victim);}
        }
        if self.live.values().filter(|l|l.backend.is_some()).count()+self.warm.len()+self.retained.len() >= MAX_ORDINARY_ACTORS && !self.warm.contains_key(&session.provider) {
            let victim = self.live.iter().find(|(id, live)| {
                id.as_str() != session_id && live.backend.is_some()
                    && !actor_pinned(id, self.work_session.as_deref(), self.state.session(id).is_some_and(|s| s.is_work()), live)
            }).map(|(id, _)| id.clone());
            match victim {
                Some(id) => self.drop_backend(&id),
                None => return Err("actor budget is full and every actor is pinned".into()),
            }
        }
        let warm=self.warm.remove(&session.provider).filter(|w|w.cwd==cwd&&w.executable==executable&&w.profile==profile);
        let mut warmed=None;
        let (backend,rx)=if let Some(w)=warm {
            warmed=Some((w.native_epoch,w.catalog,w.capabilities,w.created));
            if !w.backend.send(NativeCommand::Bind{model:session.model.clone(),effort:session.effort.clone(),resume:resume.clone()}) {return Err("prepared actor refused binding".into());}
            (w.backend,w.events)
        } else {
            let (tx,rx)=crate::backend::event_channel();let backend=(self.backend_factory)(self.home.clone(),tx);
            if !backend.send(NativeCommand::Connect{provider:session.provider.clone(),cwd:normalize_windows_path(Path::new(&cwd)).to_string_lossy().into_owned(),model:session.model.clone(),effort:session.effort.clone(),resume:resume.clone(),permission:session.dsh_launch_permission().map(str::to_owned)}) {
                backend.shutdown();
                if let Err(why) = self.rollback_prepared_switch(session_id) {
                    return Err(format!("native connect refused; rollback: {why}"));
                }
                return Err("native connect was not admitted".into());
            }
            (backend,rx)
        };
        let Some(live) = self.live.get_mut(session_id) else {
            return Err("live session vanished".into());
        };
        if let Some((epoch,catalog,capabilities,started))=warmed {
            live.native_epoch=epoch;live.catalog=catalog;live.capabilities=capabilities;live.spawn_started=Some(started);
        }
        live.backend = Some(backend);
        live.events = Some(rx);
        live.backend_started = true;
        live.connected = false;
        live.connection_epoch = live.connection_epoch.saturating_add(1);
        live.diagnostic = None;
        live.binding_provider = session.provider.clone();
        live.binding_cwd = cwd;
        live.binding_policy = policy;
        live.binding_executable = executable;
        live.binding_profile = profile;
        if session.provider == "grok" {
            live.binding_native = resume.unwrap_or_default();
        }
        live.scope_kind = ScopeKind::Unbounded;
        live.scope_confirmed = false;
        live.scope_reason.clear();
        live.phase = "preparing".into();
        live.idle_since = None;
        live.spawn_started = Some(Instant::now());
        live.commands_status = "unknown".into();
        live.status = format!("Подключение {}…", session.provider);
        Ok(())
    }

    fn check_retained_owner(&self, session_id: &str) -> Result<(), RetainRefusal> {
        if let Some(previous) = self.retained.get(session_id).filter(|live| live.owned_scope_unresolved()) {
            return Err(RetainRefusal::PriorOwnerUnsettled {
                session_id: session_id.into(),
                active: previous.owned_active,
                baseline: previous.owned_baseline,
            });
        }
        Ok(())
    }

    /// Move the finished primary's whole live owner into the retained slot and
    /// give the same logical session a fresh owner for the new provider. The
    /// old Receiver travels with it, so its queue stays open and its native
    /// job keeps running; its roots and owned scope stay in that object.
    ///
    /// This is custody, not replacement: an earlier retained owner that still
    /// holds real processes is refused by name and nothing moves.
    fn retain_backend(&mut self, session_id: &str) -> Result<(), RetainRefusal> {
        self.check_retained_owner(session_id)?;
        let Some(old) = self.live.remove(session_id) else { return Ok(()) };
        if let Some(previous) = self.retained.insert(session_id.to_string(), old) {
            if let Some(backend) = previous.backend { let _ = backend.shutdown(); }
        }
        self.live.insert(session_id.to_string(), LiveSession::new(&self.home, self.e1_memory_epoch.clone(), self.e1_gate.clone()));
        Ok(())
    }

    /// Polls retained owners for their own lifecycle only. Their events never
    /// reach the active session's turn: no old text, permission or addressed
    /// result can be replayed into the new primary. A real 8->7 census, or a
    /// queue observed closed after it was fully drained, is the only release,
    /// and it shuts that exact actor down.
    fn poll_retained(&mut self) {
        let mut release = Vec::new();
        for (id, live) in self.retained.iter_mut() {
            let mut queue_dead = false;
            if let Some(events) = live.events.as_mut() {
                loop {
                    match events.try_recv() {
                        Ok(NativeEvent::OwnedActivity { baseline, active }) => {
                            if baseline.is_some() { live.owned_baseline = baseline; }
                            live.owned_active = active;
                        }
                        Ok(_) => {}
                        // Empty is a live owner with nothing new to report.
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                        // A closed queue is death. The receiver reports it
                        // only after every queued record was applied, so an
                        // abnormal exit cannot look like a quiet owner that
                        // keeps its last count forever.
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => { queue_dead = true; break; }
                    }
                }
            }
            let quiescent = queue_dead || match (live.owned_baseline, live.owned_active) {
                (Some(baseline), Some(active)) => active <= baseline,
                (_, Some(0)) => true,
                _ => false,
            };
            if quiescent { release.push(id.clone()); }
        }
        for id in release {
            if let Some(mut old) = self.retained.remove(&id) {
                if let Some(backend) = old.backend.take() { let _ = backend.shutdown(); }
            }
        }
    }

    fn drop_backend(&mut self, session_id: &str) {
        if let Some(live) = self.live.get_mut(session_id) {
            if let Some(backend) = live.backend.take() {
                backend.shutdown();
            }
            live.events = None;
            live.connected = false;
            live.backend_started = false;
            live.native_restart_pending = false;
            live.permissions.clear();
            live.permission_replies.clear();
            live.catalog = CatalogView::default();
            live.native_user_started=false;live.owned_active=None;live.owned_baseline=None;live.pending_tools.clear();live.opaque_tools=false;
            live.effective_model.clear();live.effective_effort.clear();live.effective_mode.clear();
            live.modes.clear();live.mode_route.clear();live.config_pending=false;
            live.mode_pending=false;
            live.scope_kind=ScopeKind::Unbounded;live.scope_confirmed=false;live.scope_expanded=false;
            live.scope_reason.clear();
            live.binding_executable.clear();live.binding_profile.clear();live.binding_native.clear();
            live.provider_auth = None;
            live.socket_endpoint.clear();
            #[cfg(windows)]
            {
                if let Some(bridge) = live.bridge.take() { bridge.close(); }
                live.bridge_events = None;
                live.bridge_lease = BridgeLease::new();
                live.bridge_endpoint.clear();
                live.bridge_active = false;
                live.bridge_peer_generation = 0;
                live.input_generation = 0;
                live.bridge_permissions.clear();
                live.close_handback = None;
            }
            live.input_lease = "gui".into();

            live.memory = AutomaticMemory::new(&self.home);
            live.phase = "detached".into();
            live.binding_cwd.clear();
            live.binding_policy.clear();
            live.binding_provider.clear();
            live.binding_executable.clear();
            live.binding_profile.clear();
            live.binding_native.clear();
            live.scope_kind = ScopeKind::Unbounded;
            live.scope_confirmed = false;
            live.effective_model.clear();
            live.effective_effort.clear();
            live.effective_mode.clear();
            live.config_pending = false;
            live.mode_route.clear();
            live.modes.clear();
            live.instruction_attempt = None;
            live.idle_since = None;
            live.spawn_started = None;
            live.commands.clear();
            live.commands_status = "unknown".into();
        }
    }

    #[cfg(windows)]
    fn start_native_bridge(&mut self, session_id: &str, endpoint: &str) -> Result<(), String> {
        let Some(upstream) = native_bridge_upstream(endpoint) else {
            return Err("native socket endpoint is not a unix path".into());
        };
        let Some(live) = self.live.get(session_id) else {
            return Err("live session missing".into());
        };
        if live.bridge.is_some() {
            return Ok(());
        }
        let (events, receiver) = crate::queue::channel(
            256,
            64 * 1024 * 1024,
            native_bridge_event_cost,
            |_| NativeBridgeEvent::Closed {
                connection_seq: 0,
                session_id: String::new(),
                reason: "native bridge event queue overflow".into(),
            },
        );
        let lease = BridgeLease::new();
        let mut args = BridgeStartArgs::new(
            self.home.clone(),
            self.epoch,
            session_id.to_string(),
            upstream,
            events,
            live.e1_fence.clone(),
            lease.clone(),
        );
        args.lease = lease.clone();
        let resume_threads = live.resume_threads.clone();
        if let Some(session) = self.state.session(session_id) {
            let mut allowed = resume_threads.lock().unwrap_or_else(|error| error.into_inner());
            for thread in &session.native_thread_history {
                if !thread.is_empty() {
                    allowed.insert(thread.clone());
                }
            }
        }
        let authorizer = Arc::new(move |current: &str, requested: &str| {
            if requested.is_empty() || requested == current {
                return false;
            }
            resume_threads.lock().unwrap_or_else(|error| error.into_inner()).contains(requested)
        });
        let handle = crate::native_bridge::start_with_resume_authorizer(args, Some(authorizer))?;
        let bridge_endpoint = handle.endpoint_url().to_string();
        let Some(live) = self.live.get_mut(session_id) else {
            handle.close();
            return Err("live session disappeared while starting bridge".into());
        };
        live.bridge = Some(handle);
        live.bridge_events = Some(receiver);
        live.bridge_lease = lease;
        live.bridge_endpoint = bridge_endpoint;
        live.bridge_active = false;
        live.bridge_peer_generation = 0;
        Ok(())
    }

    fn expire_idle_actors(&mut self, now: Instant) {
        self.warm.retain(|_,actor|now.saturating_duration_since(actor.created)<ACTOR_IDLE_TTL);
        let work = self.work_session.clone();
        let expired = self.live.iter().filter_map(|(id, live)| {
            let pinned = actor_pinned(id, work.as_deref(), self.state.session(id).is_some_and(|s| s.is_work()), live)
                || live.bridge_retained();
            let idle = live.backend.is_some() && live.idle_since.is_some_and(|since| now.saturating_duration_since(since) >= ACTOR_IDLE_TTL);
            (idle && !pinned).then(|| id.clone())
        }).collect::<Vec<_>>();
        for id in expired {
            let cache = self.selected_live(&id).map(|live| (
                live.catalog.clone(),
                live.effective_model.clone(),
                live.effective_effort.clone(),
            ));
            self.drop_backend(&id);
            if let (Some((catalog, model, effort)), Some(live)) = (cache, self.live.get_mut(&id)) {
                // Idle actor release is not a provider disconnect from the
                // logical tab: the picked connection still has its catalogue.
                live.catalog = catalog;
                live.effective_model = model;
                live.effective_effort = effort;
            }
            self.notice(format!("idle actor {id} released after its bounded lifetime"));
        }
    }

    fn session_cwd(&self, session_id: &str) -> Result<String, String> {
        if let Some(project) = self.state.project_of_session(session_id) {
            if project.path.is_empty() { return Err("project path is empty".into()); }
            return Ok(project.path.clone());
        }
        let session = self.state.session(session_id).ok_or_else(|| "session not found".to_string())?;
        crate::bounded::scratch_matches(&self.home, session_id, &session.scratch_path).map(|path| path.to_string_lossy().into_owned())
    }

    fn writer_active(&self, session_id: &str) -> bool {
        let session_busy = self.state.session(session_id).is_some_and(|session| session.in_flight.is_some() || session.is_work() && self.work_session.as_deref() == Some(session_id));
        let live_busy = self.live.get(session_id).is_some_and(LiveSession::scope_retained);
        session_busy || live_busy
    }

    fn scope_of(&self, session_id: &str) -> Result<WriteScope, String> {
        let session = self.state.session(session_id).ok_or_else(|| format!("unknown writable scope for {session_id}"))?;
        if session.permission_scope_expanded || self.state.native_scope_restrictions.contains(&session.provider) {return Ok(admission::scope_unbounded(session_id));}
        if session.is_work() {
            let project = self.state.project_of_session(session_id).ok_or_else(|| "coordinated session has no project".to_string())?;
            return Ok(admission::scope_limited(session_id, vec![PathBuf::from(&project.path)]));
        }
        if let Some(live) = self.live.get(session_id) {
            if live.cleanup_pending || live.scope_expanded { return Ok(admission::scope_unbounded(session_id)); }
            if live.scope_confirmed {
                return Ok(WriteScope { session_id: session_id.into(), kind: live.scope_kind.clone() });
            }
        }
        Ok(admission::scope_unbounded(session_id))
    }

    fn active_writers(&self, except: &str) -> Result<Vec<WriteScope>, String> {
        let mut others = Vec::new();
        for session in self.state.iter_sessions() {
            if session.id == except || !self.writer_active(&session.id) { continue; }
            others.push(self.scope_of(&session.id)?);
        }
        if let Some(work) = self.state.live_work().filter(|work| work.mode == MODE_ADDRESSED_RETURN_V1 && self.work_stop.is_some()) {
            // A child write claim remains distinct from its idle or read-only
            // primary, even though both belong to the same logical session.
            others.push(admission::scope_limited(&format!("child:{}", work.work_id), vec![PathBuf::from(&work.project_root)]));
            return Ok(others);
        }
        let parked_return = self.state.live_work().is_some_and(|work| {
            work.mode == MODE_ADDRESSED_RETURN_V1 && self.work_stop.is_none()
        });
        if parked_return {
            return Ok(others);
        }
        let work = self.state.live_work().map(|work| (work.session_id.clone(), work.project_id.clone()));
        if let Some((work_session, project_id)) = work {
            if work_session != except && !others.iter().any(|scope| scope.session_id == work_session) {
                let scope = self.scope_of(&work_session).unwrap_or_else(|_| {
                    let path = self.state.projects.iter().find(|project| project.id == project_id).map(|project| project.path.clone()).unwrap_or_default();
                    admission::scope_limited(&work_session, vec![PathBuf::from(path)])
                });
                others.push(scope);
            }
        }
        Ok(others)
    }

    fn mode_request_supported(&self, session_id: &str, provider: &str, mode: &str) -> bool {
        if mode.is_empty() { return true; }
        if provider == "grok" { return mode == crate::backend::grok_native::MODE; }
        if provider == "codex" && mode == "workspace-write" { return true; }
        self.selected_live(session_id).is_some_and(|live| live.modes.iter().any(|item| item.id == mode && item.supported))
    }

    fn admit_ordinary(&self, session_id: &str) -> Result<(), String> {
        self.admit_ordinary_inner(session_id, false)
    }

    fn admit_ordinary_inner(&self, session_id: &str, releasing_own_queue: bool) -> Result<(), String> {
        let own_attempt = if releasing_own_queue {
            self.live.get(session_id).and_then(|live| live.queued.as_ref().map(|queued| queued.attempt_id.clone()))
        } else {
            None
        };
        let inflight = self.state.session(session_id).and_then(|session| session.in_flight.clone());
        let own_inflight = own_attempt.as_ref().is_some_and(|attempt| inflight.as_deref() == Some(attempt.as_str()));
        let live_blocked = self.live.get(session_id).is_some_and(|live| {
            if let Some(queued_id) = own_attempt.as_deref() {
                live.turn.pending_attempt.as_deref().is_some_and(|id| id != queued_id)
                    || live.turn.attempt_id.as_deref().is_some_and(|id| id != queued_id)
                    || live.native_background_pending()
                    || live.cleanup_pending
                    || !live.permissions.is_empty()
            } else {
                live.busy()
            }
        });
        if (inflight.is_some() && !own_inflight) || live_blocked {
            return Err("the selected primary already has one turn in flight; this turn was not started".into());
        }
        let candidate = admission::Claim {
            scope: self.scope_of(session_id)?,
            owner: admission::ClaimOwner::own(),
            enforcement: admission::Enforcement::HostCooperative,
        };
        let others = self.active_claims(session_id)?;
        match admission::claims_conflict(&candidate, &others) {
            Ok(None) => Ok(()),
            Ok(Some(refusal)) => Err(format!("{}; draft preserved", claim_refusal_message(&refusal))),
            Err(error) => Err(format!("{error}; draft preserved")),
        }
    }

    /// Claim-aware view of the same tracked writers as [`Self::active_writers`].
    /// The addressed child keeps its parent/work identity and native-provider
    /// enforcement, so it is never silently renamed into the primary's own
    /// claim when both point at the same project root.
    fn active_claims(&self, except: &str) -> Result<Vec<admission::Claim>, String> {
        let mut others = Vec::new();
        for session in self.state.iter_sessions() {
            if session.id == except || !self.writer_active(&session.id) { continue; }
            others.push(admission::Claim {
                scope: self.scope_of(&session.id)?,
                owner: admission::ClaimOwner::own(),
                enforcement: admission::Enforcement::HostCooperative,
            });
        }
        // A retained owner still holds its real confirmed scope for every
        // other logical tab. Its old process lives outside the new primary's
        // actor, so another session's claim must still conflict with it while
        // its census is unresolved.
        for (session_id, live) in &self.retained {
            if session_id == except || !live.scope_confirmed || !live.owned_scope_unresolved() { continue; }
            others.push(admission::Claim {
                scope: WriteScope { session_id: session_id.clone(), kind: live.scope_kind.clone() },
                owner: admission::ClaimOwner::own(),
                enforcement: admission::Enforcement::HostCooperative,
            });
        }
        if let Some(work) = self.state.live_work().filter(|work| work.mode == MODE_ADDRESSED_RETURN_V1 && self.work_stop.is_some()) {
            others.push(admission::Claim::child(
                &work.session_id,
                &work.work_id,
                vec![PathBuf::from(&work.project_root)],
                admission::Enforcement::NativeProvider,
            ));
            return Ok(others);
        }
        let parked_return = self.state.live_work().is_some_and(|work| {
            work.mode == MODE_ADDRESSED_RETURN_V1 && self.work_stop.is_none()
        });
        if parked_return {
            return Ok(others);
        }
        let work = self.state.live_work().map(|work| (work.session_id.clone(), work.project_id.clone()));
        if let Some((work_session, project_id)) = work {
            if work_session != except && !others.iter().any(|claim| claim.scope.session_id == work_session) {
                let scope = self.scope_of(&work_session).unwrap_or_else(|_| {
                    let path = self.state.projects.iter().find(|project| project.id == project_id).map(|project| project.path.clone()).unwrap_or_default();
                    admission::scope_limited(&work_session, vec![PathBuf::from(path)])
                });
                others.push(admission::Claim {
                    scope,
                    owner: admission::ClaimOwner::own(),
                    enforcement: admission::Enforcement::HostCooperative,
                });
            }
        }
        Ok(others)
    }

    fn attachment_block(&self, session: &crate::model::Session, payload: &serde_json::Value) -> Result<String, String> {
        let raw = payload.get("attachment_refs").cloned().unwrap_or(serde_json::json!([]));
        let refs: Vec<AttachmentRef> = serde_json::from_value(raw).map_err(|_| "attachment_refs are malformed".to_string())?;
        let mut blocks = Vec::new();
        for reference in refs {
            let staged = session.attachments.iter().find(|item| item.id == reference.id && item.revision == reference.revision && item.sha256 == reference.sha256)
                .ok_or_else(|| format!("attachment {} revision is not staged", reference.id))?;
            if crate::attachments::to_ref(staged) != reference {
                return Err(format!("attachment {} metadata no longer matches its captured revision", reference.id));
            }
            crate::attachments::verify_source(staged)?;
            let body = crate::attachments::read_staged_in(&self.home, &session.id, staged)?;
            blocks.push(crate::attachments::reference_block(&staged.name, &staged.sha256, &body));
        }
        Ok(blocks.join("\n\n"))
    }

    fn selected_live(&self, session_id: &str) -> Option<&LiveSession> {
        let provider = &self.state.session(session_id)?.provider;
        self.live.get(session_id).filter(|live| live.binding_provider.is_empty() || &live.binding_provider == provider)
    }

    fn config_view(&self, session_id: &str) -> ConfigView {
        let session = self.state.session(session_id);
        let live = self.selected_live(session_id);
        let provider = session.map(|s| s.provider.as_str()).unwrap_or("");
        let requested_mode = session.map(|s| crate::backend::fixed_chat_mode(&s.provider)
            .or_else(|| s.dsh_launch_permission()).unwrap_or(&s.requested_mode)).unwrap_or_default().to_string();
        let modes = if provider == "grok" {
            vec![presentation::CapabilityView {
                id: crate::backend::grok_native::MODE.into(),
                label: "Grok CLI · Plan".into(),
                supported: false,
                enforcement: "native".into(),
                reason: Some(crate::backend::grok_native::MODE_DETAIL.into()),
            }]
        } else if let Some(live) = live {
            if !live.modes.is_empty() {
                live.modes.clone()
            } else if provider == "codex" {
                vec![presentation::CapabilityView {
                    id: "workspace-write".into(),
                    label: "Workspace write".into(),
                    supported: live.scope_confirmed && matches!(live.scope_kind, ScopeKind::Limited { .. }),
                    enforcement: "cooperative".into(),
                    reason: Some(if live.scope_reason.is_empty() { "Native sandbox policy has not been observed; write scope remains unbounded.".into() } else {live.scope_reason.clone()}),
                }]
            } else {
                Vec::new()
            }
        } else { Vec::new() };
        ConfigView {
            revision: session.map(|s| s.config_revision).unwrap_or(0),
            requested_model: session.map(|s| s.model.clone()).unwrap_or_default(),
            requested_effort: session.map(|s| s.effort.clone()).unwrap_or_default(),
            requested_mode: (!requested_mode.is_empty()).then_some(requested_mode),
            effective_model: live.and_then(|l| (!l.effective_model.is_empty()).then(|| l.effective_model.clone())),
            effective_effort: live.and_then(|l| (!l.effective_effort.is_empty()).then(|| l.effective_effort.clone())),
            effective_mode: live.and_then(|l| (!l.effective_mode.is_empty()).then(|| l.effective_mode.clone())),
            pending: session.is_some_and(|s|live.is_some_and(|l|
                l.mode_pending||(!s.model.is_empty()&&s.model!=l.effective_model)||(!s.effort.is_empty()&&s.effort!=l.effective_effort)||(!s.requested_mode.is_empty()&&s.requested_mode!=l.effective_mode))),
            models: live.map(|l| l.catalog.models.clone()).unwrap_or_default(),
            modes,
            session_trust: session.is_some_and(|s| s.session_trust),
        }
    }

    fn session_summary(&self, session_id: &str) -> Option<presentation::SessionSummary> {
        let session = self.state.session(session_id)?;
        let live_busy = self.live.get(session_id).is_some_and(|l| l.busy());
        Some(presentation::SessionSummary {
            id: session.id.clone(),
            project_id: self.state.project_of_session(session_id).map(|p| p.id.clone()),
            title: session.display_title(),
            provider: session.provider.clone(),
            updated_at: session.updated_at,
            message_count: session.messages.len() as u64,
            draft_revision: session.draft_revision,
            config_revision: session.config_revision,
            mode: session.mode.clone(),
            work_id: session.work_id.clone(),
            recovery_state: session.observed_recovery(live_busy).to_string(),
            terminal_id: session.terminal_id.clone(),
            terminal_alive: session.terminal_alive,
            terminal_background: session.terminal_background,
        })
    }

    fn codex_tool_hint(&mut self, payload: &serde_json::Value) -> Option<serde_json::Value> {
        use crate::codex_tool_hint::{Address, advisory, same_directory};
        let address: Address = serde_json::from_value(payload.clone()).ok()?;
        let mut candidates = self.live.iter().filter_map(|(id, live)| {
            let session = self.state.session(id)?;
            let ctx = live.turn.ctx.as_ref()?;
            let sent = session.last_sent.as_ref()?;
            if ctx.provider != "codex" || session.provider != "codex" || live.binding_provider != "codex"
                || !live.turn.confirmed || ctx.native_session_id.as_deref() != Some(&address.thread)
                || session.native_session_id.as_deref() != Some(&address.thread)
                || session.in_flight.as_deref() != Some(&ctx.attempt_id) || sent.attempt_id != ctx.attempt_id
                || sent.native_turn_id != address.turn || sent.native_thread_id != address.thread { return None; }
            let project = self.state.project_of_session(id)?;
            if project.id != ctx.project_id || !same_directory(&ctx.project_path, &project.path) { return None; }
            let fact = live.turn.codex_hook_failures.iter().find(|f| f.attempt == ctx.attempt_id && f.active_hook.is_some() && !f.delivered
                && f.address.call == address.call && f.address.thread == address.thread && f.address.turn == address.turn
                && f.address.output_sha256 == address.output_sha256 && same_directory(&f.address.cwd, &address.cwd)
                && same_directory(&address.cwd, &project.path))?;
            Some((id.clone(), ctx.clone(), fact.clone()))
        });
        let (id, ctx, fact) = candidates.next()?;
        if candidates.next().is_some() { return None; }
        let live = self.live.get_mut(&id)?;
        let hint = live.memory.hint_for_current_tool(&ctx, &fact.command, &fact.cause)?;
        live.turn.codex_hook_failures.iter_mut().find(|f| f.address == fact.address)?.delivered = true;
        Some(advisory(&hint))
    }

    fn query(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        match command.op.as_str() {
            OP_PROJECT_LIST => {
                let items: Vec<presentation::ProjectSummary> = self.state.projects.iter().map(|project| presentation::ProjectSummary {
                    id: project.id.clone(), name: project.name.clone(), path: project.path.clone(),
                    session_count: project.sessions.len() as u64,
                    updated_at: project.sessions.iter().map(|s| s.updated_at).max().unwrap_or(0),
                }).collect();
                self.page_receipt(command, &items, "projects")
            }
            OP_SESSION_LIST => self.session_list(command),
            OP_SESSION_INSPECT => self.session_inspect(command),
            crate::protocol::OP_SESSION_ARCHIVE_INSPECT => self.inspect_native_archive(command),
            OP_ACTIVITY_PAGE => self.activity_page(command),
            _ => self.reject(command, "unsupported_operation", "unknown query"),
        }
    }

    fn page_receipt<T: serde::Serialize + Clone>(&self, command: &CommandEnvelope, items: &[T], filter: &str) -> CommandReceipt {
        let cursor = command.payload.get("cursor").and_then(|v| v.as_str());
        match presentation::page_items(items, self.state.index_revision, &format!("{filter}@{}",self.epoch), cursor) {
            Ok(page) => {
                let mut receipt = CommandReceipt::accepted(&command.request_id, &command.op, self.seq, "read-only page");
                receipt.result = serde_json::to_value(page).unwrap_or(serde_json::Value::Null);
                receipt
            }
            Err(code) => self.reject(command, code, "page cursor or size was refused; no state was changed"),
        }
    }

    fn session_list(&self, command: &CommandEnvelope) -> CommandReceipt {
        let all = command.payload.get("all").and_then(|v| v.as_bool()).unwrap_or(false);
        let project_filter = command.payload.get("project_id");
        let (filter, rows): (String, Vec<presentation::SessionSummary>) = if all || project_filter.is_none() {
            ("all".into(), self.state.iter_sessions().filter_map(|s| self.session_summary(&s.id)).collect())
        } else if project_filter.is_some_and(|v| v.is_null()) {
            ("unbound".into(), self.state.unbound_sessions.iter().filter_map(|s| self.session_summary(&s.id)).collect())
        } else if let Some(project_id) = project_filter.and_then(|v| v.as_str()) {
            if !self.state.projects.iter().any(|p| p.id == project_id) {
                return self.reject(command, "not_found", "project not found");
            }
            (format!("project:{project_id}"), self.state.projects.iter().find(|p| p.id == project_id)
                .into_iter().flat_map(|p| p.sessions.iter()).filter_map(|s| self.session_summary(&s.id)).collect())
        } else {
            return self.reject(command, "invalid_argument", "project_id must be a string, null, or omitted");
        };
        let cursor = command.payload.get("cursor").and_then(|v| v.as_str());
        match presentation::page_items(&rows, self.state.index_revision, &format!("{filter}@{}",self.epoch), cursor) {
            Ok(page) => {
                let mut receipt = CommandReceipt::accepted(&command.request_id, &command.op, self.seq, "read-only session index");
                receipt.result = serde_json::to_value(page).unwrap_or(serde_json::Value::Null);
                receipt
            }
            Err(code) => self.reject(command, code, "session page was refused; no state was changed"),
        }
    }

    fn session_inspect(&self, command: &CommandEnvelope) -> CommandReceipt {
        let Some(id) = command.target.get("session_id").and_then(|v| v.as_str()) else {
            return self.reject(command, "invalid_argument", "session_id is required");
        };
        let Some(summary) = self.session_summary(id) else { return self.reject(command, "not_found", "session not found"); };
        let Some(session) = self.state.session(id).cloned() else { return self.reject(command, "not_found", "session not found"); };
        let live = self.selected_live(id);
        let permissions: Vec<PermissionView> = live.map(|l| l.permissions.iter().map(|request| PermissionView {
            session_id: id.into(), connection_epoch: l.connection_epoch, request: request.clone(),
        }).collect()).unwrap_or_default();
        let commands_status = live.map(|l| l.commands_status.clone()).unwrap_or_else(|| "unknown".into());
        let commands = live.map(|l| l.commands.clone()).unwrap_or_default();
        let live_busy = live.is_some_and(|l| l.busy());
        let observed = session.observed_recovery(live_busy).to_string();
        let recovery = presentation::RecoveryView {
            can_reattach: observed == "running" && live.is_some_and(|l| l.backend.is_some()),
            can_continue: observed == "interrupted",
            continuation_kind: match observed.as_str() {
                "running" => Some("reattach".into()),
                "unknown" => Some("inspect".into()),
                "interrupted" => Some("new_linked".into()),
                _ => None,
            },
            reason: (observed != "idle").then(|| format!("observed recovery is {observed}; possibly-sent work is not replayed")),
            basis_revision: session.recovery_basis,
            state: observed,
            outcome: session.continuation_outcome.clone(),
            linked_id: session.continuation_linked.clone(),
            source_attempt: session.continuation_attempt.clone(),
        };
        let instructions = if let Some(items) = live.filter(|l| !l.instructions.is_empty()) {
            items.instructions.clone()
        } else {
            let path = self.state.project_of_session(id).map(|p| PathBuf::from(&p.path));
            match crate::instructions::load(path.as_deref()) {
                Ok(snapshot) => snapshot.deliveries.into_iter().map(|mut item| {
                    if item.status == "staged" { item.status = "not_sent".into(); item.adapter_path = None; }
                    item
                }).collect(),
                Err(error) => vec![presentation::InstructionDelivery {
                    source_id: crate::instructions::PROJECT_SOURCE_ID.into(), origin: "project".into(), scope: "project".into(),
                    revision: String::new(), sha256: String::new(), status: "required_unavailable".into(), adapter_path: None,
                    omission: Some(error),
                }],
            }
        };
        let runtime = self.runtime_view(id).unwrap_or(RuntimeView {
            outcome:session.last_outcome.clone(),
            native_background_pending:false,actor_pinned:Some(false),scope_hold_reason:None,owned_active_processes:None,owned_baseline_processes:None,
            session_id: id.into(), actor_id: None, attempt_id: session.in_flight.clone(), connection_epoch: None,
            host_epoch: self.epoch, phase: "detached".into(), busy: session.in_flight.is_some(), ready: false,
            observed_at: now_ms(), cause: None, timings: Vec::new(),
        });
        let view = presentation::SessionView {
            summary, draft: session.draft.clone(), draft_revision: session.draft_revision,
            attachment_refs: session.attachments.iter().map(crate::attachments::to_ref).collect(),
            sent: session.last_sent.clone(),
            config: self.config_view(id), runtime, permissions: permissions.clone(), commands_status, commands,
            attachment_capabilities: vec![presentation::text_attachment_capability(), presentation::binary_attachment_capability()],
            recovery, instructions,
            terminal: {
                let live = self.live.get(id);
                let input_generation = live.map(|live| live.input_generation).unwrap_or(0);
                presentation::TerminalView {
                    endpoint: live.map(|live| live.terminal_endpoint().to_string()).unwrap_or_default(),
                    thread_id: session.native_session_id.clone().unwrap_or_default(),
                    cwd: self.state.project_of_session(id).map(|project| project.path.clone())
                        .filter(|path| !path.is_empty())
                        .unwrap_or_else(|| session.scratch_path.clone()),
                    available: live.is_some_and(|live| !live.terminal_endpoint().is_empty()),
                    lease: live.map(|live| live.input_lease.clone()).unwrap_or_default(),
                    input_generation,
                    peer_generation: live.map(|live| live.bridge_peer_generation).unwrap_or(0),
                    connection_seq: live.map(|live| live.bridge_connection_seq).unwrap_or(0),
                    lease_token: format!("{}:{}:{}", id, self.epoch, input_generation),
                    peer_connected: live.is_some_and(|live| live.bridge_active),
                    managed_terminal_id: live.and_then(|live| live.hosted.as_ref()).map(|hosted| hosted.terminal_id.clone()).unwrap_or_default(),
                    hosted_alive: live.is_some_and(|live| live.hosted_retained()),
                    renderer_available: live.and_then(|live| live.hosted.as_ref()).is_some_and(|hosted| hosted.alive && hosted.renderer_owner.is_some()),
                    background: live.is_some_and(|live| live.hosted_background),
                    recovery_deadline_ms: live.and_then(|live| live.hosted_recovery_deadline).map(|deadline| now_ms().saturating_add(deadline.saturating_duration_since(Instant::now()).as_millis() as u64)),
                    history: !session.messages.is_empty(),
                    reason: live.filter(|live| live.terminal_endpoint().is_empty())
                        .map(|_| "socket backend is not active".to_string()).unwrap_or_default(),
                }
            },
        };
        if presentation::encoded_len(&view, crate::protocol::MAX_FRAME_BYTES.saturating_sub(4096)).is_err() {
            let mut receipt = self.reject(command, "too_large", "session inspect does not fit a frame; permissions are still returned");
            receipt.result = serde_json::json!({"permissions": permissions});
            return receipt;
        }
        let mut receipt = CommandReceipt::accepted(&command.request_id, &command.op, self.seq, "read-only session inspect");
        receipt.result = serde_json::to_value(view).unwrap_or(serde_json::Value::Null);
        receipt
    }

    /// Session filter and cursor choose the slice. Only that slice builds row strings.
    /// Live work comes first, then newer history, then actor and warm snapshots.
    fn activity_page(&self, command: &CommandEnvelope) -> CommandReceipt {
        let session_filter = command.payload.get("session_id").and_then(|v| v.as_str());
        if let Some(id) = session_filter {
            if self.state.session(id).is_none() {
                return self.reject(command, "not_found", "activity session is unknown");
            }
        }
        let filter = match session_filter {
            Some(id) => format!("activity:{id}"),
            None => "activity:all".into(),
        };
        let slots = self.activity_slots(session_filter);
        let cursor = command.payload.get("cursor").and_then(|v| v.as_str());
        match presentation::page_selected(
            self.state.index_revision,
            &format!("{filter}@{}", self.epoch),
            cursor,
            slots.len(),
            |index| self.activity_slot_view(&slots[index]),
        ) {
            Ok(page) => {
                let mut receipt = CommandReceipt::accepted(&command.request_id, &command.op, self.seq, "read-only page");
                receipt.result = serde_json::to_value(page).unwrap_or(serde_json::Value::Null);
                receipt
            }
            Err(code) => self.reject(command, code, "page cursor or size was refused; no state was changed"),
        }
    }

    fn activity_slots(&self, session: Option<&str>) -> Vec<ActivitySlot> {
        let mut work_indexes: Vec<usize> = self.state.works.iter().enumerate().filter_map(|(index, work)| {
            if session.is_some_and(|id| work.session_id != id) { None } else { Some(index) }
        }).collect();
        work_indexes.sort_by(|&left, &right| {
            let left_work = &self.state.works[left];
            let right_work = &self.state.works[right];
            let live = |work: &WorkRecord| work.terminal_at_ms.is_none() && work.revoke_adopted_at_ms.is_none();
            live(right_work).cmp(&live(left_work))
                .then(right_work.updated_at_ms.cmp(&left_work.updated_at_ms))
                .then(right_work.created_at_ms.cmp(&left_work.created_at_ms))
                .then(left_work.work_id.cmp(&right_work.work_id))
        });
        let mut slots: Vec<ActivitySlot> = work_indexes.into_iter().map(ActivitySlot::Work).collect();
        let mut actors: Vec<String> = self.live.keys().filter(|id| session.is_none_or(|wanted| *id == wanted)).cloned().collect();
        actors.sort();
        slots.extend(actors.into_iter().map(ActivitySlot::Actor));
        if session.is_none() {
            let mut warm: Vec<String> = self.warm.keys().cloned().collect();
            warm.sort();
            slots.extend(warm.into_iter().map(ActivitySlot::Warm));
        }
        slots
    }

    fn activity_slot_view(&self, slot: &ActivitySlot) -> presentation::ActivityView {
        match slot {
            ActivitySlot::Work(index) => presentation::work_activity_view(&self.state.works[*index]),
            ActivitySlot::Actor(id) => {
                let live = self.live.get(id);
                let session = self.state.session(id);
                let wait = live.and_then(|live| {
                    if !live.permissions.is_empty() { Some("permission".into()) }
                    else if live.queued.is_some() && !live.connected { Some("handshake".into()) }
                    else { None }
                });
                presentation::ActivityView {
                    id: format!("actor-{id}"),
                    event_id: None,
                    parent_id: None,
                    session_id: Some(id.clone()),
                    work_id: session.and_then(|s| s.work_id.clone()),
                    attempt_id: live.and_then(|live| live.turn.attempt_id.clone().or_else(|| live.queued.as_ref().map(|q| q.attempt_id.clone()))),
                    actor_id: session.and_then(|s| s.native_session_id.clone()),
                    provider: session.map(|s| s.provider.clone()),
                    phase: live.map(|live| live.phase.clone()).unwrap_or_else(|| "unknown".into()),
                    wait_reason: wait,
                    outcome: None,
                    observed_at: now_ms(),
                    source: "host_observed".into(),
                    details_available: false,
                }
            }
            ActivitySlot::Warm(provider) => {
                let phase = self.warm.get(provider).map(|warm| warm.phase.clone()).unwrap_or_else(|| "unknown".into());
                presentation::ActivityView {
                    id: format!("prepared:{provider}"),
                    event_id: None,
                    parent_id: None,
                    session_id: None,
                    work_id: None,
                    attempt_id: None,
                    actor_id: None,
                    provider: Some(provider.clone()),
                    phase,
                    wait_reason: Some("prepare_only; auth/session readiness unconfirmed".into()),
                    outcome: None,
                    observed_at: now_ms(),
                    source: "native_prepare_observed".into(),
                    details_available: false,
                }
            }
        }
    }

    fn e1_owner_id(&self) -> String {
        e1_owner_id_from(&self.home, &self.memory_owner)
    }

    /// Host-issued client generation from the confirmed IPC handshake. The
    /// native connection epoch is a separate fencing value and is used only as
    /// a local/test fallback when no command context exists.
    fn e1_client_generation(&self, session_id: &str) -> u64 {
        #[cfg(windows)]
        if let Some(generation) = self.live.get(session_id)
            .map(|live| live.input_generation)
            .filter(|generation| *generation > 0)
        {
            return generation;
        }
        self.owner_client_generation().unwrap_or_else(|| {
            self.live
                .get(session_id)
                .map(|live| live.connection_epoch)
                .unwrap_or(0)
        })
    }

    fn owner_client_generation(&self) -> Option<u64> {
        self.client
            .as_ref()
            .map(|client| client.effective_owner().1)
            .filter(|generation| *generation > 0)
    }

    /// Canonical actual cwd and explicit scope. `None` means this session has
    /// no usable local context, so optional memory is skipped rather than
    /// guessed.
    fn e1_context(&self, session_id: &str, turn: E1TurnIdentity) -> Option<E1Context> {
        let session = self.state.session(session_id)?;
        let project = self.state.project_of_session(session_id);
        let cwd = project
            .map(|project| project.path.clone())
            .filter(|path| !path.is_empty())
            .or_else(|| (!session.scratch_path.is_empty()).then(|| session.scratch_path.clone()))?;
        let scope = match project {
            Some(project) => E1Scope::Project { project_id: project.id.clone() },
            None => E1Scope::NoProject,
        };
        let native = self.live.get(session_id).and_then(|live| {
            let thread_id = if !live.binding_native.is_empty() {
                live.binding_native.clone()
            } else {
                session.native_session_id.clone().unwrap_or_default()
            };
            if thread_id.is_empty() { return None; }
            Some(E1NativeBinding {
                adapter: session.provider.clone(),
                connection_id: format!("{session_id}/{}", live.connection_epoch),
                thread_id,
                turn_id: None,
            })
        });
        Some(E1Context {
            turn,
            owner_id: self.e1_owner_id(),
            cwd: PathBuf::from(cwd),
            scope,
            native,
        })
    }

    /// Explicit typed confirm/correct/withdraw. Ordinary text never reaches
    /// this path; a non-memory session keeps ordinary chat available.
    fn command_memory_rule(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let Some(session_id) = session_id_from(command) else {
            return self.reject(command, "invalid_argument", "session_id missing");
        };
        let Some(session) = self.state.session(&session_id).cloned() else {
            return self.reject(command, "not_found", "session not found");
        };
        if session.is_work() {
            return self.reject(command, "unsupported", "coordinated work session does not accept a memory rule");
        }
        let Some(change) = command.payload.get("change").cloned() else {
            return self.reject(command, "invalid_argument", "typed change missing");
        };
        let change: E1RuleChange = match serde_json::from_value(change) {
            Ok(change) => change,
            Err(error) => return self.reject(command, "invalid_argument", format!("change is not a typed E1RuleChange: {error}")),
        };
        match &change {
            E1RuleChange::Confirm { rule } => {
                if let Err(error) = rule.validate() {
                    return self.reject(command, "invalid_argument", error);
                }
            }
            E1RuleChange::Correct { instruction, .. } => {
                if instruction.trim().is_empty() {
                    return self.reject(command, "invalid_argument", "corrected instruction is empty");
                }
            }
            E1RuleChange::Withdraw { .. } => {}
        }
        let requested_origin = command
            .payload
            .get("origin_id")
            .and_then(|value| value.as_str())
            .filter(|value| !value.is_empty() && value.len() <= 160)
            .map(str::to_string);
        let requested_attempt = command
            .payload
            .get("expected_attempt_id")
            .and_then(|value| value.as_str())
            .filter(|value| !value.is_empty() && value.len() <= 160)
            .map(str::to_string);
        let binds_reply = matches!(&change, E1RuleChange::Correct { .. });
        if binds_reply && (requested_origin.is_some() || requested_attempt.is_some()) {
            let Some(origin) = requested_origin.as_deref() else {
                return self.reject(command, "invalid_argument", "origin_id is required with expected_attempt_id");
            };
            if let Some(attempt) = requested_attempt.as_deref() {
                if session.in_flight.as_deref() != Some(attempt) {
                    return self.reject(
                        command,
                        "stale_revision",
                        "поправка относится не к текущей принятой реплике; связь с прежним origin отклонена",
                    );
                }
                let Some(message) = session
                    .messages
                    .iter()
                    .find(|message| message.id == format!("user-{attempt}") && message.meta == "direct_user")
                else {
                    return self.reject(command, "not_found", "принятая реплика для поправки не найдена");
                };
                if message.origin_id != origin {
                    return self.reject(command, "conflict", "origin не совпадает с принятой репликой");
                }
            } else if !session
                .messages
                .iter()
                .any(|message| message.role == "you" && message.meta == "direct_user" && message.origin_id == origin)
            {
                return self.reject(command, "not_found", "origin не принадлежит принятой реплике этой сессии");
            }
        }
        let mut user_text = command
            .payload
            .get("user_text")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .to_string();
        // `/correct` keeps the accepted reply in chat and sends the typed
        // correction with an empty user_text. The SQLite source must be exactly
        // that direct_user row, never a second synthetic row or empty text.
        let mut user_text_from_reply = false;
        if binds_reply && user_text.trim().is_empty() {
            if let Some(origin) = requested_origin.as_deref() {
                if let Some(message) = session.messages.iter().rev().find(|message| {
                    message.meta == "direct_user"
                        && message.origin_id == origin
                        && requested_attempt.as_deref().is_none_or(|attempt| {
                            message.id == format!("user-{attempt}")
                        })
                }) {
                    user_text = message.body.clone();
                    user_text_from_reply = true;
                }
            }
        }
        let origin_id = requested_origin.clone().unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let identity = E1TurnIdentity {
            session_id: session_id.clone(),
            attempt_id: uuid::Uuid::new_v4().to_string(),
            origin_id,
            owner_epoch: self.epoch,
            client_generation: self.e1_client_generation(&session_id),
            context_generation: session.context_generation,
        };
        let Some(context) = self.e1_context(&session_id, identity) else {
            return self.reject(command, "not_found", "session has no cwd/scope for a memory operation");
        };
        let event_id = command
            .payload
            .get("event_id")
            .and_then(|value| value.as_str())
            .filter(|value| !value.is_empty() && value.len() <= 320)
            .map(str::to_string)
            .unwrap_or_else(|| context.event_id(change.kind()));
        let rule_command = E1RuleCommand { event_id: event_id.clone(), context, user_text, change };
        // An explicit rule operation does not need a native turn; make the
        // logical session's memory seam available even before the first send.
        if !self.live.contains_key(&session_id) {
            self.live.insert(session_id.clone(), LiveSession::new(&self.home, self.e1_memory_epoch.clone(), self.e1_gate.clone()));
        }
        // Keep the SQLite commit and epoch publication indivisible with respect
        // to the actor's final fence check + bounded write. The actor releases
        // the gate before it waits for the native RPC response.
        let commit_gate = self.e1_gate.clone();
        let _commit_guard = commit_gate.lock().unwrap();
        let result = match self.live.get_mut(&session_id) {
            Some(live) => live.e1_rule(&rule_command),
            None => return self.reject(command, "native_unavailable", "live session not found"),
        };
        let receipt: E1RuleReceipt = match result {
            Ok(receipt) => receipt,
            Err(error) => {
                let code = if error.to_ascii_lowercase().contains("conflict") {
                    "conflict"
                } else {
                    "memory_rejected"
                };
                return self.reject(command, code, error);
            }
        };
        if receipt.event_id != event_id || receipt.revision.revision <= 0 {
            return self.reject(command, "memory_rejected", "memory returned a receipt for another event or an invalid revision");
        }
        // Any committed rule operation invalidates memos that were prepared
        // before it, in every tab of this owner, including one already sitting
        // in a native actor queue.
        self.e1_memory_epoch.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        crate::handoff::e1_observe(
            &self.home,
            "rule-committed",
            serde_json::json!({
                "event_id": receipt.event_id,
                "status": receipt.status,
                "source_id": receipt.revision.source_id,
                "memory_id": receipt.revision.memory_id,
                "revision": receipt.revision.revision,
                "previous": receipt.previous.as_ref().map(|previous| previous.revision),
                "origin_id": rule_command.context.turn.origin_id,
                "attempt_id": rule_command.context.turn.attempt_id,
                "client_generation": rule_command.context.turn.client_generation,
                "context_generation": rule_command.context.turn.context_generation,
            }),
        );
        let label = if receipt.status == "withdrawn" {
            "Правило отозвано"
        } else if receipt.previous.is_some() {
            "Правило исправлено"
        } else {
            "Правило подтверждено"
        };
        let mut body = format!(
            "{label} · r{} · {}/{}",
            receipt.revision.revision, receipt.revision.memory_id, receipt.revision.source_id
        );
        if let Some(previous) = &receipt.previous {
            body.push_str(&format!(" · ранее r{}", previous.revision));
        }
        let message_id = format!("mem-{}", sha256(&receipt.event_id));
        let already = self
            .state
            .session(&session_id)
            .is_some_and(|session| session.messages.iter().any(|message| message.id == message_id));
        if !already {
            if !rule_command.user_text.trim().is_empty() && !user_text_from_reply {
                // The explicit correction/confirmation is part of the same
                // visible history; the commit below is a separate row. A text
                // copied from the accepted reply must not create a duplicate.
                let mut user = ChatMessage::new(
                    "you",
                    &format!("ВЫ · {}", provider_display(&session.provider)),
                    rule_command.user_text.trim(),
                );
                user.id = format!("user-memory-{}", sha256(&receipt.event_id));
                user.meta = "memory_rule".into();
                user.origin_id = rule_command.context.turn.origin_id.clone();
                if let Some(target) = self.state.session_mut(&session_id) {
                    target.messages.push(user);
                }
            }
            let mut message = ChatMessage::new("notice", "ПАМЯТЬ", &body);
            message.id = message_id;
            message.meta = format!("memory_rule event_id={} status={}", receipt.event_id, receipt.status);
            if let Some(target) = self.state.session_mut(&session_id) {
                target.messages.push(message);
                target.updated_at = now_ms();
            }
            self.dirty = true;
        }
        let mut reply = CommandReceipt::accepted(
            &command.request_id,
            &command.op,
            self.seq.saturating_add(1),
            "typed memory rule committed",
        );
        reply.result = serde_json::to_value(&receipt).unwrap_or(serde_json::Value::Null);
        if let Err(error) = self.save_state() {
            reply.outcome = "unknown".into();
            reply.code = "history_not_durable".into();
            reply.message = format!("memory commit exists but the visible history was not saved; no retry: {error}");
        }
        reply
    }

    fn current_client_valid_for(&self, session_id: &str) -> bool {
        let Some(client) = &self.client else { return true; };
        if self.attached_clients.get(&client.client_id) != Some(&client.generation) {
            return false;
        }
        let (owner_id, owner_generation) = client.effective_owner();
        if self.attached_clients.get(owner_id) != Some(&owner_generation) {
            return false;
        }
        let Some(live) = self.live.get(session_id) else { return false; };
        if client.owner_client_id.is_some() && live.gui_owner_client_id.is_empty() {
            return false;
        }
        live.gui_owner_client_id.is_empty()
            || (live.gui_owner_client_id == owner_id
                && live.gui_owner_generation == owner_generation)
    }

    fn bind_gui_owner(&mut self, session_id: &str) -> Result<(), String> {
        let Some(client) = &self.client else { return Ok(()); };
        let (owner_id, owner_generation) = client.effective_owner();
        let client_id = owner_id.to_string();
        let generation = owner_generation;
        let Some(live) = self.live.get_mut(session_id) else {
            return Err("live session not found".into());
        };
        if live.gui_owner_client_id.is_empty() {
            live.gui_owner_client_id = client_id;
            live.gui_owner_generation = generation;
            Ok(())
        } else if live.gui_owner_client_id == client_id && live.gui_owner_generation == generation {
            Ok(())
        } else {
            Err("input owner belongs to another GUI client".into())
        }
    }

    fn command_terminal_lease(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let Some(session_id) = session_id_from(command) else {
            return self.reject(command, "invalid_argument", "session_id missing");
        };
        let Some(session) = self.state.session(&session_id).cloned() else {
            return self.reject(command, "not_found", "session not found");
        };
        if !self.current_client_valid_for(&session_id) {
            return self.reject(command, "stale_client", "input lease belongs to another confirmed client");
        }
        if let Err(error) = self.bind_gui_owner(&session_id) {
            return self.reject(command, "stale_client", error);
        }
        let owner = command.payload.get("owner").and_then(|value| value.as_str()).unwrap_or("");
        if !matches!(owner, "gui" | "terminal") {
            return self.reject(command, "invalid_argument", "owner must be gui or terminal");
        }
        let Some(live) = self.live.get(&session_id) else {
            return self.reject(command, "native_unavailable", "live session not found");
        };
        let endpoint = command.payload.get("endpoint").and_then(|value| value.as_str()).unwrap_or("");
        if !endpoint.is_empty() && endpoint != live.terminal_endpoint() {
            return self.reject(command, "stale_revision", "terminal endpoint does not match the live binding");
        }
        if owner == "terminal" && endpoint.is_empty() {
            return self.reject(command, "invalid_argument", "terminal endpoint is required");
        }
        let requested_thread = command.payload.get("thread_id").and_then(|value| value.as_str()).unwrap_or("");
        if !requested_thread.is_empty() && session.native_session_id.as_deref() != Some(requested_thread) {
            return self.reject(command, "stale_revision", "terminal thread does not match the confirmed native binding");
        }
        if live.e1_fence.is_closing() {
            return self.reject(command, "closing", "input ownership is Closing; no new lease");
        }
        if owner == "terminal" && live.input_lease != "terminal" && (session.in_flight.is_some() || live.busy()) {
            return self.reject(command, "busy", "native turn or approval is still active; new TUI ownership waits for settlement");
        }
        if owner == "gui" && live.input_lease == "terminal" {
            let settled = session.in_flight.is_none()
                && live.turn.attempt_id.is_none()
                && live.turn.pending_attempt.is_none()
                && live.queued.is_none()
                && live.permissions.is_empty()
                && live.permission_replies.is_empty()
                && !live.cleanup_pending
                && !live.native_background_pending();
            if !settled {
                return self.reject(command, "busy", "TUI input or outcome is not settled; GUI cannot take the lease");
            }
            if let Some(token) = command.payload.get("lease_token").and_then(|value| value.as_str()) {
                let expected = format!("{}:{}:{}", session_id, self.epoch, live.input_generation);
                if token != expected {
                    return self.reject(command, "stale_token", "input lease token is stale");
                }
            }
        }
        let transition = live.input_lease != owner || live.input_generation == 0;
        if transition {
            self.bridge_generation = self.bridge_generation.saturating_add(1);
        }
        let input_generation = if transition { self.bridge_generation } else { live.input_generation };
        let Some(live) = self.live.get_mut(&session_id) else {
            return self.reject(command, "native_unavailable", "live session disappeared");
        };
        live.input_lease = owner.to_string();
        live.input_generation = input_generation;
        let thread_id = session.native_session_id.clone().unwrap_or_default();
        #[cfg(windows)]
        if let Some(bridge) = &live.bridge {
            bridge.update_binding(
                if owner == "terminal" { BridgeLeaseOwner::Terminal } else { BridgeLeaseOwner::Gui },
                input_generation,
                &thread_id,
                session.context_generation,
            );
        } else if input_generation > 0 {
            let gate = live.e1_fence.gate();
            let _gate = gate.lock().unwrap_or_else(|error| error.into_inner());
            live.e1_fence.set_identity(self.epoch, input_generation, session.context_generation);
        }
        #[cfg(not(windows))]
        if input_generation > 0 {
            let gate = live.e1_fence.gate();
            let _gate = gate.lock().unwrap_or_else(|error| error.into_inner());
            live.e1_fence.set_identity(self.epoch, input_generation, session.context_generation);
        }
        let lease_token = format!("{}:{}:{}", session_id, self.epoch, input_generation);
        let mut reply = CommandReceipt::accepted(&command.request_id, &command.op, self.seq.saturating_add(1), "input lease updated");
        reply.result = serde_json::json!({
            "session_id": session_id,
            "host_epoch": self.epoch,
            "owner": live.input_lease,
            "endpoint": live.terminal_endpoint(),
            "thread_id": session.native_session_id,
            "history": !session.messages.is_empty(),
            "input_generation": input_generation,
            "peer_generation": live.bridge_peer_generation,
            "connection_seq": live.bridge_connection_seq,
            "peer_connected": live.bridge_active,
            "lease_token": lease_token,
        });
        reply
    }

    #[cfg(windows)]
    fn hosted_spec(&self, session_id: &str, session: &Session) -> Result<PtySpec, String> {
        let endpoint = self.live.get(session_id)
            .map(|live| live.terminal_endpoint().to_string())
            .filter(|endpoint| !endpoint.is_empty())
            .ok_or_else(|| "hosted terminal requires the live bridge endpoint".to_string())?;
        let (program, profile) = crate::backend::provider_identity(&session.provider);
        if program.is_empty() || !Path::new(&program).is_file() {
            return Err("selected native executable is not available".into());
        }
        let args = if let Some(thread) = session.native_resume_id()? {
            vec!["resume".into(), "--remote".into(), endpoint, thread.into()]
        } else {
            vec!["--remote".into(), endpoint]
        };
        let cwd = self.state.project_of_session(session_id)
            .map(|project| project.path.clone())
            .filter(|path| !path.is_empty())
            .unwrap_or_else(|| session.scratch_path.clone());
        let mut env = vec![("TERM".into(), "xterm-256color".into())];
        if !profile.is_empty() && profile != "default" {
            // Exact selected profile, including an explicitly missing directory:
            // never silently fall back to another inherited CODEX_HOME.
            env.push(("CODEX_HOME".into(), profile));
        }
        Ok(PtySpec { program, args, cwd, env, cols: 120, rows: 36 })
    }

    #[cfg(windows)]
    fn hosted_json(&self, session_id: &str, include_snapshot: bool) -> serde_json::Value {
        let session = self.state.session(session_id);
        let live = self.live.get(session_id);
        let hosted = live.and_then(|live| live.hosted.as_ref());
        let snapshot = if include_snapshot {
            hosted.map(|hosted| serde_json::json!({
                "terminal_id": hosted.terminal_id,
                "text": "",
                "cursor_visible": false,
                "finished": false,
                "pid": serde_json::Value::Null,
                "revision": hosted.revision,
            }))
        } else {
            None
        };
        serde_json::json!({
            "session_id": session_id,
            "terminal_id": hosted.map(|hosted| hosted.terminal_id.clone()).unwrap_or_default(),
            "renderer_token": hosted.map(|hosted| hosted.renderer_token.clone()).unwrap_or_default(),
            "hosted_alive": hosted.is_some_and(|hosted| hosted.alive),
            "renderer_available": hosted.is_some_and(|hosted| hosted.alive && hosted.renderer_owner.is_some()),
            "background": self.live.get(session_id).is_some_and(|live| live.hosted_background),
            "recovery_deadline_ms": self.live.get(session_id).and_then(|live| live.hosted_recovery_deadline)
                .map(|deadline| now_ms().saturating_add(deadline.saturating_duration_since(Instant::now()).as_millis() as u64)),
            "endpoint": live.map(|live| live.terminal_endpoint().to_string()).unwrap_or_default(),
            "thread_id": session.and_then(|session| session.native_session_id.clone()).unwrap_or_default(),
            "owner": live.map(|live| live.input_lease.clone()).unwrap_or_default(),
            "input_generation": live.map(|live| live.input_generation).unwrap_or(0),
            "snapshot": snapshot,
        })
    }

    #[cfg(windows)]
    fn command_terminal_open(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let encoding = match terminal_cell_encoding(command) { Ok(value) => value, Err(error) => return self.reject(command, "invalid_argument", error) };
        let Some(session_id) = session_id_from(command) else {
            return self.reject(command, "invalid_argument", "session_id missing");
        };
        let Some(session) = self.state.session(&session_id).cloned() else {
            return self.reject(command, "not_found", "session not found");
        };
        if !self.current_client_valid_for(&session_id) {
            return self.reject(command, "stale_client", "hosted terminal requires the current confirmed GUI");
        }
        if let Err(error) = self.bind_gui_owner(&session_id) {
            return self.reject(command, "stale_client", error);
        }
        if self.live.get(&session_id).is_some_and(|live| live.input_lease != "terminal") {
            return self.reject(command, "lease_held", "hosted terminal open requires the terminal input lease");
        }
        let initial = command.payload.get("initial_input").and_then(serde_json::Value::as_str).map(|text| text.as_bytes().to_vec());
        if let Some(live) = self.live.get_mut(&session_id) {
            if let Some(hosted) = live.hosted.as_mut().filter(|hosted| hosted.alive) {
                let current = self.client.as_ref().map(|client| client.effective_owner()).unwrap_or(("", 0));
                if hosted.renderer_owner.as_ref().is_some_and(|owner| owner != &(current.0.to_string(), current.1)) {
                    return self.reject(command, "renderer_busy", "another GUI renderer owns this terminal");
                }
                let mut receipt = CommandReceipt::accepted(&command.request_id, &command.op, self.seq, "existing hosted terminal");
                receipt.result = self.hosted_json(&session_id, false);
                return receipt;
            }
        }
        let spec = match self.hosted_spec(&session_id, &session) {
            Ok(spec) => spec,
            Err(error) => return self.reject(command, "native_unavailable", error),
        };
        let mut terminal = match ManagedTerminal::start(spec) {
            Ok(terminal) => terminal,
            Err(error) => return self.reject(command, "native_unavailable", error),
        };
        let terminal_id = format!("terminal-{session_id}-{}", self.epoch);
        let projected = match hosted_snapshot_json(terminal.snapshot(), &terminal_id, 1, encoding) {
            Ok(value) => value,
            Err(error) => return self.reject(command, if error.starts_with("compact_required") { "compact_required" } else { "projection_too_large" }, error),
        };
        let token = uuid::Uuid::new_v4().to_string();
        let current = self.client.as_ref().map(|client| client.effective_owner()).unwrap_or(("", 0));
        if let Some(live) = self.live.get_mut(&session_id) {
            live.hosted = Some(HostedTerminal {
                terminal_id: terminal_id.clone(),
                terminal,
                renderer_token: token.clone(),
                renderer_owner: (!current.0.is_empty()).then(|| (current.0.to_string(), current.1)),
                revision: 1,
                initial_input: initial,
                initial_sent: false,
                alive: true,
            });
            live.hosted_background = false;
            live.hosted_recovery_deadline = None;
            live.close_handback = None;
        }
        if let Some(state) = self.state.session_mut(&session_id) {
            state.terminal_id = terminal_id.clone();
            state.terminal_alive = true;
            state.terminal_background = false;
        }
        self.no_clients_since = None;
        self.closing_since = None;
        let mut receipt = CommandReceipt::accepted(&command.request_id, &command.op, self.seq, "hosted terminal opened");
        let mut result = self.hosted_json(&session_id, false);
        result["snapshot"] = projected;
        receipt.result = result;
        receipt
    }

    #[cfg(windows)]
    fn command_terminal_attach(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let encoding = match terminal_cell_encoding(command) { Ok(value) => value, Err(error) => return self.reject(command, "invalid_argument", error) };
        let Some(session_id) = session_id_from(command) else { return self.reject(command, "invalid_argument", "session_id missing"); };
        let Some(terminal_id) = command.payload.get("terminal_id").and_then(serde_json::Value::as_str) else { return self.reject(command, "invalid_argument", "terminal_id missing"); };
        if !self.current_client_valid_for(&session_id) { return self.reject(command, "stale_client", "hosted attach requires the current confirmed GUI"); }
        let current = self.client.as_ref().map(|client| client.effective_owner()).unwrap_or(("", 0));
        let mut projected = None;
        if let Some(live) = self.live.get_mut(&session_id) {
            let Some(hosted) = live.hosted.as_mut() else { return self.reject(command, "not_found", "hosted terminal is not open"); };
            if hosted.terminal_id != terminal_id || !hosted.alive { return self.reject(command, "not_found", "hosted terminal is not live"); }
            if hosted.renderer_owner.as_ref().is_some_and(|owner| owner != &(current.0.to_string(), current.1)) {
                return self.reject(command, "renderer_busy", "another GUI renderer owns this terminal");
            }
            projected = match hosted_snapshot_json(hosted.terminal.snapshot(), terminal_id, hosted.revision.saturating_add(1), encoding) {
                Ok(value) => Some(value),
                Err(error) => return self.reject(command, if error.starts_with("compact_required") { "compact_required" } else { "projection_too_large" }, error),
            };
        }
        if let Err(error) = self.bind_gui_owner(&session_id) { return self.reject(command, "stale_client", error); }
        let current = self.client.as_ref().map(|client| client.effective_owner()).unwrap_or(("", 0));
        if let Some(hosted) = self.live.get_mut(&session_id).and_then(|live| live.hosted.as_mut()) {
            hosted.renderer_owner = (!current.0.is_empty()).then(|| (current.0.to_string(), current.1));
            let token = uuid::Uuid::new_v4().to_string();
            hosted.renderer_token = token;
            hosted.revision = hosted.revision.saturating_add(1);
        }
        if let Some(live) = self.live.get_mut(&session_id) {
            live.hosted_recovery_deadline = None;
        }
        let mut receipt = CommandReceipt::accepted(&command.request_id, &command.op, self.seq, "same hosted terminal attached");
        let mut result = self.hosted_json(&session_id, false);
        if let Some(projected) = projected {
            result["snapshot"] = projected;
        }
        receipt.result = result;
        receipt
    }

    #[cfg(windows)]
    fn command_terminal_snapshot(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let encoding = match terminal_cell_encoding(command) { Ok(value) => value, Err(error) => return self.reject(command, "invalid_argument", error) };
        let Some(session_id) = session_id_from(command) else { return self.reject(command, "invalid_argument", "session_id missing"); };
        let Some(terminal_id) = command.payload.get("terminal_id").and_then(serde_json::Value::as_str) else { return self.reject(command, "invalid_argument", "terminal_id missing"); };
        if !self.current_client_valid_for(&session_id) { return self.reject(command, "stale_client", "hosted snapshot requires the current confirmed GUI"); }
        let current = self.client.as_ref().map(|client| client.effective_owner());
        let mut snapshot = None;
        if let Some(live) = self.live.get_mut(&session_id) {
            let Some(hosted) = live.hosted.as_mut().filter(|hosted| hosted.terminal_id == terminal_id) else { return self.reject(command, "not_found", "hosted terminal is not open"); };
            if let Some(current) = current {
                if hosted.renderer_owner.as_ref().is_some_and(|owner| owner != &(current.0.to_string(), current.1)) {
                    return self.reject(command, "stale_client", "snapshot belongs to another GUI renderer");
                }
            }
            let current = hosted.terminal.snapshot();
            hosted.revision = hosted.revision.saturating_add(1);
            snapshot = Some(current);
        }
        let Some(snapshot) = snapshot else { return self.reject(command, "not_found", "hosted terminal is not open"); };
        let mut receipt = CommandReceipt::accepted(&command.request_id, &command.op, self.seq, "hosted terminal snapshot");
        let revision = self.live.get(&session_id).and_then(|live| live.hosted.as_ref()).map(|hosted| hosted.revision).unwrap_or(0);
        receipt.result = match hosted_snapshot_json(snapshot, terminal_id, revision, encoding) {
            Ok(value) => value,
            Err(error) => return self.reject(command, if error.starts_with("compact_required") { "compact_required" } else { "projection_too_large" }, error),
        };
        receipt
    }

    #[cfg(windows)]
    fn command_terminal_resize(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let Some(session_id) = session_id_from(command) else { return self.reject(command, "invalid_argument", "session_id missing"); };
        let Some(terminal_id) = command.payload.get("terminal_id").and_then(serde_json::Value::as_str) else { return self.reject(command, "invalid_argument", "terminal_id missing"); };
        let Some(token) = command.payload.get("renderer_token").and_then(serde_json::Value::as_str) else { return self.reject(command, "invalid_argument", "renderer_token missing"); };
        let size = command.payload.get("cols").and_then(serde_json::Value::as_u64)
            .zip(command.payload.get("rows").and_then(serde_json::Value::as_u64));
        let Some((cols, rows)) = size.filter(|&(cols, rows)| (1..=512).contains(&cols) && (1..=256).contains(&rows) && cols * rows <= crate::terminal_wire::MAX_VISIBLE_CELLS as u64) else {
            return self.reject(command, "invalid_argument", "cols must be 1..512, rows 1..256, with at most 32768 visible cells");
        };
        if self.client.is_none() || !self.current_client_valid_for(&session_id) {
            return self.reject(command, "stale_client", "hosted resize requires the current confirmed GUI");
        }
        let Some(session) = self.state.session(&session_id).cloned() else { return self.reject(command, "not_found", "session missing"); };
        let current = self.client.as_ref().unwrap().effective_owner();
        let Some(live) = self.live.get_mut(&session_id) else { return self.reject(command, "not_found", "live session missing"); };
        if live.gui_owner_client_id != current.0 || live.gui_owner_generation != current.1 {
            return self.reject(command, "stale_client", "hosted resize requires this window's bound GUI owner");
        }
        let gate = live.e1_fence.gate();
        let _gate = gate.lock().unwrap_or_else(|error| error.into_inner());
        if live.input_lease != "terminal" || live.e1_fence.is_closing() {
            return self.reject(command, "lease_held", "hosted resize requires the current terminal lease");
        }
        if session.native_session_id.as_deref() != Some(live.binding_native.as_str())
            || session.context_generation != live.e1_fence.context_generation()
        {
            return self.reject(command, "stale_revision", "hosted resize binding changed after admission");
        }
        let Some(hosted) = live.hosted.as_mut().filter(|hosted| hosted.terminal_id == terminal_id && hosted.alive) else { return self.reject(command, "not_found", "hosted terminal is not live"); };
        if hosted.renderer_token != token || hosted.renderer_owner.as_ref() != Some(&(current.0.to_string(), current.1)) {
            return self.reject(command, "stale_client", "renderer token does not own this hosted terminal");
        }
        if let Err(error) = hosted.terminal.resize(cols as u16, rows as u16) {
            return self.reject(command, "native_unavailable", error);
        }
        hosted.revision = hosted.revision.saturating_add(1);
        let mut receipt = CommandReceipt::accepted(&command.request_id, &command.op, self.seq, "same hosted terminal resized");
        receipt.result = serde_json::json!({"terminal_id": terminal_id, "cols": cols, "rows": rows, "revision": hosted.revision});
        receipt
    }

    #[cfg(windows)]
    fn command_terminal_write(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let Some(session_id) = session_id_from(command) else { return self.reject(command, "invalid_argument", "session_id missing"); };
        let Some(terminal_id) = command.payload.get("terminal_id").and_then(serde_json::Value::as_str) else { return self.reject(command, "invalid_argument", "terminal_id missing"); };
        let Some(token) = command.payload.get("renderer_token").and_then(serde_json::Value::as_str) else { return self.reject(command, "invalid_argument", "renderer_token missing"); };
        let Some(data) = command.payload.get("data").and_then(serde_json::Value::as_str) else { return self.reject(command, "invalid_argument", "data missing"); };
        if !self.current_client_valid_for(&session_id) { return self.reject(command, "stale_client", "hosted write requires the current confirmed GUI"); }
        let Some(session) = self.state.session(&session_id).cloned() else { return self.reject(command, "not_found", "session missing"); };
        let current = self.client.as_ref().map(|client| client.effective_owner()).unwrap_or(("", 0));
        let Some(live) = self.live.get_mut(&session_id) else { return self.reject(command, "not_found", "live session missing"); };
        let gate = live.e1_fence.gate();
        let _gate = gate.lock().unwrap_or_else(|error| error.into_inner());
        if live.input_lease != "terminal" || live.e1_fence.is_closing() {
            return self.reject(command, "lease_held", "hosted raw write requires the current terminal lease");
        }
        if session.native_session_id.as_deref() != Some(live.binding_native.as_str())
            || session.context_generation != live.e1_fence.context_generation()
        {
            return self.reject(command, "stale_revision", "hosted raw write binding changed after admission");
        }
        let Some(hosted) = live.hosted.as_mut().filter(|hosted| hosted.terminal_id == terminal_id && hosted.alive) else { return self.reject(command, "not_found", "hosted terminal is not live"); };
        if hosted.renderer_token != token || hosted.renderer_owner.as_ref() != Some(&(current.0.to_string(), current.1)) {
            return self.reject(command, "stale_client", "renderer token does not own this hosted terminal");
        }
        if let Err(error) = hosted.terminal.write(data.as_bytes()) {
            return self.reject(command, "native_unavailable", error);
        }
        CommandReceipt::accepted(&command.request_id, &command.op, self.seq, "raw hosted terminal bytes written")
    }

    #[cfg(windows)]
    fn command_terminal_close(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let Some(session_id) = session_id_from(command) else { return self.reject(command, "invalid_argument", "session_id missing"); };
        let Some(terminal_id) = command.payload.get("terminal_id").and_then(serde_json::Value::as_str) else { return self.reject(command, "invalid_argument", "terminal_id missing"); };
        let Some(token) = command.payload.get("renderer_token").and_then(serde_json::Value::as_str) else { return self.reject(command, "invalid_argument", "renderer_token missing"); };
        if !self.current_client_valid_for(&session_id) { return self.reject(command, "stale_client", "hosted close requires the current confirmed GUI"); }
        let current = self.client.as_ref().map(|client| client.effective_owner()).unwrap_or(("", 0));
        if let Some(live) = self.live.get(&session_id) {
            if let Some(handback) = live.close_handback.as_ref() {
                if handback.terminal_id != terminal_id { return self.reject(command, "not_found", "hosted terminal is not open"); }
                if handback.renderer_token != token {
                    return self.reject(command, "stale_client", "renderer token does not own this hosted terminal");
                }
                let current_view = self.state.session(&session_id)
                    .and_then(|session| session.native_session_id.clone())
                    .unwrap_or_default();
                let same_closed_incarnation = handback.owner_client_id == current.0
                    && handback.owner_generation == current.1
                    && handback.epoch == self.epoch
                    && live.input_lease == "gui"
                    && live.input_generation == handback.input_generation
                    && live.terminal_endpoint() == handback.endpoint
                    && current_view == handback.thread_id
                    && live.hosted.as_ref().is_some_and(|hosted| hosted.terminal_id == terminal_id && !hosted.alive);
                if !same_closed_incarnation {
                    return self.reject(
                        command,
                        "stale_revision",
                        "closed terminal handback is not current for this lease/owner/endpoint/thread; re-inspect before retrying",
                    );
                }
                let mut receipt = CommandReceipt::accepted(
                    &command.request_id,
                    &command.op,
                    self.seq.saturating_add(1),
                    "hosted terminal already closed; canonical handback returned without a new generation",
                );
                receipt.result = handback.result.clone();
                return receipt;
            }
        }
        if self.live.get(&session_id).is_some_and(|live| !live.permissions.is_empty() || live.scope_retained()) {
            return self.reject(command, "busy", "settle the pending native question or active turn before closing the hosted terminal");
        }
        if self.live.get(&session_id).is_some_and(|live| live.close_handback.is_none()
            && live.hosted.as_ref().is_some_and(|hosted| hosted.terminal_id == terminal_id && !hosted.alive))
        {
            return self.reject(command, "stale_revision", "closed terminal handback expired or was reconciled; re-inspect before retrying");
        }
        let Some(session) = self.state.session(&session_id).cloned() else { return self.reject(command, "not_found", "session not found"); };
        if let Some(live) = self.live.get_mut(&session_id) {
            let Some(hosted) = live.hosted.as_mut().filter(|hosted| hosted.terminal_id == terminal_id) else { return self.reject(command, "not_found", "hosted terminal is not open"); };
            if hosted.renderer_owner.is_some() {
                if hosted.renderer_token != token || hosted.renderer_owner.as_ref() != Some(&(current.0.to_string(), current.1)) {
                    return self.reject(command, "stale_client", "renderer token does not own this hosted terminal");
                }
            }
            if hosted.alive {
                hosted.terminal.stop();
            }
            hosted.alive = false;
            hosted.renderer_owner = None;
            live.hosted_background = false;
            live.hosted_recovery_deadline = None;
        }
        if let Some(state) = self.state.session_mut(&session_id) {
            state.terminal_alive = false;
            state.terminal_background = false;
        }
        self.bridge_generation = self.bridge_generation.saturating_add(1);
        let generation = self.bridge_generation;
        if let Some(live) = self.live.get_mut(&session_id) {
            live.input_lease = "gui".into();
            live.input_generation = generation;
            let thread_id = session.native_session_id.clone().unwrap_or_default();
            #[cfg(windows)]
            if let Some(bridge) = &live.bridge {
                bridge.update_binding(BridgeLeaseOwner::Gui, generation, &thread_id, session.context_generation);
            } else {
                let gate = live.e1_fence.gate();
                let _gate = gate.lock().unwrap_or_else(|error| error.into_inner());
                live.e1_fence.set_identity(self.epoch, generation, session.context_generation);
            }
            #[cfg(not(windows))]
            {
                let gate = live.e1_fence.gate();
                let _gate = gate.lock().unwrap_or_else(|error| error.into_inner());
                live.e1_fence.set_identity(self.epoch, generation, session.context_generation);
            }
            // The handback window is bounded by the ordinary actor idle TTL,
            // but starts now rather than at the pre-close idle tick.
            live.idle_since = Some(Instant::now());
        }
        let endpoint = self.live.get(&session_id).map(|live| live.terminal_endpoint().to_string()).unwrap_or_default();
        let thread_id = session.native_session_id.clone().unwrap_or_default();
        let mut receipt = CommandReceipt::accepted(&command.request_id, &command.op, self.seq, "hosted terminal closed; GUI lease restored");
        receipt.result = serde_json::json!({
            "terminal_id": terminal_id,
            "closed": true,
            "owner": "gui",
            "endpoint": endpoint,
            "thread_id": thread_id,
            "input_generation": generation,
        });
        if let Some(live) = self.live.get_mut(&session_id) {
            live.close_handback = Some(TerminalCloseHandback {
                terminal_id: terminal_id.to_string(),
                renderer_token: token.to_string(),
                owner_client_id: current.0.to_string(),
                owner_generation: current.1,
                epoch: self.epoch,
                input_generation: generation,
                endpoint: endpoint.clone(),
                thread_id: thread_id.clone(),
                result: receipt.result.clone(),
            });
        }
        receipt
    }

    #[cfg(windows)]
    fn terminal_replay(&self, command: &CommandEnvelope, th: &str, ph: &str) -> Option<CommandReceipt> {
        let cached = self.ephemeral_terminal.get(&command.request_id).cloned();
        if cached.is_none() {
            if let Some(existing) = self.journal.lookup(&command.request_id) {
                if existing.op == command.op && existing.target_hash == th && existing.payload_hash == ph {
                    return Some(CommandReceipt::rejected(
                        &command.request_id,
                        &command.op,
                        self.seq,
                        "stale_replay",
                        "terminal effect already completed in a previous host epoch/lifetime; no replay",
                    ));
                }
            }
            return None;
        }
        let cached = cached.unwrap();
        if cached.op != command.op || cached.target_hash != th || cached.payload_hash != ph {
            return Some(CommandReceipt::rejected(
                &command.request_id,
                &command.op,
                self.seq,
                "request_id_conflict",
                "same request_id with different terminal operation/payload was refused",
            ));
        }
        let Some(session_id) = session_id_from(command) else { return None; };
        if !self.current_client_valid_for(&session_id) {
            return Some(CommandReceipt::rejected(&command.request_id, &command.op, self.seq, "stale_client", "terminal replay requires the current confirmed GUI"));
        }
        let current = self.client.as_ref().map(|client| client.effective_owner()).unwrap_or(("", 0));
        let Some(live) = self.live.get(&session_id) else { return None; };
        let Some(hosted) = live.hosted.as_ref() else { return None; };
        if hosted.terminal_id != cached.terminal_id
            || hosted.renderer_token != cached.renderer_token
            || live.input_generation != cached.input_generation
            || (!cached.closed && cached.renderer_owner.as_ref() != Some(&(current.0.to_string(), current.1)))
        {
            return Some(CommandReceipt::rejected(
                &command.request_id,
                &command.op,
                self.seq,
                "stale_replay",
                "terminal effect belongs to a previous renderer/lease/PTY; no replay",
            ));
        }
        if cached.closed {
            if hosted.alive || live.input_lease != "gui" {
                return Some(CommandReceipt::rejected(&command.request_id, &command.op, self.seq, "stale_replay", "terminal close is no longer current"));
            }
        } else if !hosted.alive {
            return Some(CommandReceipt::rejected(&command.request_id, &command.op, self.seq, "stale_replay", "terminal is no longer live"));
        }
        let mut receipt = CommandReceipt::accepted(&command.request_id, &command.op, self.seq, "ephemeral terminal replay");
        receipt.result = cached.result;
        Some(receipt)
    }

    #[cfg(windows)]
    fn remember_terminal_receipt(&mut self, command: &CommandEnvelope, receipt: &CommandReceipt, th: &str, ph: &str) {
        if !matches!(receipt.outcome.as_str(), "accepted" | "unknown") {
            return;
        }
        let Some(session_id) = session_id_from(command) else { return; };
        let Some(live) = self.live.get(&session_id) else { return; };
        let Some(hosted) = live.hosted.as_ref() else { return; };
        let renderer_token = receipt.result.get("renderer_token").and_then(serde_json::Value::as_str)
            .unwrap_or(hosted.renderer_token.as_str())
            .to_string();
        self.ephemeral_terminal.insert(command.request_id.clone(), EphemeralTerminalReceipt {
            op: command.op.clone(),
            target_hash: th.into(),
            payload_hash: ph.into(),
            result: receipt.result.clone(),
            terminal_id: hosted.terminal_id.clone(),
            renderer_token,
            input_generation: live.input_generation,
            renderer_owner: hosted.renderer_owner.clone(),
            closed: command.op == OP_TERMINAL_CLOSE || !hosted.alive,
        });
    }

    #[cfg(windows)]
    fn command_terminal_background(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let Some(session_id) = session_id_from(command) else { return self.reject(command, "invalid_argument", "session_id missing"); };
        let Some(terminal_id) = command.payload.get("terminal_id").and_then(serde_json::Value::as_str) else { return self.reject(command, "invalid_argument", "terminal_id missing"); };
        let Some(token) = command.payload.get("renderer_token").and_then(serde_json::Value::as_str) else { return self.reject(command, "invalid_argument", "renderer_token missing"); };
        if !self.current_client_valid_for(&session_id) { return self.reject(command, "stale_client", "hosted background requires the current confirmed GUI"); }
        let current = self.client.as_ref().map(|client| client.effective_owner()).unwrap_or(("", 0));
        let Some(live) = self.live.get_mut(&session_id) else { return self.reject(command, "not_found", "live session missing"); };
        let Some(hosted) = live.hosted.as_mut().filter(|hosted| hosted.terminal_id == terminal_id && hosted.alive) else { return self.reject(command, "not_found", "hosted terminal is not live"); };
        if hosted.renderer_token != token || hosted.renderer_owner.as_ref() != Some(&(current.0.to_string(), current.1)) {
            return self.reject(command, "stale_client", "renderer token does not own this hosted terminal");
        }
        live.hosted_background = true;
        live.hosted_recovery_deadline = None;
        if let Some(state) = self.state.session_mut(&session_id) { state.terminal_background = true; }
        let mut receipt = CommandReceipt::accepted(&command.request_id, &command.op, self.seq, "hosted terminal retained in background");
        receipt.result = serde_json::json!({
            "session_id": session_id,
            "terminal_id": terminal_id,
            "hosted_alive": true,
            "background": true,
            "renderer_available": true,
            "endpoint": self.live.get(&session_id).map(|live| live.terminal_endpoint().to_string()).unwrap_or_default(),
            "thread_id": self.state.session(&session_id).and_then(|session| session.native_session_id.clone()).unwrap_or_default(),
            "owner": "gui",
        });
        receipt
    }

    #[cfg(windows)]
    fn command_terminal_terminate(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let Some(session_id) = session_id_from(command) else { return self.reject(command, "invalid_argument", "session_id missing"); };
        let Some(terminal_id) = command.payload.get("terminal_id").and_then(serde_json::Value::as_str) else { return self.reject(command, "invalid_argument", "terminal_id missing"); };
        let Some(token) = command.payload.get("renderer_token").and_then(serde_json::Value::as_str) else { return self.reject(command, "invalid_argument", "renderer_token missing"); };
        if !self.current_client_valid_for(&session_id) { return self.reject(command, "stale_client", "hosted terminate requires the current confirmed GUI"); }
        let current = self.client.as_ref().map(|client| client.effective_owner()).unwrap_or(("", 0));
        let Some(session) = self.state.session(&session_id).cloned() else { return self.reject(command, "not_found", "session not found"); };
        let Some(live) = self.live.get_mut(&session_id) else { return self.reject(command, "not_found", "live session missing"); };
        // Exact terminal and current-renderer authority comes before any
        // settlement, Cancel, or PTY effect.
        let Some(hosted) = live.hosted.as_ref().filter(|hosted| hosted.terminal_id == terminal_id) else { return self.reject(command, "not_found", "hosted terminal is not open"); };
        if hosted.renderer_owner.is_some() && (hosted.renderer_token != token || hosted.renderer_owner.as_ref() != Some(&(current.0.to_string(), current.1))) {
            return self.reject(command, "stale_client", "renderer token does not own this hosted terminal");
        }
        let settlement = if !live.permissions.is_empty() {
            "unknown_pending"
        } else if let Some(attempt) = live.turn.attempt_id.clone().or_else(|| session.in_flight.clone()) {
            if let Some(backend) = &live.backend {
                let _ = backend.send(NativeCommand::Cancel { attempt_id: attempt });
            }
            "unknown_pending"
        } else {
            "settled"
        };
        let Some(hosted) = live.hosted.as_mut().filter(|hosted| hosted.terminal_id == terminal_id) else { return self.reject(command, "not_found", "hosted terminal is not open"); };
        if hosted.alive { hosted.terminal.stop(); }
        hosted.alive = false;
        hosted.renderer_owner = None;
        live.hosted_background = false;
        live.hosted_recovery_deadline = None;
        live.close_handback = None;
        if let Some(state) = self.state.session_mut(&session_id) {
            state.terminal_alive = false;
            state.terminal_background = false;
        }
        self.bridge_generation = self.bridge_generation.saturating_add(1);
        let generation = self.bridge_generation;
        live.input_lease = "gui".into();
        live.input_generation = generation;
        let thread_id = session.native_session_id.clone().unwrap_or_default();
        if let Some(bridge) = &live.bridge {
            bridge.update_binding(BridgeLeaseOwner::Gui, generation, &thread_id, session.context_generation);
        }
        let mut receipt = CommandReceipt::accepted(&command.request_id, &command.op, self.seq, "hosted terminal explicitly terminated; pending approval not auto-answered");
        receipt.result = serde_json::json!({
            "terminal_id": terminal_id,
            "closed": true,
            "owner": "gui",
            "endpoint": live.terminal_endpoint(),
            "thread_id": thread_id,
            "input_generation": generation,
            "native_settlement": settlement,
            "native_terminal": false,
        });
        receipt
    }

    #[cfg(windows)]
    fn command_window_close(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let owner = self.client.as_ref().map(|client| client.effective_owner()).map(|(id, generation)| (id.to_string(), generation)).unwrap_or_default();
        if owner.0.is_empty() {
            return self.reject(command, "stale_client", "window.close requires a verified logical GUI owner");
        }
        let ids: Vec<String> = self.live.iter()
            .filter(|(_, live)| live.gui_owner_client_id == owner.0 && live.gui_owner_generation == owner.1)
            .map(|(id, _)| id.clone())
            .collect();
        if ids.is_empty() {
            return self.reject(command, "stale_client", "window.close owner has no owned logical sessions");
        }
        let mut closed = Vec::new();
        let mut background = Vec::new();
        let mut settlements = Vec::new();
        for id in ids {
            let Some(live) = self.live.get_mut(&id) else { continue; };
            let Some(hosted) = live.hosted.as_mut() else { continue; };
            if !hosted.alive { continue; }
            if live.hosted_background {
                background.push(hosted.terminal_id.clone());
                continue;
            }
            let settlement = if !live.permissions.is_empty() {
                "unknown_pending"
            } else if let Some(attempt) = live.turn.attempt_id.clone() {
                if let Some(backend) = &live.backend {
                    let _ = backend.send(NativeCommand::Cancel { attempt_id: attempt });
                }
                "unknown_pending"
            } else {
                "settled"
            };
            settlements.push(serde_json::json!({
                "terminal_id": hosted.terminal_id.clone(),
                "pty_stopped": true,
                "native_settlement": settlement,
                "native_terminal": false,
            }));
            hosted.terminal.stop();
            hosted.alive = false;
            hosted.renderer_owner = None;
            live.hosted_background = false;
            live.hosted_recovery_deadline = None;
            live.close_handback = None;
            closed.push(hosted.terminal_id.clone());
            if let Some(state) = self.state.session_mut(&id) {
                state.terminal_alive = false;
                state.terminal_background = false;
            }
        }
        let mut receipt = CommandReceipt::accepted(&command.request_id, &command.op, self.seq, "normal window close completed for owned non-background terminals");
        receipt.result = serde_json::json!({
            "owner": owner.0,
            "closed_terminal_ids": closed,
            "background_terminal_ids": background,
            "settlements": settlements,
        });
        receipt
    }

    /// Read-only current rule address for this logical session. A tab that
    /// received the rule from another source history can address its
    /// correction without owning the original commit row.
    fn command_memory_state(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let Some(session_id) = session_id_from(command) else {
            return self.reject(command, "invalid_argument", "session_id missing");
        };
        let Some(session) = self.state.session(&session_id).cloned() else {
            return self.reject(command, "not_found", "session not found");
        };
        if session.is_work() {
            return self.reject(command, "unsupported", "coordinated work session has no ordinary rule address");
        }
        let identity = E1TurnIdentity {
            session_id: session_id.clone(),
            attempt_id: uuid::Uuid::new_v4().to_string(),
            origin_id: uuid::Uuid::new_v4().to_string(),
            owner_epoch: self.epoch,
            client_generation: self.e1_client_generation(&session_id),
            context_generation: session.context_generation,
        };
        let Some(context) = self.e1_context(&session_id, identity) else {
            return self.reject(command, "not_found", "session has no cwd/scope for a memory state read");
        };
        if !self.live.contains_key(&session_id) {
            self.live.insert(session_id.clone(), LiveSession::new(&self.home, self.e1_memory_epoch.clone(), self.e1_gate.clone()));
        }
        let content = command.payload.get("content").and_then(serde_json::Value::as_str)
            .filter(|text| !text.trim().is_empty());
        let (packet, candidates) = {
            let Some(live) = self.live.get_mut(&session_id) else {
                return self.reject(command, "not_found", "live session missing");
            };
            let packet = live.e1_prepare(&context);
            let candidates = match live.e1_rule_candidates(&context, content) {
                Ok(candidates) => candidates,
                Err(error) => return self.reject(command, "memory_unavailable", format!("memory candidates unavailable: {error}")),
            };
            (packet, candidates)
        };
        let mut reply = CommandReceipt::accepted(
            &command.request_id,
            &command.op,
            self.seq.saturating_add(1),
            "read-only memory state",
        );
        let withdraw_match = match &candidates.withdraw_match {
            fractal_mem::E1WithdrawMatch::Unique(_) => "unique",
            fractal_mem::E1WithdrawMatch::None => "none",
            fractal_mem::E1WithdrawMatch::Ambiguous => "ambiguous",
            fractal_mem::E1WithdrawMatch::Truncated => "truncated",
        };
        let withdraw_target = match &candidates.withdraw_match {
            fractal_mem::E1WithdrawMatch::Unique(revision) => serde_json::to_value(revision).ok(),
            _ => None,
        };
        let candidate_values: Vec<serde_json::Value> = candidates.rules.iter().map(|rule| serde_json::json!({
            "revision": rule.revision,
            "instruction": rule.instruction,
            "condition": rule.condition,
            "exceptions": rule.exceptions,
        })).collect();
        reply.result = match packet {
            Some(packet) => serde_json::json!({
                "kind": "rule",
                "packet_id": packet.packet_id,
                "visibility": packet.visibility,
                "revisions": packet.revisions,
                "text_sha256": sha256(&packet.text),
                "candidates_complete": candidates.complete,
                "candidates": candidate_values,
                "withdraw_match": withdraw_match,
                "withdraw_target": withdraw_target,
            }),
            None => serde_json::json!({
                "kind": "none",
                "candidates_complete": candidates.complete,
                "candidates": candidate_values,
                "withdraw_match": withdraw_match,
                "withdraw_target": withdraw_target,
            }),
        };
        reply
    }

    fn command_chat_send(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let request:presentation::ChatSendRequest=match serde_json::from_value(command.payload.clone()) {
            Ok(v)=>v,Err(_)=>return self.reject(command,"invalid_argument","send requires canonical text/revisions/String edit ID/attachment refs"),
        };
        if request.client_edit_id.is_empty() || request.client_edit_id.len()>160 { return self.reject(command,"invalid_argument","client_edit_id must be 1..160 bytes"); }
        self.queue_chat(command,true,false)
    }
    fn queue_chat(&mut self, command: &CommandEnvelope, clear_draft:bool, native_command:bool) -> CommandReceipt {
        let Some(session_id) = session_id_from(command) else {
            return self.reject(command, "invalid_argument", "session_id missing");
        };
        let Some(text) = command.payload.get("text").and_then(|v| v.as_str()) else {
            return self.reject(command, "invalid_argument", "text missing");
        };
        let text = text.to_string();
        if text.trim().is_empty() {
            return self.reject(command, "invalid_argument", "text is empty");
        }
        if text.chars().count() > PROMPT_LIMIT_CHARS {
            return self.reject(command, "too_large", "input exceeds 120000 characters; draft preserved");
        }
        let Some(session) = self.state.session(&session_id).cloned() else {
            return self.reject(command, "not_found", "session not found");
        };
        if session.is_work() {
            return self.reject(command, "unsupported", "coordinated work session does not accept ordinary chat input; start a new work");
        }
        if session.provider == "codex" && session.context_lost_reason == "codex_rollout_missing" {
            return self.reject(command, "codex_rollout_missing", "Восстановите беседу или подтвердите новый контекст. Черновик сохранён.");
        }
        if session.provider == "grok" && session.native_session_id.is_none()
            && session.last_outcome.as_ref().is_some_and(|outcome|
                outcome.state == "unknown" && outcome.source == crate::model::OutcomeSource::TransportFailure)
        {
            return self.reject(command, "unconfirmed_resume",
                "Исход первого хода Grok CLI неизвестен, UUID сессии не подтверждён. Для нового разговора откройте новую вкладку.");
        }
        if self.live.get(&session_id).is_some_and(|live| live.input_lease != "gui") {
            return self.reject(command, "lease_held", "native TUI owns input; return the lease to GUI first");
        }
        if self.live.get(&session_id).is_some_and(|live| live.e1_fence.is_closing()) {
            return self.reject(command, "closing", "input ownership is Closing; no new GUI input");
        }
        if !self.current_client_valid_for(&session_id) {
            return self.reject(command, "stale_client", "session input belongs to another GUI client");
        }
        if let Err(error) = self.bind_gui_owner(&session_id) {
            return self.reject(command, "stale_client", error);
        }
        if session.in_flight.is_some() || self.live.get(&session_id).is_some_and(LiveSession::busy) {
            return self.reject(command, "busy", "native turn is in flight; input/draft preserved");
        }
        let Some(expected_draft) = command.payload.get("expected_draft_revision").and_then(|v| v.as_u64()) else {
            return self.reject(command, "invalid_argument", "expected_draft_revision is required; draft preserved");
        };
        let Some(expected_config) = command.payload.get("expected_config_revision").and_then(|v| v.as_u64()) else {
            return self.reject(command, "invalid_argument", "expected_config_revision is required; draft preserved");
        };
        if session.draft_revision != expected_draft || session.config_revision != expected_config {
            return self.reject(command, "stale_revision", "draft or config revision changed; input preserved");
        }
        if !self.mode_request_supported(&session_id, &session.provider, &session.requested_mode) {
            return self.reject(command, "unsupported", "requested mode has no verified effect; draft preserved");
        }
        let attachment_block = match self.attachment_block(&session, &command.payload) {
            Ok(block) => block,
            Err(error) => return self.reject(command, "stale_attachment", format!("{error}; draft preserved")),
        };
        let project_for_instructions = self.state.project_of_session(&session_id).map(|p| p.path.clone());
        let mut instructions = match crate::instructions::load(project_for_instructions.as_deref().map(Path::new)) {
            Ok(snapshot) => snapshot,
            Err(error) => return self.reject(command, "instruction_unavailable", format!("{error}; draft preserved")),
        };
        if let Some(link)=&session.linked_context {
            instructions.reference_block.push_str(&format!("\n[Historical linked reference origin=linked_history source={} basis={} sha256={}]\n{}\n[/Historical linked reference]",link.source_session_id,link.source_recovery_basis,link.sha256,link.text));
            instructions.deliveries.push(presentation::InstructionDelivery{source_id:format!("linked:{}",link.source_session_id),origin:"linked_history".into(),scope:"session".into(),revision:link.source_recovery_basis.to_string(),sha256:link.sha256.clone(),status:"staged".into(),adapter_path:Some("prompt.reference_context".into()),omission:None});
        }
        if let Err(error) = self.admit_ordinary(&session_id) {
            return self.reject(command, "busy", error);
        }
        if let Some(project) = self.state.project_of_session(&session_id) {
            if let Err(error) = fractal_control::scope::separate_home(&self.home, Path::new(&project.path)) {
                return self.reject(command, "scope_rejected", format!("ordinary writable project overlaps authority home: {error}"));
            }
        }
        if session.provider == "grok" || !self.live.contains_key(&session_id) {
            if let Err(e) = self.ensure_backend(&session_id) {
                return self.reject(command, "native_unavailable", e);
            }
        } else if self.live.get(&session_id).map(|l| !l.backend_started).unwrap_or(true) {
            if let Err(e) = self.ensure_backend(&session_id) {
                return self.reject(command, "native_unavailable", e);
            }
        } else {
            // A prepared switch leaves the previous provider's actor running
            // until dsh confirms its own binding; the next ordinary send must
            // select the switched candidate through the same entrypoint, not
            // keep feeding the retained old actor.
            let switched_candidate = self
                .state
                .session(&session_id)
                .is_some_and(|session| session.switch_origin.is_some())
                && self.live.get(&session_id).is_some_and(|live| {
                    live.backend.is_some()
                        && self
                            .state
                            .session(&session_id)
                            .is_some_and(|session| live.binding_provider != session.provider)
                });
            if switched_candidate {
                if let Err(e) = self.ensure_backend(&session_id) {
                    return self.reject(command, "native_unavailable", e);
                }
            }
        }
        let attempt_id = new_id("turn");
        let origin_id = command
            .payload
            .get("origin_id")
            .and_then(|value| value.as_str())
            .filter(|value| !value.is_empty() && value.len() <= 160)
            .map(str::to_string)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let client_generation = self.e1_client_generation(&session_id);
        let owner_generation = self.owner_client_generation().unwrap_or(client_generation);
        let identity = E1TurnIdentity {
            session_id: session_id.clone(),
            attempt_id: attempt_id.clone(),
            origin_id: origin_id.clone(),
            owner_epoch: self.epoch,
            client_generation,
            context_generation: session.context_generation,
        };
        let e1_context = self.e1_context(&session_id, identity.clone());
        // The selection is made on accepted direct input, never on a retrieved
        // block or model payload. A packet that does not validate is dropped
        // whole; ordinary sending is not blocked by optional memory.
        let suppress_memo = command.payload.get("suppress_memo").and_then(|value| value.as_bool()).unwrap_or(false);
        let e1_packet = if native_command || suppress_memo {
            None
        } else {
            let prepared = e1_context.as_ref().and_then(|context| {
                self.live
                    .get_mut(&session_id)
                    .and_then(|live| live.e1_prepare(context))
            });
            match prepared {
                Some(packet) => match packet.validate() {
                    Ok(()) => Some(packet),
                    Err(error) => {
                        self.notice(format!("Память: памятка опущена целиком: {error}"));
                        None
                    }
                },
                None => None,
            }
        };
        if let (Some(packet), Some(context)) = (e1_packet.as_ref(), e1_context.as_ref()) {
            crate::handoff::e1_observe(
                &self.home,
                "prepared",
                serde_json::json!({
                    "attempt_id": attempt_id,
                    "origin_id": origin_id,
                    "packet_id": packet.packet_id,
                    "revision_key": packet.revision_key(),
                    "scope": context.scope,
                    "cwd": context.cwd,
                    "thread_id": context.native.as_ref().map(|native| native.thread_id.clone()),
                    "owner_epoch": self.epoch,
                    "client_generation": client_generation,
                    "context_generation": session.context_generation,
                    "reason": if session.provider == "codex" { "current-native-context-unknown" } else { "" },
                }),
            );
        }
        if let Some(live) = self.live.get_mut(&session_id) {
            live.e1_fence.set_identity(self.epoch, client_generation, session.context_generation);
            live.e1_client_generation = client_generation;
            live.e1_owner_client_generation = owner_generation;
        }
        let e1 = e1_context.map(|context| E1Envelope { identity, context, packet: e1_packet });
        let (project_id_owned, project_path) = if let Some(project) = self.state.project_of_session(&session_id) {
            (project.id.clone(), project.path.clone())
        } else if !session.scratch_path.is_empty() {
            (String::new(), session.scratch_path.clone())
        } else {
            return self.reject(command, "not_found", "session has no project and no scratch; draft preserved");
        };
        let requested_model = command
            .payload
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or(&session.model)
            .to_string();
        let requested_effort = command
            .payload
            .get("effort")
            .and_then(|v| v.as_str())
            .unwrap_or(&session.effort)
            .to_string();
        // Reject an already-impossible mandatory payload before touching the
        // draft or recording a user turn. Optional memory and the confirmed
        // native binding are checked again immediately before actor admission.
        if session.provider == "codex" && !native_command {
            let mut mandatory = String::new();
            for block in [&instructions.reference_block, &attachment_block] {
                if !block.is_empty() { mandatory.push_str(block); mandatory.push_str("\n\n"); }
            }
            mandatory.push_str(&text);
            let live = self.live.get(&session_id);
            let frame = crate::attachments::CodexStdioFrame {
                id: u64::MAX,
                thread_id: live.map(|live| live.binding_native.as_str()).unwrap_or(""),
                model: &requested_model,
                effort: &requested_effort,
                input_text: &mandatory,
            };
            if let Err(error) = crate::backend::admit_codex_input(&frame,
                live.is_some_and(|live| !live.socket_endpoint.is_empty())) {
                return self.reject(command, "too_large", format!("{error}; draft preserved"));
            }
        }
        let ctx = TurnContext {
            schema: crate::handoff::SCHEMA,
            at_ms: now_ms(),
            project_id: project_id_owned.clone(),
            project_path: project_path.clone(),
            session_id: session_id.clone(),
            provider: session.provider.clone(),
            native_session_id: session.native_session_id.clone(),
            model: requested_model.clone(),
            effort: requested_effort.clone(),
            attempt_id: attempt_id.clone(),
            user_text: if native_command {String::new()} else {text.clone()},
            sent_text: text.clone(),
            capabilities: self
                .live
                .get(&session_id)
                .map(|l| l.capabilities.clone())
                .unwrap_or(serde_json::Value::Null),
        };
        let Some(target) = self.state.session_mut(&session_id) else {
            return self.reject(command, "not_found", "session not found");
        };
        let mut message = ChatMessage::new("you", &format!("ВЫ · {}", provider_display(&session.provider)), &text);
        message.id = format!("user-{attempt_id}");
        message.status = "pending".into();
        message.meta = if native_command {"native_command"} else {"direct_user"}.into();
        message.origin_id = origin_id.clone();
        target.messages.push(message);
        target.in_flight = Some(attempt_id.clone());
        target.recovery_state="idle".into();
        target.recovery_basis=target.recovery_basis.saturating_add(1);
        target.updated_at = now_ms();
        self.dirty = true;
        if let Err(e) = self.save_state() {
            if let Some(session) = self.state.session_mut(&session_id) {
                session.in_flight = None;
                session.messages.retain(|m| m.id != format!("user-{attempt_id}"));
            }
            self.dirty = false;
            return self.reject(command, "storage_failed", format!("durable input intent not saved; send refused: {e}"));
        }
        let edit_id = command.payload.get("client_edit_id").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let (cleared, draft_revision) = if let Some(current) = self.state.session_mut(&session_id) {
            let cleared = clear_draft && current.draft == text && current.draft_edit_id == edit_id;
            if cleared {
                current.draft.clear();
                current.draft_revision = current.draft_revision.saturating_add(1);
            }
            if cleared {
                current.draft_edit_id=edit_id.clone();
                current.draft_restore_guard=Some(crate::model::DraftRestoreGuard{attempt_id:attempt_id.clone(),source_revision:expected_draft,cleared_revision:current.draft_revision,client_edit_id:edit_id.clone()});
            }
            current.updated_at = now_ms();
            (cleared, current.draft_revision)
        } else {
            (false, expected_draft)
        };
        let Some(live) = self.live.get_mut(&session_id) else {
            return self.reject(command, "native_unavailable", "live session missing");
        };
        // A durably admitted new intent starts a new diagnostic context, even
        // while native acceptance is pending. Rejected requests do not clear it.
        live.diagnostic = None;
        live.turn.pending_attempt = Some(attempt_id.clone());
        live.last_attempt = Some(attempt_id.clone());
        live.turn.attempt_id = Some(attempt_id.clone());
        live.turn.ctx = Some(ctx.clone());
        live.turn.confirmed = false;
        live.turn.writer_thread = None;
        live.turn.writer_components = None;
        live.turn.assistant.clear();
        live.turn.codex_hook_failures.clear();
        live.turn.tools.clear();
        live.turn.started_at = Some(Instant::now());
        live.turn.native_command=native_command;
        live.turn.draft_cleared = cleared;
        live.turn.draft_revision_after = draft_revision;
        live.phase = "busy".into();
        live.idle_since = None;
        let attachment_ids = session.attachments.iter()
            .filter(|item| command.payload.get("attachment_refs").and_then(|v| v.as_array()).is_some_and(|refs| refs.iter().any(|r| r.get("id").and_then(|v| v.as_str()) == Some(item.id.as_str()) && r.get("revision").and_then(|v| v.as_u64()) == Some(item.revision))))
            .map(|item| (item.id.clone(), item.revision, item.sha256.clone()))
            .collect::<Vec<_>>();
        live.queued = Some(QueuedPrompt {
            admitted_at: Instant::now(),
            attempt_id: attempt_id.clone(),
            original: text,
            requested_model,
            requested_effort,
            requested_mode: session.requested_mode.clone(),
            config_revision: expected_config,
            ctx,
            instructions,
            attachment_block,
            attachment_ids,
            native_command,
            draft_cleared: cleared,
            draft_revision_after: draft_revision,
            e1,
        });
        live.status = "Подготовка хода…".into();
        if let Err(error)=self.save_state() {
            if let Some(queued)=self.live.get_mut(&session_id).and_then(|l|l.queued.take()) {
                self.fail_queued_before_send(&session_id,&queued,"failed","clear ownership could not be persisted");
            }
            return self.reject(command,"storage_failed",error);
        }
        if let Err(e) = self.try_send_queued(&session_id) {
            self.status_line = e.clone();
            let code = if e.starts_with("native_frame_too_large:") { "too_large" } else { "native_unavailable" };
            return self.reject(command, code, e);
        }
        let mut receipt = CommandReceipt::accepted(
            &command.request_id,
            &command.op,
            self.seq.saturating_add(1),
            "input accepted and durably recorded",
        );
        let mut result = serde_json::to_value(ChatSendResult {
            attempt_id,
            config_revision: expected_config,
            draft_ack: DraftAck { session_id, draft_revision, client_edit_id: edit_id, cleared },
        }).unwrap_or(serde_json::Value::Null);
        if let Some(object) = result.as_object_mut() {
            // The exact E1 origin is part of the accepted-send evidence; a
            // correction names it instead of guessing "the last reply".
            object.insert("origin_id".into(), serde_json::Value::String(origin_id));
        }
        receipt.result = result;
        receipt
    }

    fn try_send_queued(&mut self, session_id: &str) -> Result<(), String> {
        if self.live.get(session_id).and_then(|l|l.queued.as_ref()).is_some_and(|q|q.admitted_at.elapsed()>Duration::from_secs(30)) {
            if let Some(queued)=self.live.get_mut(session_id).and_then(|l|l.queued.take()) {
                self.fail_queued_before_send(session_id,&queued,"failed","native readiness/configuration budget expired before Prompt");
                self.drop_backend(session_id);
            }
            return Err("native readiness/configuration timeout; no Prompt was sent".into());
        }
        let (connected, models_empty, catalog, has_backend, provider) = {
            let Some(live) = self.live.get(session_id) else {
                return Ok(());
            };
            if live.queued.is_none() {
                return Ok(());
            }
            (
                live.connected,
                live.catalog.models.is_empty(),
                live.catalog.clone(),
                live.backend.is_some(),
                live.binding_provider.clone(),
            )
        };
        if !connected {
            if let Some(live) = self.live.get_mut(session_id) {
                live.status = "Ожидание native handshake; отправка не выполнена".into();
            }
            return Ok(());
        }
        // Headless providers can dispatch on their binding without a catalogue.
        let headless = matches!(provider.as_str(), "dsh" | "grok" | "mlai");
        if models_empty && !headless {
            if let Some(live) = self.live.get_mut(session_id) {
                live.status = "Ожидание реального каталога модели; отправка не выполнена".into();
            }
            return Ok(());
        }
        if !has_backend {
            return Ok(());
        }
        if let Some(live)=self.live.get_mut(session_id) {
            if live.native_background_pending()||live.cleanup_pending||!live.permissions.is_empty() {
                live.status="Known native task, permission, or cleanup is pending; model turn has not been sent".into();return Ok(());
            }
            if live.mode_pending||live.queued.as_ref().is_some_and(|q|!q.requested_mode.is_empty()&&q.requested_mode!=live.effective_mode) {
                live.status="Native mode confirmation pending; model turn has not been sent".into();
                return Ok(());
            }
        }
        if let Err(error) = self.admit_ordinary_inner(session_id, true) {
            let Some(queued) = self.live.get_mut(session_id).and_then(|live| live.queued.take()) else { return Ok(()); };
            self.fail_queued_before_send(session_id, &queued, "failed", &error);
            return Err(error);
        }
        let Some(queued) = self.live.get_mut(session_id).and_then(|l| l.queued.take()) else {
            return Ok(());
        };
        let model = if headless {
            if queued.requested_model.is_empty() {
                self.state.session(session_id).map(|session| session.model.clone()).unwrap_or_default()
            } else {
                queued.requested_model.clone()
            }
        } else if !queued.requested_model.is_empty() {
            if !catalog.models.iter().any(|m| m.id == queued.requested_model) {
                let message = format!(
                    "requested model {:?} is not in the provider-reported catalog; no native send",
                    queued.requested_model
                );
                self.fail_queued_before_send(session_id, &queued, "failed", &message);
                return Err(message);
            }
            queued.requested_model.clone()
        } else if !self.live.get(session_id).is_some_and(|live| live.effective_model.is_empty())
            && catalog.models.iter().any(|m| self.live.get(session_id).is_some_and(|live| m.id == live.effective_model))
        {
            self.live.get(session_id).map(|live| live.effective_model.clone()).unwrap_or_default()
        } else {
            let message = "model is unconfirmed; no silent default and no native send".to_string();
            self.fail_queued_before_send(session_id, &queued, "failed", &message);
            return Err(message);
        };
        let efforts = catalog
            .models
            .iter()
            .find(|m| m.id == model)
            .map(|m| m.efforts.clone())
            .unwrap_or_default();
        let effort = if headless {
            if queued.requested_effort.is_empty() {
                self.state.session(session_id).map(|session| session.effort.clone()).unwrap_or_default()
            } else {
                queued.requested_effort.clone()
            }
        } else if !queued.requested_effort.is_empty() {
            // With no model-local list there is no confirmed value to send.
            if efforts.is_empty() || !efforts.iter().any(|e| e.id == queued.requested_effort) {
                let message = format!(
                    "requested effort {:?} is not offered for model {:?}; no native send",
                    queued.requested_effort, model
                );
                self.fail_queued_before_send(session_id, &queued, "failed", &message);
                return Err(message);
            }
            queued.requested_effort.clone()
        } else {
            let default_effort = catalog.models.iter().find(|m| m.id == model).map(|m| m.default_effort.clone()).unwrap_or_default();
            let fallback_effort=self.live.get(session_id)
                .filter(|live|live.effective_model==model&&efforts.iter().any(|choice|choice.id==live.effective_effort))
                .map(|live|live.effective_effort.clone()).unwrap_or(default_effort);
            match presentation::confirmed_effort(&efforts, &fallback_effort, "") {
                Some(value) => value,
                None => {
                    let message = "effort is unconfirmed; no silent default and no native send".to_string();
                    self.fail_queued_before_send(session_id, &queued, "failed", &message);
                    return Err(message);
                }
            }
        };
        if self.state.session(session_id).is_some_and(|s| s.config_revision != queued.config_revision) {
            let message = "config revision changed after admission; no native send".to_string();
            self.fail_queued_before_send(session_id, &queued, "failed", &message);
            return Err(message);
        }
        if !self.mode_request_supported(session_id, &queued.ctx.provider, &queued.requested_mode) {
            let message = "admitted mode is not a verified adapter effect; no native send".to_string();
            self.fail_queued_before_send(session_id, &queued, "failed", &message);
            return Err(message);
        }
        let instruction_root = if queued.ctx.project_id.is_empty() { None } else { Some(PathBuf::from(&queued.ctx.project_path)) };
        if let Err(error) = crate::instructions::recheck(&queued.instructions, instruction_root.as_deref()) {
            let message = format!("instruction source is stale: {error}");
            self.fail_queued_before_send(session_id, &queued, "failed", &message);
            return Err(message);
        }
        if let Some(session) = self.state.session(session_id) {
            for (id, revision, sha) in &queued.attachment_ids {
                let Some(staged) = session.attachments.iter().find(|item| &item.id == id && item.revision == *revision && &item.sha256 == sha) else {
                    let message = format!("attachment {id} is no longer the captured revision");
                    self.fail_queued_before_send(session_id, &queued, "failed", &message);
                    return Err(message);
                };
                if let Err(error) = crate::attachments::verify_source(staged) {
                    let message = format!("attachment source changed before send: {error}");
                    self.fail_queued_before_send(session_id, &queued, "failed", &message);
                    return Err(message);
                }
                if let Err(error) = crate::attachments::read_staged_in(&self.home, session_id, staged) {
                    let message = format!("staged attachment changed before send: {error}");
                    self.fail_queued_before_send(session_id, &queued, "failed", &message);
                    return Err(message);
                }
            }
        }
        let e1_envelope = queued.e1.clone();
        let mark_context = e1_envelope.as_ref().and_then(|envelope| {
            self.e1_context(&session_id, envelope.identity.clone())
        }).filter(|context| {
            context.native.as_ref().is_some_and(|native| {
                !native.thread_id.is_empty() && native.adapter == "codex"
            })
        });
        let owner_epoch = self.epoch;
        let e1_home = self.home.clone();
        let context_generation = self
            .state
            .session(session_id)
            .map(|session| session.context_generation)
            .unwrap_or(0);
        let mut e1_admit_error: Option<String> = None;
        let mut e1_admission: Option<E1Admission> = None;
        let mut admitted_delivery: Option<E1Delivery> = None;
        let mut mark_pending: Option<E1Mark> = None;
        let mut dispatch_error: Option<String> = None;
        let mut ctx = queued.ctx.clone();
        let (sent_text, notices, send_ok) = {
            let Some(live) = self.live.get_mut(session_id) else {
                return Ok(());
            };
            // The direct-user memory seam runs only for trusted direct input.
            // Reference/delegated/system never reaches this method.
            let prefix = if queued.native_command {None} else {live.memory.before_send(&ctx)};
            let mut notices = live.memory.take_notices();
            live.e1_delivery = None;
            // Host-side memory admission: checks the exact prepared revision,
            // visibility and confirmed thread. The actor re-checks the sealed
            // admission at the actual turn/start serialization below.
            let mut admitted_packet: Option<(E1Packet, E1Context)> = None;
            if !queued.native_command {
                if let Some(envelope) = e1_envelope.as_ref() {
                    if let Some(packet) = envelope.packet.as_ref() {
                        let binding = (!live.binding_native.is_empty()).then(|| E1NativeBinding {
                            adapter: queued.ctx.provider.clone(),
                            connection_id: format!("{session_id}/{}", live.connection_epoch),
                            thread_id: live.binding_native.clone(),
                            turn_id: None,
                        });
                        match e1_admit_gate(
                            &envelope.identity,
                            &envelope.context,
                            live.e1_client_generation,
                            context_generation,
                            binding,
                        ) {
                            Ok(admitted) => match live.e1_admit(&admitted, packet) {
                                Ok(()) => admitted_packet = Some((packet.clone(), admitted)),
                                Err(error) => e1_admit_error = Some(error),
                            },
                            Err(error) => e1_admit_error = Some(error),
                        }
                    }
                }
            }
            let continuation = if !queued.native_command && queued.ctx.provider == "dsh" && queued.ctx.native_session_id.is_none() {
                Self::first_dsh_context(self.state.session(session_id)).to_owned()
            } else {
                String::new()
            };
            let mut sent_text = String::new();
            if !continuation.is_empty() {
                sent_text.push_str(&continuation);
                sent_text.push_str("\n\n");
            }
            if !queued.instructions.reference_block.is_empty() {
                sent_text.push_str(&queued.instructions.reference_block);
                sent_text.push_str("\n\n");
            }
            if !queued.attachment_block.is_empty() {
                sent_text.push_str(&queued.attachment_block);
                sent_text.push_str("\n\n");
            }
            if let Some(prefix) = prefix.filter(|p| !p.trim().is_empty()) {
                sent_text.push_str(&prefix);
                sent_text.push_str("\n\n");
            }
            if let Some((packet, admitted_context)) = &admitted_packet {
                admitted_delivery = Some(E1Delivery {
                    attempt_id: queued.attempt_id.clone(),
                    context: admitted_context.clone(),
                    packet: packet.clone(),
                });
                let origin_id = e1_envelope
                    .as_ref()
                    .map(|envelope| envelope.identity.origin_id.clone())
                    .unwrap_or_default();
                e1_admission = Some(E1Admission::from_packet(
                    &queued.attempt_id,
                    &origin_id,
                    packet,
                    owner_epoch,
                    live.e1_client_generation,
                    context_generation,
                    live.e1_fence.memory_epoch(),
                ));
                if let Some(admission) = &e1_admission {
                    crate::handoff::e1_observe(
                        &e1_home,
                        "admitted",
                        serde_json::json!({
                            "attempt_id": admission.attempt_id,
                            "origin_id": admission.origin_id,
                            "packet_id": admission.packet_id,
                            "revision_key": admission.revision_key,
                            "client_generation": admission.client_generation,
                            "context_generation": admission.context_generation,
                            "memory_epoch": admission.memory_epoch,
                            "thread_id": live.binding_native,
                            "reason": if queued.ctx.provider == "codex" { "current-native-context-unknown" } else { "" },
                        }),
                    );
                }
            }
            if !queued.native_command {
                if let Some(context) = mark_context.as_ref() {
                    if live.e1_mark.is_some() {
                        notices.push("Отметка отзыва уже отправлена в неизвестном ходе; повтор не создаётся.".into());
                    } else {
                        match live.e1_withdrawal_mark(context, None) {
                            Ok(Some(mark)) => match live.e1_stage_mark(context, &mark) {
                                Ok(()) => {
                                    crate::handoff::e1_observe(
                                        &e1_home,
                                        "mark-staged",
                                        serde_json::json!({
                                            "attempt_id": queued.attempt_id.clone(),
                                            "event_id": mark.event_id.clone(),
                                            "retired": mark.retired.clone(),
                                            "withdrawn": mark.withdrawn.clone(),
                                            "mark_sha256": sha256(&mark.text),
                                            "thread_id": context.native.as_ref().map(|native| native.thread_id.clone()),
                                        }),
                                    );
                                    mark_pending = Some(E1Mark {
                                        attempt_id: queued.attempt_id.clone(),
                                        context: context.clone(),
                                        mark,
                                    });
                                }
                                Err(error) => {
                                    notices.push(format!(
                                        "Память: отметка отзыва не подготовлена, обычная отправка продолжена: {error}"
                                    ));
                                }
                            },
                            Ok(None) => {}
                            Err(error) => {
                                notices.push(format!(
                                    "Память: отметка отзыва не подана, обычная отправка продолжена: {error}"
                                ));
                            }
                        }
                    }
                }
            }
            let reference=sent_text.clone();
            if queued.native_command { sent_text=format!("{}\n\n{}",queued.original,reference); }
            else { sent_text.push_str(&queued.original); }
            ctx.model = model.clone();
            ctx.effort = effort.clone();
            ctx.sent_text = match &e1_admission {
                Some(admission) => format!("{}\n\n{}", admission.text, sent_text),
                None => sent_text.clone(),
            };
            live.status = "Отправка…".into();
            let expected_thread_id = if !live.binding_native.is_empty() {
                live.binding_native.clone()
            } else {
                admitted_delivery.as_ref()
                    .and_then(|delivery| delivery.context.native.as_ref().map(|native| native.thread_id.clone()))
                    .or_else(|| mark_pending.as_ref().and_then(|mark| mark.context.native.as_ref().map(|native| native.thread_id.clone())))
                    .unwrap_or_default()
            };
            let input = InputIdentity {
                attempt_id: queued.attempt_id.clone(),
                owner_epoch: self.epoch,
                client_generation: live.e1_client_generation,
                context_generation: live.e1_fence.context_generation(),
                connection_id: format!("{session_id}/{}", live.connection_epoch),
                thread_id: expected_thread_id,
            };
            if queued.ctx.provider == "codex" && !queued.native_command {
                let input_text = crate::backend::compose_turn_input(
                    e1_admission.as_ref().map(|memo| memo.text.as_str()),
                    mark_pending.as_ref().map(|pending| pending.mark.text.as_str()),
                    &sent_text,
                );
                let frame = crate::attachments::CodexStdioFrame {
                    id: u64::MAX,
                    thread_id: &input.thread_id,
                    model: &model,
                    effort: &effort,
                    input_text: &input_text,
                };
                if let Err(error) = crate::backend::admit_codex_input(&frame, !live.socket_endpoint.is_empty()) {
                    dispatch_error = Some(format!("native_frame_too_large: {error}; draft preserved"));
                }
            }
            // Pin the first potentially effective Codex send before the actor
            // can see it. Writer acknowledgements can be lost at shutdown.
            if dispatch_error.is_none() && provider == "codex"
                && self.state.session(session_id).is_some_and(|s| s.native_binding_provisional) {
                if input.thread_id.is_empty() || self.state.session(session_id)
                    .and_then(|s| s.native_session_id.as_deref()) != Some(input.thread_id.as_str()) {
                    dispatch_error = Some("Codex не подтвердил адрес подготовленной беседы.".into());
                } else {
                    self.state.session_mut(session_id).expect("queued session").native_binding_provisional = false;
                    if let Err(error) = store::save(&self.home, &self.state) {
                        self.state.session_mut(session_id).expect("queued session").native_binding_provisional = true;
                        dispatch_error = Some(format!("Не удалось сохранить адрес беседы до отправки: {error}"));
                    } else {
                        ctx.native_session_id = Some(input.thread_id.clone());
                    }
                }
            }
            live.turn.ctx = Some(ctx.clone());
            let send_ok = dispatch_error.is_none() && live.backend.as_ref().map(|backend| {
                if queued.native_command {
                    backend.send(NativeCommand::SlashPrompt{attempt_id:queued.attempt_id.clone(),text:queued.original.clone(),reference,model:model.clone(),effort:effort.clone(),expected_mode:queued.requested_mode.clone()})
                } else {
                    backend.send(NativeCommand::PromptInput {
                        attempt_id: queued.attempt_id.clone(),
                        text: sent_text.clone(),
                        memo: e1_admission.clone(),
                        mark: mark_pending.as_ref().map(|pending| pending.mark.clone()),
                        fence: live.e1_fence.clone(),
                        input,
                        model: model.clone(),
                        effort: effort.clone(),
                        expected_mode: queued.requested_mode.clone(),
                    })
                }
            }).unwrap_or(false);
            if send_ok {
                live.e1_delivery = admitted_delivery.clone().filter(|delivery| {
                    delivery.context.native.as_ref().is_some_and(|native| native.adapter == "codex")
                });
                if let Some(mark) = mark_pending.clone() { live.e1_mark = Some(mark); }
            } else if let Some(mark) = mark_pending.clone() {
                match live.e1_release_unwritten_mark(&mark.context, &mark.mark) {
                    Ok(()) => {
                        crate::handoff::e1_observe(&e1_home, "mark-unwritten", serde_json::json!({
                            "attempt_id": mark.attempt_id.clone(),
                            "event_id": mark.mark.event_id.clone(),
                            "reason": "actor queue rejected before write",
                        }));
                    }
                    Err(error) => notices.push(format!(
                        "Память: не удалось снять неотправленную отметку: {error}"
                    )),
                }
            }
            (sent_text, notices, send_ok)
        };
        if let Some(admission) = &e1_admission {
            crate::handoff::e1_observe(
                &self.home,
                if send_ok { "queued" } else { "queue-rejected" },
                serde_json::json!({
                    "attempt_id": admission.attempt_id,
                    "origin_id": admission.origin_id,
                    "packet_id": admission.packet_id,
                    "revision_key": admission.revision_key,
                    "input_bytes": admission.text.len() + sent_text.len(),
                    "client_generation": admission.client_generation,
                    "context_generation": admission.context_generation,
                    "memory_epoch": admission.memory_epoch,
                }),
            );
        }
        for notice in notices {
            self.notice(notice);
        }
        if let Some(error) = e1_admit_error {
            // Optional memory never blocks the ordinary answer; only the memo
            // is dropped. A required-right failure is a different path.
            self.notice(format!("Память: памятка не подана, обычная отправка продолжена: {error}"));
        }
        if !send_ok {
            if let Some(error) = dispatch_error {
                self.fail_queued_before_send(session_id, &queued, "failed", &error);
                return Err(error);
            }
            self.fail_queued_before_send(session_id, &queued, "unknown", "adapter admission failed; no automatic retry");
            return Err("backend did not accept prompt; input remains unknown, no automatic retry".into());
        }
        self.record_prompt_stage(session_id, "queued", None);
        if let Some(live) = self.live.get_mut(session_id) {
            live.instructions = crate::instructions::mark_submitted(&queued.instructions);
            live.instruction_attempt = Some(queued.attempt_id.clone());
        }
        if let Some(session) = self.state.session_mut(session_id) {
            session.updated_at = now_ms();
            if let Some(message) = session
                .messages
                .iter_mut()
                .find(|m| m.id == format!("user-{}", queued.attempt_id))
            {
                message.status = "sent".into();
            }
        }
        let _ = sent_text;
        self.dirty = true;
        Ok(())
    }

    fn fail_queued_before_send(
        &mut self,
        session_id: &str,
        queued: &QueuedPrompt,
        status: &str,
        detail: &str,
    ) {
        if let Some(live) = self.live.get_mut(session_id) {
            live.turn.pending_attempt = None;
            live.turn.attempt_id = None;
            live.queued = None;
            live.status = detail.into();
            if !queued.native_command { live.memory.after_turn(&queued.ctx, &TurnOutcome {
                status:status.into(), detail:detail.into(), turn_id_source:"none".into(), ..Default::default()
            }); }
        }
        if let Some(session) = self.state.session_mut(session_id) {
            session.in_flight = None;
            session.last_outcome=Some(crate::model::ObservedOutcome{attempt_id:queued.attempt_id.clone(),state:normalized_terminal(status).into(),source:if status=="cancelled"{crate::model::OutcomeSource::HostPreDispatchStop}else{crate::model::OutcomeSource::AdapterRejection},observed_at:now_ms(),connection_epoch:None,native_session_id:session.native_session_id.clone(),native_turn_id:None,cause:None});
            session.recovery_state=if status=="unknown" {"unknown"}else{"interrupted"}.into();
            session.recovery_basis=session.recovery_basis.saturating_add(1);
            store::restore_draft(session, &queued.attempt_id, &queued.original);
            session.draft_restore_guard=None;
            if let Some(message) = session
                .messages
                .iter_mut()
                .find(|m| m.id == format!("user-{}", queued.attempt_id))
            {
                message.status = status.into();
            }
            session.messages.push(ChatMessage::new(
                "notice",
                "СИСТЕМА",
                &format!("Ход не отправлен: {detail}. Автоматического повтора нет."),
            ));
        }
        self.dirty = true;
    }

    fn command_chat_stop(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let Some(session_id) = session_id_from(command) else {
            return self.reject(command, "invalid_argument", "session_id missing");
        };
        if !self.current_client_valid_for(&session_id) {
            return self.reject(command, "stale_client", "Stop belongs to another confirmed GUI client");
        }
        if self.state.session(&session_id).map(Session::is_work).unwrap_or(false) {
            return self.stop_work(command);
        }
        if self.live.get(&session_id).is_some_and(|live| live.input_lease != "gui") {
            return self.reject(command, "lease_held", "native TUI owns the exact Stop; GUI Stop does not cross the lease");
        }
        if let Some(l)=self.live.get_mut(&session_id) {
            if l.turn.attempt_id.is_none()&&l.queued.is_none()&&l.scope_retained(){
                let attempt=l.last_attempt.clone().unwrap_or_default();
                if command.payload.get("attempt_id").and_then(|v|v.as_str())!=Some(attempt.as_str()){return self.reject(command,"stale_revision","background Stop must address its exact source attempt");}
                l.cleanup_pending=true;l.cleanup_attempt=Some(attempt);l.cleanup_requested=false;l.phase="cleanup_pending".into();
            }
        }
        if let Some(live)=self.live.get_mut(&session_id) {
            if live.cleanup_pending {
                let attempt=live.cleanup_attempt.clone().unwrap_or_default();
                if command.payload.get("attempt_id").and_then(|v|v.as_str())!=Some(attempt.as_str()) {
                    return self.reject(command,"stale_revision","Stop must address the exact cleanup attempt");
                }
                let sent=live.backend.as_ref().is_some_and(|b|b.send(NativeCommand::Retire{attempt_id:attempt}));
                live.cleanup_requested=sent;
                return if sent {CommandReceipt::accepted(&command.request_id,&command.op,self.seq,"owned cleanup requested; terminal confirmation pending")}
                    else {self.reject(command,"native_unavailable","cleanup command was not admitted")};
            }
        }
        let attempt = command.payload.get("attempt_id").and_then(|v| v.as_str()).map(str::to_string)
            .or_else(|| {
                self.state
                    .session(&session_id)
                    .and_then(|s| s.in_flight.clone())
            });
        let Some(attempt) = attempt else {
            return self.reject(command, "not_found", "no current native attempt");
        };
        let Some(live) = self.live.get_mut(&session_id) else {
            return self.reject(command, "native_unavailable", "live session not found");
        };
        if live.turn.attempt_id.as_deref() != Some(attempt.as_str())
            && live.turn.pending_attempt.as_deref() != Some(attempt.as_str())
        {
            return self.reject(command, "stale_revision", "Stop refers to another attempt");
        }
        if let Some(queued) = live.queued.take() {
            self.fail_queued_before_send(&session_id, &queued, "cancelled", "Stop cancelled the local queued input before native admission");
            return CommandReceipt::accepted(&command.request_id, &command.op, self.seq.saturating_add(1), "local queued input cancelled before native admission");
        }
        let Some(backend) = &live.backend else {
            return self.reject(command, "native_unavailable", "native connection is not live");
        };
        if !backend.send(NativeCommand::Cancel { attempt_id: attempt.clone() }) {
            return self.reject(command, "native_unavailable", "native connection did not accept Stop");
        }
        live.status = "Останавливаю…".into();
        CommandReceipt::accepted(&command.request_id, &command.op, self.seq.saturating_add(1), "native attempt stop requested; grant not revoked")
    }
}

fn provider_display(provider: &str) -> &'static str {
    match provider {
        "grok" => "GROK",
        "dsh" => "DSH",
        "mlai" => "ML.AI",
        _ => "CODEX",
    }
}

fn provider_label(provider: &str) -> &'static str {
    match provider {
        "grok" => "Grok",
        "dsh" => "DSH",
        "mlai" => "ML.AI",
        _ => "Codex",
    }
}

/// The short local admission boundary for an already prepared memo. It fails
/// closed on any generation change or missing confirmed native thread, so a
/// stale packet can never ride into a different client/context/turn.
fn e1_admit_gate(
    identity: &E1TurnIdentity,
    context: &E1Context,
    live_generation: u64,
    context_generation: u64,
    binding: Option<E1NativeBinding>,
) -> Result<E1Context, String> {
    if identity.client_generation != live_generation {
        return Err("client generation changed; prepared memo is stale".into());
    }
    if identity.context_generation != context_generation {
        return Err("context generation changed; prepared memo is stale".into());
    }
    let Some(binding) = binding.filter(|binding| !binding.thread_id.trim().is_empty()) else {
        return Err("native thread is not confirmed; no final admission".into());
    };
    let mut admitted = context.clone();
    admitted.native = Some(binding);
    Ok(admitted)
}

fn actor_pinned(session_id: &str, work_session: Option<&str>, session_is_work: bool, live: &LiveSession) -> bool {
    session_is_work || live.scope_retained() || work_session == Some(session_id)
}


fn to_mem_revision(revision: &crate::handoff::E1Revision) -> fractal_mem::E1Revision {
    fractal_mem::E1Revision {
        source_id: revision.source_id.clone(),
        memory_id: revision.memory_id.clone(),
        revision: revision.revision,
    }
}

fn prompt_stage_rank(stage: &str) -> u8 {
    match stage {
        "queued" | "not-sent" => 0,
        "written" => 1,
        "accepted" => 2,
        "terminal" => 3,
        _ => 0,
    }
}

fn normalized_terminal(status:&str)->&str {
    match status {"completed"|"done"|"end_turn"=>"completed","cancelled"|"interrupted"=>"cancelled","failed"|"error"=>"failed","refused"=>"refused","max_tokens"=>"max_tokens",_=>"unknown"}
}

fn valid_child_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 80 && name != "." && name != ".."
        && !name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        && !name.ends_with(' ') && !name.ends_with('.')
}

fn create_scratch(home: &Path, session_id: &str) -> Result<PathBuf, String> {
    let path=crate::bounded::owned_scratch(home,session_id)?;
    if path.exists() { return Err("scratch path already exists and was not adopted".into()); }
    crate::owned_io::directory(&path,true).map_err(|e|format!("owned scratch create: {e}"))
}

fn linked_reference(source: &Session) -> (String,bool) {
    let mut text=format!("Historical reference from session {} (recovery {}, basis {}). Previous unknown effects are not permission to repeat them.\n",source.id,source.recovery_state,source.recovery_basis);
    let mut inherited_truncated=false;
    if let Some(previous)=&source.linked_context {
        let mut end=previous.text.len().min(12*1024);
        while !previous.text.is_char_boundary(end){end-=1;}
        text.push_str(&format!("\n[older quoted reference source={} sha256={}]\n{}\n",previous.source_session_id,previous.sha256,&previous.text[..end]));
        inherited_truncated=end<previous.text.len()||previous.truncated;
    }
    let mut selected=source.messages.iter().filter(|m|matches!(m.role.as_str(),"you"|"assistant"|"tool")).rev().take(12).collect::<Vec<_>>();
    selected.reverse(); let mut truncated=inherited_truncated||source.messages.len()>selected.len();
    for message in selected {
        let header=format!("\n[quoted {} id={} status={}]\n",message.role,message.id,message.status);
        let remaining=(32*1024usize).saturating_sub(text.len()+header.len());
        if remaining==0 {truncated=true;break;}
        text.push_str(&header);
        let mut end=remaining.min(6*1024).min(message.body.len());
        while !message.body.is_char_boundary(end) {end-=1;}
        text.push_str(&message.body[..end]);
        if end<message.body.len() {truncated=true;}
    }
    (text,truncated)
}

fn safe_cause(live: &LiveSession) -> Option<SafeCause> {
    let diagnostic = live.diagnostic.as_ref()?;
    if !diagnostic.kind.is_cause() || diagnostic.history_only { return None; }
    let (code, message, next) = match diagnostic.kind {
        crate::diagnostics::Kind::AuthError => ("auth_unconfirmed", "native CLI reported an authentication error", "restore authentication using the selected native CLI's normal sign-in or credential settings, then explicitly send a new request"),
        crate::diagnostics::Kind::AccessDenied => ("access_denied", "native access was denied", "answer the exact offered permission or start a later attempt"),
        crate::diagnostics::Kind::RpcError => ("native_rpc", "native call failed and the raw detail was excluded", "inspect this attempt before any new effect"),
        crate::diagnostics::Kind::SpawnFailed => ("spawn_failed", "native process did not start", "prepare again after the spawn fact is reviewed"),
        crate::diagnostics::Kind::WriteFailed | crate::diagnostics::Kind::ReadFailed | crate::diagnostics::Kind::ProtocolInvalid | crate::diagnostics::Kind::RecordLimit => {
            ("native_io", "native IO or protocol limit ended the attempt", "keep the partial result and do not treat it as success")
        }
        _ => ("native_fault", "native actor reported a fault and the raw detail was excluded", "inspect the session before another effect"),
    };
    Some(SafeCause { code: code.into(), message: message.into(), next_action: Some(next.into()) })
}

impl Host {
    /// The private worker receives project-wide writes. Use the actual launch
    /// ceiling or an observed scope of this binding, never a UI mode label.
    fn private_worker_exceeds_ceiling(&self, source_id: &str) -> bool {
        let Some(source) = self.state.session(source_id) else { return true };
        matches!(crate::backend::fixed_chat_mode(&source.provider), Some("ask" | "plan"))
            || (source.provider == "dsh" && source.dsh_launch_permission() != Some("workspace-write"))
            || self.selected_live(source_id).is_some_and(|live| live.scope_confirmed
                && matches!(live.scope_kind, ScopeKind::ReadOnly { .. }))
    }

    /// Read-only choice of the exact project for a work.start. A registered
    /// project is returned as-is; a canonical path this host has not registered
    /// yields an unregistered candidate. Nothing is written here, so every
    /// refusal that follows leaves the host without a new project.
    fn select_work_project(&self, command: &CommandEnvelope) -> Result<(crate::model::Project, PathBuf), CommandReceipt> {
        let named = match command.payload.get("project_id").and_then(|v| v.as_str()) {
            Some(project_id) => match self.state.projects.iter().find(|p| p.id == project_id).cloned() {
                Some(project) => Some(project),
                None => return Err(self.reject(command, "no_project", "exact work project not found")),
            },
            None => match command.payload.get("project_path").and_then(|v| v.as_str()) {
                Some(_) => None,
                None => return Err(self.reject(command, "invalid_argument",
                    "work names neither an exact project_id nor a canonical project_path; the viewer selection is not a route")),
            },
        };
        let root = match named.as_ref().map(|project| project.path.clone()) {
            Some(path) => std::fs::canonicalize(&path),
            None => {
                let Some(raw) = command.payload.get("project_path").and_then(|v| v.as_str()) else {
                    return Err(self.reject(command, "invalid_argument", "work project_path missing"));
                };
                std::fs::canonicalize(raw)
            }
        };
        let project_root = match root {
            Ok(path) if path.is_dir() => normalize_windows_path(&path),
            _ => return Err(self.reject(command, "invalid_argument", "project root unavailable; no writable admission")),
        };
        if let Err(e) = fractal_control::scope::separate_home(&self.home, &project_root) {
            return Err(self.reject(
                command,
                "scope_rejected",
                format!("authority home and writable project must be non-overlapping siblings: {e}"),
            ));
        }
        let text = project_root.to_string_lossy().to_string();
        let project = match named {
            Some(project) if crate::passport::same_address(&project.path, &text) => project,
            _ => match self.state.projects.iter()
                .find(|p| crate::passport::same_address(&p.path, &text)).cloned()
            {
                Some(project) => project,
                None => crate::model::Project::new(&project_root),
            },
        };
        Ok((project, project_root))
    }

    /// The single write that registers a project for an ordinary work.start.
    /// It runs after the mode, request/route and basis refusals, so a refused
    /// start never leaves a project behind. A project that is already
    /// registered, or whose canonical path is, is returned unchanged.
    fn admit_work_project(&mut self, candidate: crate::model::Project, root: &Path) -> Result<(crate::model::Project, bool), String> {
        let text = root.to_string_lossy().to_string();
        if let Some(existing) = self.state.projects.iter()
            .find(|p| p.id == candidate.id || crate::passport::same_address(&p.path, &text)).cloned()
        {
            self.state.active_project = Some(existing.id.clone());
            return Ok((existing, false));
        }
        let previous_active = self.state.active_project.clone();
        let previous_session = self.state.active_session.clone();
        let id = self.state.ensure_project(root);
        let Some(project) = self.state.projects.iter().find(|p| p.id == id).cloned() else {
            return Err("project registration produced no project".into());
        };
        if let Err(error) = self.save_state() {
            self.state.projects.retain(|p| p.id != id);
            self.state.active_project = previous_active;
            self.state.active_session = previous_session;
            return Err(error);
        }
        Ok((project, true))
    }

    fn command_work_start(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        // A presented permission is checked against the address this host
        // already issued, before any project, worker or new work exists.
        if command.payload.get("work_id").is_some() || command.payload.get("passport").is_some() {
            return self.present_issued_passport(command);
        }
        // Presence is meaningful at this effect boundary. A malformed source,
        // mode or executor must never turn into the legacy/default route.
        if let Err((code, message)) = validate_work_start_fields(&command.payload) {
            return self.reject(command, code, message);
        }
        if self.admitting_project.is_some() { return self.reject(command, "busy", "another work admission is in progress"); }
        if self.work_session.is_some() { return self.reject(command, "busy", "the previous coordinator has not finished its owned cleanup/adoption"); }
        if command.payload.get("passport").is_some() {
            return self.reject(command, "access_denied",
                "a passport address is issued only by a confirmed card decision; the caller cannot choose the object from its own request");
        }
        if command.payload.get("mode").and_then(|v| v.as_str()).is_some_and(|mode| mode != MODE_CODEX_DSH_PRIVATE_V1 && mode != MODE_ADDRESSED_RETURN_V1) {
            return self.reject(command, "unsupported_mode", "unknown work mode; no primary switch or policy downgrade");
        }
        let goal = command
            .payload
            .get("goal")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if goal.is_empty() {
            return self.reject(command, "invalid_argument", "work goal is empty");
        }
        if goal.len() > GOAL_LIMIT_BYTES {
            return self.reject(command, "too_large", "coordinated goal exceeds 16 KiB");
        }
        // Choosing the exact project is read-only: a canonical path that this
        // host has not registered yet becomes a candidate, and the single write
        // that registers it happens only after every refusal below.
        let (project, project_root) = match self.select_work_project(command) {
            Ok(selected) => selected,
            Err(receipt) => return receipt,
        };
        let from_session = command.payload.get("from_session").and_then(|v| v.as_str()).map(str::to_string);
        if let Some(from) = &from_session {
            if self.state.session(from).is_none() {
                return self.reject(command, "not_found", "selected source session not found");
            }
            if !project.sessions.iter().any(|session| &session.id == from) {
                return self.reject(command, "target_mismatch", "source session does not belong to the exact work project");
            }
        }
        let zones = match command.payload.get("zones") {
            None => Vec::new(),
            Some(serde_json::Value::Array(items)) if items.iter().all(|item| item.is_string()) =>
                items.iter().map(|item| item.as_str().unwrap().to_string()).collect::<Vec<_>>(),
            Some(_) => return self.reject(command, "invalid_argument", "zones must be an array of strings"),
        };
        if command.payload.get("authorize").is_some_and(|value| !value.is_boolean()) {
            return self.reject(command, "invalid_argument", "authorize must be a boolean");
        }
        let executor = command.payload.get("executor").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let authorize = command.payload.get("authorize").and_then(|v| v.as_bool()).unwrap_or(false);
        let requested_mode = command.payload.get("mode").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let selected = from_session.as_ref().and_then(|id| self.state.session(id));
        let attached = selected.and_then(|session| self.live.get(&session.id).map(|live| {
            live.connected && live.backend.is_some() && !live.binding_native.is_empty()
                && live.binding_provider == session.provider
                && session.native_session_id.as_deref() == Some(live.binding_native.as_str())
        })).unwrap_or(false);
        let decision = fractal_control::route::assess(&fractal_control::route::RouteQuery {
            requested_mode,
            primary_provider: selected.map(|s| s.provider.clone()).unwrap_or_else(|| "codex".into()),
            worker: executor,
            logical_session_id: from_session.clone().unwrap_or_default(),
            session_mode: selected.map(|s| s.mode.clone()).unwrap_or_else(|| crate::model::MODE_CHAT.into()),
            native_thread_id: selected.and_then(|s| s.native_session_id.clone()).unwrap_or_default(),
            session_trust: selected.is_some_and(|s| s.session_trust),
            explicit_authorization: authorize,
            fake_authority: false,
            primary_in_flight: selected.is_some_and(|s| s.in_flight.is_some()) || selected.is_some_and(|s| self.live.get(&s.id).is_some_and(|l| l.busy())),
            recovery_state: selected.map(|s| s.observed_recovery(false).to_string()).unwrap_or_else(|| "idle".into()),
            binding_attached: attached,
            zones: zones.clone(),
            goal: goal.clone(),
        });
        let session_trust = selected.is_some_and(|s| s.session_trust);
        if let fractal_control::route::RouteKind::Refused { code, message } = decision {
            return self.reject(command, &code, message);
        }
        if let fractal_control::route::RouteKind::Addressed(route) = decision {
            return self.start_addressed(command, &project, &goal, &zones, authorize, session_trust, route);
        }
        let private_source = self.state.active_session.as_ref().filter(|id| project.sessions.iter()
            .any(|s| s.id == **id && s.mode == crate::model::MODE_CHAT)).cloned();
        if private_source.as_deref().is_some_and(|id| self.private_worker_exceeds_ceiling(id)) {
            return self.reject(command, "access_denied", "selected project session does not allow a private worker with project-wide writes");
        }
        let coordinated = admission::Claim {
            scope: admission::scope_limited("work", vec![PathBuf::from(&project.path)]),
            owner: match from_session.as_deref().filter(|parent| !parent.is_empty()) {
                Some(parent) => admission::ClaimOwner::child(parent, ""),
                None => admission::ClaimOwner::own(),
            },
            enforcement: admission::Enforcement::NativeProvider,
        };
        match self.active_claims("") {
            Ok(claims) => {
                if let Some(refusal) = admission::claims_conflict(&coordinated, &claims).unwrap_or_else(|_| Some(admission::ClaimRefusal {
                    other_session: "unknown".into(),
                    other_owner: admission::ClaimOwner::OwnWriter,
                    other_enforcement: admission::Enforcement::HostCooperative,
                    reason: "ordinary writable scope is not a confirmed limited fact".into(),
                })) {
                    return self.reject(command, "busy", format!("{}; no coordinated worker was started", claim_refusal_message(&refusal)));
                }
            }
            Err(error) => return self.reject(command, "busy", format!("{error}; no coordinated worker was started")),
        }
        if project.sessions.iter().any(|s| s.in_flight.is_some()) {
            return self.reject(command, "busy", "exact project has an ordinary turn in flight; no overlapping worker writes admitted");
        }
        if let Some(work) = self.state.live_work() {
            return self.reject(
                command,
                "busy",
                format!("coordinated work {} is still active; one work per home", work.work_id),
            );
        }
        // `project_root` came from `select_work_project`: it is the canonical,
        // scope-checked directory named by this command, not the viewer's
        // current selection.
        let criteria = command
            .payload
            .get("criteria")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if criteria.len() > 8 * 1024 {
            return self.reject(command, "too_large", "work criteria exceed the exact 8 KiB UTF-8 byte budget; no truncated criteria admitted");
        }
        let requested_model = command
            .payload
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let requested_effort = command
            .payload
            .get("effort")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let mut basis = match declared_basis(command) {
            Ok(basis) => basis,
            Err(reason) => return self.reject(command, "invalid_argument", reason),
        };
        for link in &mut basis { if link.work_id.is_empty() { link.work_id = command.request_id.clone(); } }
        let impact = command.payload.get("impact").cloned();
        let checked_basis = match classify_basis(&project_root, &basis, impact.as_ref()) {
            Ok(checked) => checked,
            Err(reason) => return self.reject(command, "basis_stale", reason),
        };
        let request = GeneralWorkRequest {
            request_id: command.request_id.clone(),
            project_label: project.name.clone(),
            project_root: project_root.clone(),
            goal: goal.clone(),
            criteria: criteria.clone(),
            requested_model: requested_model.clone(),
            requested_effort: requested_effort.clone(),
            timeout: WORK_TIMEOUT,
            zones: Vec::new(),
            session_trust: false,
            explicit_authorization: false,
            addressed: None,
            basis: basis.clone(),
            impact: impact.clone(),
        };
        if self.bridge.tx.send(BridgeCommand::Issue(request)).is_err() {
            return self.reject(command, "control_unavailable", "control coordinator is not live");
        }
        self.admitting_project = Some(project.id.clone());
        let issued = self.await_control_issue(&command.request_id);
        self.admitting_project = None;
        let (work_id, revision, grant_id) = match issued {
            Ok(issued) => issued,
            Err((code, message)) => return self.reject(command, &code, message),
        };
        if let Err(reason) = self.recheck_issued_basis(&work_id, &project_root, checked_basis.as_ref()) {
            return self.reject(command, "basis_stale", reason);
        }
        // await_control_issue can process other commands. A focus change alone
        // does not change the originating ceiling; recheck that same session.
        if private_source.as_deref().is_some_and(|id| self.private_worker_exceeds_ceiling(id)) {
            let reason = "private worker exceeds source session rights at dispatch";
            if self.bridge.tx.send(BridgeCommand::Revoke { work_id: work_id.clone(), reason: reason.into() }).is_err() {
                return self.reject(command, "control_unavailable", format!("worker not started; could not revoke {work_id}"));
            }
            return self.reject(command, "access_denied", reason);
        }
        let previous_project = self.state.active_project.clone();
        let previous_session = self.state.active_session.clone();
        let (project, project_was_new) = match self.admit_work_project(project, &project_root) {
            Ok(admitted) => admitted,
            Err(error) => return self.reject(
                command,
                "storage_failed",
                format!("work project was not registered; no project, session or work was created: {error}"),
            ),
        };
        let previous_project_session = self.state.projects.iter().find(|p| p.id == project.id).and_then(|p| p.active_session.clone());
        self.persist_basis(&work_id, &basis, impact.as_ref());
        let title = format!("Работа · {} · {MODE_CODEX_DSH_PRIVATE_V1}", short_chars(&goal, 56));
        let mut session = Session::new("codex", &title);
        session.mode = MODE_CODEX_DSH_PRIVATE_V1.into();
        session.work_id = Some(work_id.clone());
        session.model = requested_model.clone();
        session.effort = requested_effort.clone();
        session.in_flight = Some(format!("work-{work_id}"));
        let mut message = ChatMessage::new("you", "ВЫ · WORK", &goal);
        message.meta = "direct_user".into();
        session.messages.push(message);
        session.messages.push(ChatMessage::new(
            "notice",
            "СИСТЕМА",
            &format!(
                "Создана новая coordinated session. Режим {MODE_CODEX_DSH_PRIVATE_V1}: Codex read-only → official dsh workspace-write, exact whole task. Обычный чат и его native policy не изменяются."
            ),
        ));
        let session_id = session.id.clone();
        if let Some(project) = self
            .state
            .projects
            .iter_mut()
            .find(|p| p.id == project.id)
        {
            project.sessions.insert(0, session);
            project.active_session = Some(session_id.clone());
        }
        self.state.active_project = Some(project.id.clone());
        self.state.active_session = Some(session_id.clone());
        let mut record = WorkRecord {
            work_id: work_id.clone(),
            revision,
            request_id: command.request_id.clone(),
            session_id: session_id.clone(),
            project_id: project.id.clone(),
            mode: MODE_CODEX_DSH_PRIVATE_V1.into(),
            goal: goal.clone(),
            goal_sha256: sha256(&goal),
            criteria,
            project_root: project_root.display().to_string(),
            created_at_ms: now_ms(),
            updated_at_ms: now_ms(),
            stage: "issued".into(),
            stage_label: "выдано".into(),
            needs_human: false,
            direct_outcome: false,
            can_inspect: true,
            can_revoke: true,
            can_stop: false,
            primary_model_requested: requested_model.clone(),
            primary_effort_requested: requested_effort.clone(),
            grant_id: grant_id.clone(),
            ..Default::default()
        };
        record.facts.push(fact(
            "Режим",
            MODE_CODEX_DSH_PRIVATE_V1,
            "known",
            "host work admission",
            &format!("{work_id}/issued"),
            "host_observed",
        ));
        record.facts.push(fact(
            "Права",
            "Codex read-only → dsh workspace-write · exact whole task · max 1 assignment",
            "known",
            "frozen grant",
            &format!("grant/{grant_id}"),
            "host_observed",
        ));
        record.facts.push(fact(
            "Проект",
            &project_root.display().to_string(),
            "known",
            "canonical cwd",
            &format!("{work_id}/project"),
            "host_observed",
        ));
        record.facts.push(fact(
            "Проверка",
            "independent acceptance/usefulness: not assessed",
            "unknown",
            "no independent acceptance API invoked",
            &format!("{work_id}/acceptance"),
            "inferred",
        ));
        self.state.works.push(record);
        self.work_stop = Some(Arc::new(AtomicBool::new(false)));
        self.work_session = Some(session_id.clone());
        if let Err(e) = self.save_state() {
            let _ = self.bridge.tx.send(BridgeCommand::Revoke {
                work_id: work_id.clone(),
                reason: "host could not durably record work/session before native launch".into(),
            });
            self.state.works.retain(|w| w.work_id != work_id);
            for p in &mut self.state.projects {
                p.sessions.retain(|s| s.id != session_id);
                if p.id == project.id { p.active_session = previous_project_session.clone(); }
            }
            if project_was_new { self.state.projects.retain(|p| p.id != project.id); }
            self.state.active_project = previous_project;
            self.state.active_session = previous_session;
            self.work_stop = None;
            self.work_session = None;
            return self.reject(command, "storage_failed", format!("work/session not saved; native run not started: {e}"));
        }
        let stop = self.work_stop.clone().unwrap();
        if self
            .bridge
            .tx
            .send(BridgeCommand::Run { work_id: work_id.clone(), stop })
            .is_err()
        {
            if let Some(record) = self.state.work_mut(&work_id) {
                record.stage = "unknown".into();
                record.terminal_status = "control_run_not_started".into();
                record.last_error = "control bridge did not accept native run".into();
            }
            return self.reject(command, "control_unavailable", "native work was not started; no effect");
        }
        self.last_work_poll = Instant::now() - WORK_POLL_INTERVAL;
        self.status_line = format!("Coordinated work {work_id} issued");
        let mut receipt = CommandReceipt::accepted(
            &command.request_id,
            &command.op,
            self.seq.saturating_add(1),
            "work issued; exact whole task delegated path is optional",
        );
        receipt.result = serde_json::json!({
            "work_id": work_id,
            "work_revision": revision,
            "grant_id": grant_id,
            "session_id": session_id,
            "mode": MODE_CODEX_DSH_PRIVATE_V1,
        });
        receipt
    }

    fn await_control_issue(&mut self, request_id: &str) -> Result<(String, u64, String), (String, String)> {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            match self.bridge.rx.try_recv() {
                Ok(BridgeEvent::Issued { request_id: id, work_id, revision, grant_id }) if id == request_id => {
                    return Ok((work_id, revision, grant_id));
                }
                Ok(BridgeEvent::IssueFailed { request_id: id, code, message }) if id == request_id => {
                    return Err((code, message));
                }
                Ok(BridgeEvent::Fatal { message }) => return Err(("control_unavailable".into(), message)),
                Ok(_) => continue,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    return Err(("control_unavailable".into(), "control bridge closed during admission".into()));
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
            if Instant::now() >= deadline {
                return Err(("control_timeout".into(), "work admission outcome unknown; no replay".into()));
            }
            if self.poll_native() | self.poll_work() { self.seq = self.seq.saturating_add(1); }
            for _ in 0..4 {
                let Ok(incoming) = self.server.incoming.try_recv() else { break };
                match incoming {
                    ServerIncoming::Command { client_id, client_generation, owner_client_id, owner_generation, command, reply } => {
                        let mut response = self.handle_command_with_client(
                            command,
                            Some(ClientContext { client_id, generation: client_generation, owner_client_id, owner_generation }),
                        );
                        self.seq = self.seq.saturating_add(1);
                        response.snapshot_seq = self.seq;
                        response.snapshot = crate::protocol::bound_snapshot(self.snapshot(Some(self.seq))).ok();
                        let _ = reply.try_send(response);
                    }
                    ServerIncoming::Connected { client_id, client_generation, .. } => {
                        self.attached_clients.insert(client_id, client_generation);
                        self.closing_since = None;
                    }
                    ServerIncoming::Disconnected { client_id } => self.note_client_gone(&client_id),
                }
            }
            std::thread::sleep(Duration::from_millis(3));
        }
    }

    /// A caller presents an already issued address; it never names the object.
    /// The presentation is compared with the address this host issued, and the
    /// trusted bytes are re-read and re-digested, before any project or work
    /// exists. No new work is created here.
    fn present_issued_passport(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let Some(work_id) = command.payload.get("work_id").and_then(|v| v.as_str()).map(str::to_string) else {
            return self.reject(command, "invalid_argument", "a presentation names the work that issued the address");
        };
        let presented = match command.payload.get("passport").map(|value| serde_json::from_value::<crate::model::PassportAddress>(value.clone())) {
            Some(Ok(address)) => address,
            _ => return self.reject(command, "invalid_argument", "a presentation carries the issued path, sha256 and source"),
        };
        let Some(work) = self.state.works.iter().find(|work| work.work_id == work_id).cloned() else {
            return self.reject(command, "not_found", format!("work {work_id} has no issued address at this host; the request cannot choose one"));
        };
        if work.passport_sha256.is_empty() {
            return self.reject(command, "passport_not_issued", "this work carries no issued address; a request cannot introduce one");
        }
        // The declared canonical address is compared with the issued address
        // before any byte of the presented object is read. Matching digests of
        // different paths do not substitute the address.
        let declared = match crate::passport::canonical_address(&presented.path) {
            Ok(path) => path,
            Err(reason) => return self.reject(command, "passport_unavailable", reason),
        };
        if !crate::passport::same_address(&declared, &work.passport_path) {
            return self.reject(command, "passport_mismatch",
                format!("presented address {} is not the issued address {}; no bytes at the presented path were read", declared, work.passport_path));
        }
        if work.revoke_adopted_at_ms.is_some() || work.revoke_requested_at_ms.is_some() {
            return self.reject(command, "passport_revoked", "the issued address belongs to a revoked work; no presentation is accepted");
        }
        if work.terminal_at_ms.is_some() {
            return self.reject(command, "passport_stale", "the issued address belongs to a finished work; no presentation is accepted");
        }
        let observed = match crate::passport::read_observed(std::path::Path::new(&presented.path)) {
            Ok(observed) => observed,
            Err(reason) => return self.reject(command, "passport_unavailable", reason),
        };
        if !crate::passport::is_sha256_hex(&presented.sha256)
            || crate::passport::normalize_sha256(&observed.sha256) != crate::passport::normalize_sha256(&presented.sha256)
        {
            return self.reject(command, "passport_bytes_mismatch",
                format!("presented sha256 is not the digest of the bytes at {}; observed {}", presented.path, observed.sha256));
        }
        if !crate::passport::same_address(&observed.path, &work.passport_path)
            || crate::passport::normalize_sha256(&observed.sha256) != crate::passport::normalize_sha256(&work.passport_sha256)
            || observed.source != work.passport_source
        {
            return self.reject(command, "passport_mismatch",
                format!("presented address {} (sha256 {}) is not the issued address {} (sha256 {})",
                    observed.path, observed.sha256, work.passport_path, work.passport_sha256));
        }
        // The presented bytes are exactly the issued address; now the declared
        // bundle behind them is verified by the typed validator, and the
        // outcome is recorded in the same work.
        let bundle = match crate::passport::check_issued_bundle(&crate::model::PassportAddress {
            path: observed.path.clone(), sha256: observed.sha256.clone(), source: observed.source.clone(),
        }) {
            Ok(reobserved) => reobserved,
            Err(reason) => {
                let (code, detail) = split_bundle_reason(&reason);
                self.note_passport_outcome(&work.work_id, "refused", &code, &detail);
                return self.reject(command, &code, format!("{detail}; no worker was started"));
            }
        };
        self.note_passport_outcome(&work.work_id, "verified", &bundle.sha256, &bundle.source);
        let mut receipt = CommandReceipt::accepted(&command.request_id, &command.op, self.seq.saturating_add(1),
            "выданное разрешение предъявлено, сверено по адресу и проверено типизированной проверкой комплекта");
        receipt.result = serde_json::json!({
            "work_id": work.work_id, "grant_id": work.grant_id, "new_work": false,
            "revision": work.revision, "stage": work.stage,
            "passport": {"path": bundle.path, "sha256": bundle.sha256, "source": bundle.source},
        });
        receipt
    }

    fn note_passport_outcome(&mut self, work_id: &str, status: &str, sha256: &str, source: &str) {
        let Some(work) = self.state.works.iter_mut().find(|work| work.work_id == work_id) else {
            return;
        };
        work.facts.push(fact(
            "Комплект",
            &format!("{status} · sha256 {sha256} · source {source}"),
            if status == "verified" { "known" } else { "refused" },
            "typed release bundle verification",
            &format!("{work_id}/passport"),
            "host_observed",
        ));
        if status != "verified" {
            work.last_error = format!("passport presentation refused: {status} · {sha256}");
        }
        self.dirty = true;
        if let Err(error) = self.save_state() {
            eprintln!("passport outcome was not saved: {error}");
        }
    }

    fn start_addressed(
        &mut self,
        command: &CommandEnvelope,
        project: &crate::model::Project,
        goal: &str,
        zones: &[String],
        authorize: bool,
        session_trust: bool,
        route: fractal_control::route::AddressedRoute,
    ) -> CommandReceipt {
        let coordinated = admission::Claim {
            scope: admission::scope_limited("work", vec![PathBuf::from(&project.path)]),
            owner: admission::ClaimOwner::child(&route.logical_session_id, ""),
            enforcement: admission::Enforcement::NativeProvider,
        };
        match self.active_claims("") {
            Ok(claims) => {
                if let Some(refusal) = admission::claims_conflict(&coordinated, &claims).unwrap_or_else(|_| Some(admission::ClaimRefusal {
                    other_session: "unknown".into(),
                    other_owner: admission::ClaimOwner::OwnWriter,
                    other_enforcement: admission::Enforcement::HostCooperative,
                    reason: "ordinary writable scope is not a confirmed limited fact".into(),
                })) {
                    return self.reject(command, "busy", format!("{}; no coordinated worker was started", claim_refusal_message(&refusal)));
                }
            }
            Err(error) => return self.reject(command, "busy", format!("{error}; no coordinated worker was started")),
        }
        if project.sessions.iter().any(|s| s.id != route.logical_session_id && s.in_flight.is_some()) {
            return self.reject(command, "busy", "another session in this project has a turn in flight; no overlapping worker writes admitted");
        }
        if let Some(work) = self.state.live_work() {
            return self.reject(command, "busy", format!("coordinated work {} is still active; one work per home", work.work_id));
        }
        // The issued address is compared with its bounded bytes before the
        // worker appears. Only a confirmed card decision populated it.
        let issued_passport = match self.pending_passport.take() {
            None => None,
            Some(address) => match crate::passport::check_issued(&address) {
                Ok(observed) => Some(crate::model::PassportAddress {
                    path: observed.path, sha256: observed.sha256, source: observed.source,
                }),
                Err(reason) => {
                    return self.reject(command, "passport_mismatch",
                        format!("{reason}; the issued address changed and no worker was started"))
                },
            },
        };
        let project_root = match std::fs::canonicalize(&project.path) {
            Ok(path) if path.is_dir() => normalize_windows_path(&path),
            _ => return self.reject(command, "invalid_argument", "project root unavailable; no writable admission"),
        };
        if let Err(e) = fractal_control::scope::separate_home(&self.home, &project_root) {
            return self.reject(command, "scope_rejected", format!("authority home and writable project must be non-overlapping siblings: {e}"));
        }
        let criteria = command.payload.get("criteria").and_then(|v| v.as_str()).unwrap_or("").to_string();
        if criteria.len() > 8 * 1024 {
            return self.reject(command, "too_large", "work criteria exceed the exact 8 KiB UTF-8 byte budget; no truncated criteria admitted");
        }
        let requested_model = command.payload.get("model").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let requested_effort = command.payload.get("effort").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let session_id = route.logical_session_id.clone();
        let source = self.state.session(&session_id).cloned().unwrap();
        let source_config_revision = source.config_revision;
        let model = if source.model.is_empty() { self.live.get(&session_id).map(|live| live.effective_model.clone()).unwrap_or_default() } else { source.model.clone() };
        let effort = if source.effort.is_empty() { self.live.get(&session_id).map(|live| live.effective_effort.clone()).unwrap_or_default() } else { source.effort.clone() };
        if (!requested_model.is_empty() && requested_model != model) || (!requested_effort.is_empty() && requested_effort != effort) {
            return self.reject(command, "config_mismatch", "configure the existing primary with chat.config before delegation; work.start cannot silently replace its model or effort");
        }
        let mut basis = match declared_basis(command) {
            Ok(basis) => basis,
            Err(reason) => return self.reject(command, "invalid_argument", reason),
        };
        for link in &mut basis { if link.work_id.is_empty() { link.work_id = command.request_id.clone(); } }
        let impact = command.payload.get("impact").cloned();
        let checked_basis = match classify_basis(&project_root, &basis, impact.as_ref()) {
            Ok(checked) => checked,
            Err(reason) => return self.reject(command, "basis_stale", reason),
        };
        let request = GeneralWorkRequest {
            request_id: command.request_id.clone(),
            project_label: project.name.clone(),
            project_root: project_root.clone(),
            goal: goal.to_string(),
            criteria: criteria.clone(),
            requested_model: model.clone(),
            requested_effort: effort.clone(),
            timeout: WORK_TIMEOUT,
            zones: zones.to_vec(),
            session_trust,
            explicit_authorization: authorize,
            addressed: Some(fractal_control::model::AddressedPrimary {
                logical_session_id: session_id.clone(),
                provider: route.provider.clone(),
                native_thread_id: route.native_thread_id.clone(),
                producer: "host".into(),
            }),
            basis: basis.clone(),
            impact: impact.clone(),
        };
        if self.bridge.tx.send(BridgeCommand::Issue(request)).is_err() {
            return self.reject(command, "control_unavailable", "control coordinator is not live");
        }
        self.admitting_project = Some(project.id.clone());
        let issued = self.await_control_issue(&command.request_id);
        self.admitting_project = None;
        let (work_id, revision, grant_id) = match issued {
            Ok(issued) => issued,
            Err((code, message)) => return self.reject(command, &code, message),
        };
        if let Err(reason) = self.recheck_issued_basis(&work_id, &project_root, checked_basis.as_ref()) {
            return self.reject(command, "basis_stale", reason);
        }
        self.persist_basis(&work_id, &basis, impact.as_ref());
        let current = self.state.session(&session_id);
        let current_binding = self.live.get(&session_id);
        let current_source = current.is_some_and(|session| {
            session.provider == route.provider && session.config_revision == source_config_revision
                && session.native_session_id.as_deref() == Some(route.native_thread_id.as_str())
                && session.in_flight.is_none() && session.observed_recovery(false) == "idle"
                && (session.session_trust || authorize)
                && self.state.project_of_session(&session_id).is_some_and(|value| value.id == project.id)
        }) && current_binding.is_some_and(|live| {
            live.connected && live.backend.is_some() && live.binding_provider == route.provider
                && live.binding_native == route.native_thread_id && !live.busy()
        });
        let dispatch_claim = admission::Claim::child(&session_id, &work_id, vec![PathBuf::from(&project.path)], admission::Enforcement::NativeProvider);
        let scopes_current = self.active_claims("").ok().is_some_and(|claims| matches!(admission::claims_conflict(&dispatch_claim, &claims), Ok(None)));
        if !current_source || !scopes_current {
            let _ = self.bridge.tx.send(BridgeCommand::Revoke { work_id: work_id.clone(), reason: "addressed admission facts changed before dispatch; no worker started".into() });
            return self.reject(command, "stale_admission", "primary, config, trust or writable-scope facts changed during admission; no worker was dispatched");
        }
        // The project is registered only now: every refusal above left the
        // host without a new project.
        let project = match self.admit_work_project(project.clone(), &project_root) {
            Ok((admitted, _)) => admitted,
            Err(error) => return self.reject(
                command,
                "storage_failed",
                format!("work project was not registered; no project, session or work was created: {error}"),
            ),
        };
        let previous_session = self.state.session(&session_id).cloned();
        let mut notice = ChatMessage::new(
            "notice",
            "СИСТЕМА",
            &format!(
                "Поручение {work_id} отдано official dsh и вернётся в эту сессию Codex. Это не новая logical session и не новый native thread."
            ),
        );
        notice.meta = "system".into();
        if let Some(session) = self.state.session_mut(&session_id) {
            session.messages.push(notice);
            session.updated_at = now_ms();
        }
        let mut record = WorkRecord {
            work_id: work_id.clone(),
            revision,
            request_id: command.request_id.clone(),
            session_id: session_id.clone(),
            project_id: project.id.clone(),
            mode: MODE_ADDRESSED_RETURN_V1.into(),
            goal: goal.to_string(),
            goal_sha256: sha256(goal),
            criteria,
            project_root: project_root.display().to_string(),
            created_at_ms: now_ms(),
            updated_at_ms: now_ms(),
            stage: "issued".into(),
            stage_label: "выдано".into(),
            can_inspect: true,
            can_revoke: true,
            primary_model_requested: model,
            primary_effort_requested: effort,
            primary_provider: route.provider.clone(),
            worker_provider: route.worker.clone(),
            producer: "host".into(),
            zones: zones.to_vec(),
            return_kind: "existing_thread".into(),
            native_thread_id: route.native_thread_id.clone(),
            native_connection_id: format!("logical:{session_id}"),
            grant_id: grant_id.clone(),
            passport_path: issued_passport.as_ref().map(|a| a.path.clone()).unwrap_or_default(),
            passport_sha256: issued_passport.as_ref().map(|a| a.sha256.clone()).unwrap_or_default(),
            passport_source: issued_passport.as_ref().map(|a| a.source.clone()).unwrap_or_default(),
            ..Default::default()
        };
        record.facts.push(fact(
            "Адресат",
            &format!("session {session_id} provider {} thread {}", route.provider, route.native_thread_id),
            "known",
            "accepted authority",
            &format!("{work_id}/address"),
            "host_observed",
        ));
        record.facts.push(fact(
            "Исполнитель",
            if route.explicit_worker { "official dsh chosen by the command" } else { "official dsh, the only supported worker" },
            "known",
            "route table",
            &format!("grant/{grant_id}"),
            "host_observed",
        ));
        self.state.works.push(record);
        self.work_stop = Some(Arc::new(AtomicBool::new(false)));
        self.work_session = Some(session_id.clone());
        if let Err(error) = self.save_state() {
            let _ = self.bridge.tx.send(BridgeCommand::Revoke { work_id: work_id.clone(), reason: "host could not durably record the addressed work before native launch".into() });
            self.state.works.retain(|w| w.work_id != work_id);
            if let Some(previous) = previous_session {
                if let Some(session) = self.state.session_mut(&session_id) { *session = previous; }
            }
            self.work_stop = None;
            self.work_session = None;
            return self.reject(command, "storage_failed", format!("work was not saved; native run not started: {error}"));
        }
        let stop = self.work_stop.clone().unwrap();
        if self.bridge.tx.send(BridgeCommand::Run { work_id: work_id.clone(), stop }).is_err() {
            if let Some(record) = self.state.work_mut(&work_id) {
                record.stage = "unknown".into();
                record.terminal_status = "control_run_not_started".into();
                record.last_error = "control bridge did not accept native run".into();
            }
            return self.reject(command, "control_unavailable", "native work was not started; no effect");
        }
        self.last_work_poll = Instant::now() - WORK_POLL_INTERVAL;
        self.status_line = format!("Addressed work {work_id} issued to {}", route.worker);
        let mut receipt = CommandReceipt::accepted(&command.request_id, &command.op, self.seq.saturating_add(1), "work issued to the selected Codex primary; dsh is the worker; return uses the existing thread");
        receipt.result = serde_json::json!({
            "work_id": work_id,
            "work_revision": revision,
            "grant_id": grant_id,
            "session_id": session_id,
            "mode": MODE_ADDRESSED_RETURN_V1,
            "primary_provider": route.provider,
            "worker": route.worker,
            "native_thread_id": route.native_thread_id,
            "explicit_worker": route.explicit_worker,
            "return_kind": "existing_thread",
        });
        receipt
    }

    fn command_work_view(&self, command: &CommandEnvelope) -> CommandReceipt {
        let work_id = command
            .target
            .get("work_id")
            .and_then(|v| v.as_str())
            .or_else(|| command.payload.get("work_id").and_then(|v| v.as_str()))
            .unwrap_or("");
        let Some(work) = self.state.work(work_id) else {
            return self.reject(command, "not_found", "work not found in state2");
        };
        let mut receipt = CommandReceipt::accepted(
            &command.request_id,
            &command.op,
            self.seq.saturating_add(1),
            "read-only work projection",
        );
        receipt.result = serde_json::to_value(work).unwrap_or(serde_json::Value::Null);
        receipt
    }

    fn command_provider_status(&self, command: &CommandEnvelope) -> CommandReceipt {
        let now = now_ms();
        let mut statuses = Vec::new();
        for provider in crate::model::PROVIDERS {
            let (executable, profile) = crate::backend::provider_status_identity(provider);
            let installed = if executable.trim().is_empty() {
                None
            } else {
                Some(Path::new(&executable).is_file())
            };
            let mut status = ProviderStatus {
                id: provider.to_string(),
                label: provider_label(provider).to_string(),
                installed,
                auth: "unknown".into(),
                reason: None,
                source: "unavailable".into(),
                observed_at: Some(now),
                live: false,
                executable: (!executable.is_empty()).then_some(executable.clone()),
                profile: (!profile.is_empty()).then_some(profile.clone()),
            };
            match installed {
                None => {
                    status.reason = Some("no provider executable identity".into());
                }
                Some(false) => {
                    status.source = "not-installed".into();
                    status.reason = Some("executable missing".into());
                }
                Some(true) => {
                    let live_observation = self.live.iter().find_map(|(id, live)| {
                        if !live.connected
                            || live.binding_executable != executable
                            || live.binding_profile != profile
                        {
                            return None;
                        }
                        let session = self.state.session(id)?;
                        if session.provider != provider {
                            return None;
                        }
                        let observation = live.provider_auth.as_ref()?;
                        (observation.connection_epoch == live.native_epoch
                            && observation.executable == executable
                            && observation.profile == profile)
                            .then_some(observation)
                    });
                    if let Some(observation) = live_observation {
                        status.auth = observation.auth.clone();
                        status.reason = observation.reason.clone();
                        status.observed_at = Some(observation.observed_at);
                        status.live = true;
                        status.source = observation.source.clone();
                    } else if let Some(cached) = self.provider_auth.get(provider)
                        .filter(|cached| cached.executable == executable && cached.profile == profile)
                    {
                        status.auth = cached.auth.clone();
                        status.reason = cached.reason.clone();
                        status.observed_at = Some(cached.observed_at);
                        status.live = false;
                        status.source = "native-account-cache".into();
                    } else {
                        status.source = "executable-only".into();
                        status.reason = Some("executable found; native auth not observed".into());
                    }
                }
            }
            statuses.push(status);
        }
        let mut receipt = CommandReceipt::accepted(
            &command.request_id,
            &command.op,
            self.seq.saturating_add(1),
            "read-only provider status",
        );
        receipt.result = serde_json::to_value(statuses).unwrap_or(serde_json::Value::Null);
        receipt
    }

    /// Persist the bounded basis classification after the work id exists. The
    /// stored payload keeps hashes/classification only, never the excerpt body.
    fn recheck_issued_basis(&self, work_id: &str, root: &Path,
        checked: Option<&crate::source_impact::SourceImpact>) -> Result<(), String> {
        let Some(known) = checked else { return Ok(()); };
        if let Err(reason) = crate::source_impact::check_current_file(root, &known.fragment) {
            // Control can take time to issue the grant. An outdated observation must not start a worker.
            self.bridge.tx.send(BridgeCommand::Revoke { work_id: work_id.to_owned(), reason: reason.clone() })
                .map_err(|_| format!("{reason}; Control недоступен для отзыва выданного права {work_id}"))?;
            return Err(reason);
        }
        Ok(())
    }

    fn persist_basis(&mut self, work_id: &str, basis: &[crate::source_impact::BasisLink], impact: Option<&serde_json::Value>) {
        if basis.is_empty() {
            return;
        }
        let Some(envelope) = impact else { return; };
        let mut linked = basis.to_vec();
        for link in &mut linked {
            link.work_id = work_id.to_string();
        }
        let Ok(classification) = crate::source_impact::relate_envelope(envelope, &linked) else { return; };
        let impact_json = serde_json::to_value(&classification).unwrap_or(serde_json::Value::Null);
        let (tx, rx) = std::sync::mpsc::channel();
        if self.bridge.tx.send(BridgeCommand::RecordBasis {
            work_id: work_id.to_string(),
            impact: impact_json,
            reply: tx,
        }).is_ok() {
            let _ = rx.recv_timeout(Duration::from_secs(5));
        }
        let related = classification.related_works.len();
        let not_causal = classification.not_causal.len();
        if let Some(record) = self.state.work_mut(work_id) {
            record.facts.push(crate::model::WorkFactRecord {
                label: "Основание".into(),
                value: format!("{related} related, {not_causal} not_causal; freshness={}, coverage={}", classification.freshness, classification.coverage),
                status: if related > 0 { "known".into() } else { "stale".into() },
                source: crate::source_impact::SCHEMA.into(),
                event_ref: format!("{work_id}/basis"),
                epistemic: "host_observed".into(),
            });
            self.dirty = true;
        }
    }

    fn command_work_read(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let work_id = command.target.get("work_id").and_then(|value| value.as_str()).filter(|value| !value.is_empty());
        let Some(work_id) = work_id.map(str::to_string) else {
            return self.reject(command, "invalid_argument", "work_id missing");
        };
        let Some(session_id) = session_id_from(command) else {
            return self.reject(command, "invalid_argument", "session_id missing");
        };
        let Some(work) = self.state.work(&work_id).cloned() else {
            return self.reject(command, "not_found", "work not found");
        };
        if work.session_id != session_id {
            return self.reject(command, "not_recipient", "the addressed inbox belongs to another session");
        }
        let thread = self.live.get(&session_id).map(|live| live.binding_native.clone()).unwrap_or_default();
        let session_thread = self.state.session(&session_id).and_then(|session| session.native_session_id.clone()).unwrap_or_default();
        let provider = self.state.session(&session_id).map(|session| session.provider.clone()).unwrap_or_default();
        let attached = self.live.get(&session_id).is_some_and(|live| live.connected && !live.binding_native.is_empty());
        if thread.is_empty() || thread != session_thread || !attached {
            return self.reject(command, "not_attached", "addressed receipt needs the exact live native binding");
        }
        if let Some(record) = self.state.work(&work_id) {
            let frozen = record.stored_result_thread.clone();
            let stored_provider = record.stored_result_provider.clone();
            let covered = prior_read_covers(record, &thread, &provider);
            let provider_drift = !stored_provider.is_empty() && stored_provider != provider;
            if !frozen.is_empty() && (frozen != thread || provider_drift) && !covered {
                return self.reject(command, "prior_result_unauthorized", "previously stored result requires a separate authorization for the current binding");
            }
        }
        let delivery_id = command.target.get("delivery_id").and_then(|value| value.as_str()).map(str::to_string);
        let (tx, rx) = std::sync::mpsc::channel();
        if self.bridge.tx.send(BridgeCommand::ReadAddressed {
            work_id: work_id.clone(),
            logical_session_id: session_id.clone(),
            delivery_id,
            live_thread: thread.clone(),
            live_provider: provider.clone(),
            reply: tx,
        }).is_err() {
            return self.reject(command, "control_unavailable", "control bridge is not live");
        }
        let read = match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(read)) => read,
            Ok(Err(error)) if error == "not_recipient" => {
                return self.reject(command, "not_recipient", "no addressed inbox row for this exact recipient")
            }
            Ok(Err(error)) if error == "prior_result_unauthorized" => {
                return self.reject(command, "prior_result_unauthorized", "previously stored result requires a separate authorization for the current binding")
            }
            Ok(Err(error)) => return self.reject(command, "control_error", error),
            Err(_) => return self.reject(command, "control_timeout", "addressed read did not answer"),
        };
        if read.delivery.logical_session_id != session_id || read.delivery.recipient_work_id != work_id {
            return self.reject(command, "not_recipient", "control returned another recipient's row");
        }
        if !work.result_id.is_empty() && read.result.id != work.result_id {
            return self.reject(command, "not_recipient", "stored result does not belong to this work");
        }
        if self.state.work(&work_id).is_some_and(|record| {
            !record.stored_result_thread.is_empty() && record.stored_result_thread != read.delivery.target_thread
        }) {
            return self.reject(command, "not_recipient", "stored result thread does not match the frozen delivery");
        }
        let origin_read = read.delivery.target_thread == thread && matches!(provider.as_str(), "" | "codex");
        let covered = origin_read || self.state.work(&work_id).is_some_and(|record| prior_read_covers(record, &thread, &provider));
        if !covered {
            return self.reject(command, "prior_result_unauthorized", "previously stored result requires a separate authorization for the current binding");
        }
        if let Some(record) = self.state.work_mut(&work_id) {
            if record.stored_result_thread.is_empty() {
                record.stored_result_thread = read.delivery.target_thread.clone();
                record.stored_result_provider = provider.clone();
            }
            record.facts.push(crate::model::WorkFactRecord {
                label: "Адресовано".into(),
                value: format!("прочитано {} (delivery {})", read.delivery.id, read.delivery.state),
                status: "known".into(),
                source: "control addressed inbox".into(),
                event_ref: format!("{work_id}/addressed/{}", read.delivery.id),
                epistemic: "host_observed".into(),
            });
            self.dirty = true;
        }
        let _ = self.save_state();
        let mut receipt = CommandReceipt::accepted(&command.request_id, &command.op, self.seq.saturating_add(1), "addressed inbox row read for the exact recipient");
        receipt.result = serde_json::to_value(&read).unwrap_or(serde_json::Value::Null);
        receipt
    }

    fn command_work_revoke(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let work_id = command
            .target
            .get("work_id")
            .and_then(|v| v.as_str())
            .or_else(|| command.payload.get("work_id").and_then(|v| v.as_str()))
            .unwrap_or("")
            .to_string();
        let Some(work) = self.state.work(&work_id).cloned() else {
            return self.reject(command, "not_found", "work not found");
        };
        if work.terminal_at_ms.is_some() || work.revoke_adopted_at_ms.is_some() {
            return self.reject(command, "terminal", "work is already terminal/revoked; late result remains inspect-only");
        }
        let reason = command
            .payload
            .get("reason")
            .and_then(|v| v.as_str())
            .unwrap_or("trusted user revoke")
            .chars()
            .take(1024)
            .collect::<String>();
        if let Err(e) = work::request_revoke(&self.home, &work_id, &reason) {
            return self.reject(command, "control_unavailable", format!("revoke intent not recorded: {e}"));
        }
        if let Some(record) = self.state.work_mut(&work_id) {
            record.revoke_requested_at_ms = Some(now_ms());
            record.stage = "revoke_requested".into();
            record.stage_label = "отзыв запрошен".into();
            record.updated_at_ms = now_ms();
            record.facts.push(fact(
                "Отзыв",
                "запрошен; adoption ещё не подтверждён",
                "reported",
                "trusted command receipt",
                &format!("{work_id}/revoke-requested"),
                "host_observed",
            ));
        }
        if let Err(e) = self.save_state() {
            return self.reject(command, "storage_failed", e);
        }
        CommandReceipt::accepted(
            &command.request_id,
            &command.op,
            self.seq.saturating_add(1),
            "revoke requested; native cancel/terminal are separate facts",
        )
    }

    fn stop_work(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let target = if command.op == OP_CHAT_STOP {
            session_id_from(command).and_then(|id| self.state.session(&id).and_then(|s| s.work_id.clone()))
        } else {
            command.target.get("work_id").or_else(|| command.payload.get("work_id"))
                .and_then(|v| v.as_str()).map(str::to_string)
        };
        let Some(work_id) = target else { return self.reject(command, "invalid_argument", "exact work/session target missing for Stop"); };
        let Some(current) = self.state.live_work().filter(|w| w.work_id == work_id).cloned() else {
            return self.reject(command, "stale_target", "Stop target is not the active coordinated work");
        };
        if self.work_session.as_deref() != Some(current.session_id.as_str()) {
            return self.reject(command, "stale_target", "Stop coordinator/session binding is not current");
        }
        if command.payload.get("revision").and_then(|v| v.as_u64()).is_some_and(|v| v != current.revision)
            || command.payload.get("attempt_id").and_then(|v| v.as_str()).filter(|id| !id.is_empty())
                .is_some_and(|id| id != current.attempt_id)
        {
            return self.reject(command, "stale_target", "Stop revision/attempt is not current");
        }
        if self.work_stop.is_none() && current.mode == MODE_ADDRESSED_RETURN_V1 {
            if current.return_attempt.is_empty() {
                if let Err(error) = self.note_return(&current.notification_id, "blocked", &current.native_thread_id, "", "trusted Stop before return; no native send", "", "", 0) {
                    return self.reject(command, "control_unavailable", format!("pending return Stop outcome requires inspection: {error}"));
                }
                if let Some(record) = self.state.work_mut(&work_id) {
                    record.delivery_state = "blocked".into();
                    record.stage = "stopped".into();
                    record.stage_label = "остановлено до отправки".into();
                    record.terminal_at_ms = Some(now_ms());
                    record.terminal_status = "stopped_before_return".into();
                    record.can_stop = false;
                    record.needs_human = false;
                }
                self.work_session = None;
                self.dirty = true;
                return CommandReceipt::accepted(&command.request_id, &command.op, self.seq.saturating_add(1), "pending return stopped before any send; grant was not revoked");
            }
            if let Some(record) = self.state.work_mut(&work_id) {
                record.stage = "stop-requested".into();
                record.stage_label = "остановка запрошена; native terminal не подтверждён".into();
                record.needs_human = true;
                record.updated_at_ms = now_ms();
            }
            if !current.return_attempt.is_empty() {
                let attempt = current.return_attempt.clone();
                if let Some(live) = self.live.get(&current.session_id) {
                    if let Some(backend) = &live.backend { let _ = backend.send(NativeCommand::Cancel { attempt_id: attempt }); }
                }
            }
            self.dirty = true;
            return CommandReceipt::accepted(&command.request_id, &command.op, self.seq.saturating_add(1), "addressed return stop requested; grant revoke and rollback are separate");
        }
        let Some(stop) = &self.work_stop else { return self.reject(command, "not_found", "coordinator is not live"); };
        stop.store(true, Ordering::SeqCst);
        if let Some(record) = self.state.work_mut(&work_id) {
            record.stage = "stop-requested".into();
            record.stage_label = "остановка запрошена; native terminal не подтверждён".into();
            record.needs_human = true;
            record.updated_at_ms = now_ms();
            record.facts.push(fact(
                "Stop",
                "native attempt stop requested; grant not revoked",
                "reported",
                "trusted command",
                &format!("{work_id}/stop-requested"),
                "host_observed",
            ));
        }
        self.dirty = true;
        CommandReceipt::accepted(
            &command.request_id,
            &command.op,
            self.seq.saturating_add(1),
            "coordinated native attempt stop requested; whole-work revoke is separate",
        )
    }

    fn command_work_stop(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        self.stop_work(command)
    }

    fn command_shutdown(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        if let Some(work) = self.state.live_work() {
            return self.reject(command, "busy", format!("work {} is still active; Stop/revoke first", work.work_id));
        }
        if let Some(session) = &self.work_session {
            return self.reject(command, "busy", format!("coordinated work session {session} is still active"));
        }
        if let Some((id, live)) = self.live.iter().find(|(_, live)| live.scope_retained()) {
            let reason = live.hold_reason().unwrap_or_else(|| "native_scope_retained".into());
            let counts = if reason == "owned_processes_unresolved" {
                let show = |n: Option<u32>| n.map_or_else(|| "unknown".into(), |v| v.to_string());
                format!(", active={}, baseline={}", show(live.owned_active), show(live.owned_baseline))
            } else { String::new() };
            return self.reject(command, "busy", format!("session {id} retains native scope ({reason}{counts})"));
        }
        self.shutdown = true;
        CommandReceipt::accepted(&command.request_id, &command.op, self.seq.saturating_add(1), "graceful shutdown")
    }
}

fn fact(label: &str, value: &str, status: &str, source: &str, event_ref: &str, epistemic: &str) -> WorkFactRecord {
    WorkFactRecord {
        label: label.into(),
        value: short_chars(value, 600),
        status: status.into(),
        source: short_chars(source, 120),
        event_ref: short_chars(event_ref, 200),
        epistemic: epistemic.into(),
    }
}

/// A finite public work request shape. Optional means absent, except for the
/// explicitly nullable from_session used by the normal legacy CLI. No type
/// conversion or failed as_str/as_bool can erase a supplied constraint.
/// The bundle validator speaks in codes; keep the same shape as its callers.
fn split_bundle_reason(reason: &str) -> (String, String) {
    let Some((code, detail)) = reason.split_once(": ") else {
        return ("passport_bundle_rejected".into(), reason.to_string());
    };
    // `check_issued_bundle` wraps the validator's own code
    // (`passport_bundle_rejected: <code>: <detail>`); the work records and the
    // receipt carry the validator's code, the same one `fractal-release
    // verify` reports.
    if code == "passport_bundle_rejected" {
        if let Some((inner, tail)) = detail.split_once(": ") {
            return (inner.to_string(), tail.to_string());
        }
    }
    (code.to_string(), detail.to_string())
}

fn validate_work_start_fields(payload: &serde_json::Value) -> Result<(), (&'static str, String)> {
    let fields = payload.as_object().ok_or_else(|| ("invalid_argument", "work.start payload must be an object".to_string()))?;    if fields.keys().any(|key| matches!(key.as_str(), "user_authority" | "authority" | "grant_id" | "trust")) {
        return Err(("fake_authority", "payload authority, grant id, or trust does not mint a grant".into()));
    }
    for (key, value) in fields {
        let valid = match key.as_str() {
            "project_id" | "project_path" | "goal" | "criteria" | "model" | "effort" | "mode" |
            "source_session_id" | "source_draft" | "executor" => value.is_string(),
            "from_session" => value.is_null() || value.is_string(),
            "authorize" => value.is_boolean(),
            "zones" => value.as_array().is_some_and(|items| items.iter().all(serde_json::Value::is_string)),
            "basis" => value.is_array(),
            "impact" => value.is_object(),
            _ => return Err(("unsupported_argument", "unsupported work.start field; route/cwd/profile/rights are frozen".into())),
        };
        if !valid { return Err(("invalid_argument", format!("work.start field {key} has an invalid JSON type"))); }
    }
    Ok(())
}

fn validate_config_fields(payload: &serde_json::Value) -> Result<(), (&'static str, String)> {
    let fields = payload.as_object().ok_or_else(|| ("invalid_argument", "chat.config payload must be an object".to_string()))?;
    if fields.keys().any(|key| matches!(key.as_str(), "user_authority" | "authority" | "grant_id")) {
        return Err(("fake_authority", "a client authority flag does not change session trust".into()));
    }
    for (key, value) in fields {
        let valid = match key.as_str() {
            "model" | "effort" | "mode" => value.is_string(),
            "session_trust" => value.is_boolean(),
            "expected_config_revision" => value.as_u64().is_some(),
            _ => return Err(("invalid_argument", "unsupported chat.config field".into())),
        };
        if !valid { return Err(("invalid_argument", format!("chat.config field {key} has an invalid JSON type"))); }
    }
    Ok(())
}

fn prior_read_covers(record: &WorkRecord, live_thread: &str, live_provider: &str) -> bool {
    !record.grant_id.is_empty()
        && record.prior_result_read_thread == live_thread
        && !live_thread.is_empty()
        && record.prior_result_read_provider == live_provider
        && !live_provider.is_empty()
        && record.prior_result_read_revision == record.revision
        && record.prior_result_read_grant == record.grant_id
}

fn replacement_thread_if_current(work: &WorkRecord, live_thread: &str, dsh_attached: bool) -> String {
    let ready = work.replacement_confirmed
        && work.replacement_thread_id == live_thread
        && !work.replacement_thread_id.is_empty()
        && work.replacement_thread_id != work.native_thread_id
        && work.replacement_revision == work.revision
        && work.replacement_grant_id == work.grant_id
        && !work.grant_id.is_empty()
        && dsh_attached;
    if ready { live_thread.to_string() } else { String::new() }
}

impl Host {
    #[cfg(windows)]
    fn settle_hosted_exit(&mut self, session_id: &str) -> bool {
        let Some(session) = self.state.session(session_id).cloned() else { return false; };
        let Some(live) = self.live.get_mut(session_id) else { return false; };
        let Some(hosted) = live.hosted.as_mut() else { return false; };
        if !hosted.alive { return false; }
        let terminal_id = hosted.terminal_id.clone();
        let handback_terminal_id = terminal_id.clone();
        let renderer_token = hosted.renderer_token.clone();
        hosted.alive = false;
        live.hosted_background = false;
        live.hosted_recovery_deadline = None;
        live.close_handback = None;
        if let Some(state) = self.state.session_mut(session_id) {
            state.terminal_alive = false;
            state.terminal_background = false;
        }
        if live.input_lease == "terminal" {
            self.bridge_generation = self.bridge_generation.saturating_add(1);
            let generation = self.bridge_generation;
            live.input_lease = "gui".into();
            live.input_generation = generation;
            let thread_id = session.native_session_id.clone().unwrap_or_default();
            if let Some(bridge) = &live.bridge {
                bridge.update_binding(BridgeLeaseOwner::Gui, generation, &thread_id, session.context_generation);
            } else {
                let gate = live.e1_fence.gate();
                let _gate = gate.lock().unwrap_or_else(|error| error.into_inner());
                live.e1_fence.set_identity(self.epoch, generation, session.context_generation);
            }
        }
        let endpoint = live.terminal_endpoint().to_string();
        let thread_id = session.native_session_id.clone().unwrap_or_default();
        let generation = live.input_generation;
        live.close_handback = Some(TerminalCloseHandback {
            terminal_id,
            renderer_token,
            owner_client_id: live.gui_owner_client_id.clone(),
            owner_generation: live.gui_owner_generation,
            epoch: self.epoch,
            input_generation: generation,
            endpoint: endpoint.clone(),
            thread_id: thread_id.clone(),
            result: serde_json::json!({
                "terminal_id": handback_terminal_id,
                "closed": true,
                "owner": "gui",
                "endpoint": endpoint,
                "thread_id": thread_id,
                "input_generation": generation,
            }),
        });
        live.idle_since = Some(Instant::now());
        self.dirty = true;
        true
    }

    #[cfg(windows)]
    fn expire_orphan_hosted(&mut self, session_id: &str) -> bool {
        let Some(live) = self.live.get_mut(session_id) else { return false; };
        let Some(hosted) = live.hosted.as_mut() else { return false; };
        if !hosted.alive || live.hosted_background || live.hosted_recovery_deadline.is_none() {
            return false;
        }
        hosted.terminal.stop();
        hosted.alive = false;
        hosted.renderer_owner = None;
        live.hosted_background = false;
        live.hosted_recovery_deadline = None;
        live.close_handback = None;
        if let Some(state) = self.state.session_mut(session_id) {
            state.terminal_alive = false;
            state.terminal_background = false;
        }
        true
    }

    #[cfg(windows)]
    fn poll_hosted(&mut self) -> bool {
        let ids: Vec<String> = self.live.iter().filter(|(_, live)| live.hosted.is_some()).map(|(id, _)| id.clone()).collect();
        let mut changed = false;
        for id in ids {
            let mut finished = false;
            let mut expired = false;
            let mut initial_ready = false;
            let mut initial = None;
            if let Some(live) = self.live.get_mut(&id) {
                let Some(hosted) = live.hosted.as_mut() else { continue; };
                if hosted.alive && hosted.terminal.is_finished() {
                    finished = true;
                }
                if hosted.alive && !live.hosted_background
                    && live.hosted_recovery_deadline.is_some_and(|deadline| Instant::now() >= deadline)
                {
                    expired = true;
                }
                if hosted.alive && !hosted.initial_sent && live.input_lease == "terminal" && live.bridge_active {
                    let session_ready = self.state.session(&id).is_some_and(|session| {
                        session.native_session_id.as_deref() == Some(live.binding_native.as_str())
                            && session.context_lost_reason.is_empty()
                    });
                    if session_ready {
                        let snapshot = hosted.terminal.snapshot();
                        if snapshot.cursor_visible && !snapshot.text.is_empty() {
                            initial = hosted.initial_input.clone();
                            initial_ready = initial.is_some();
                        }
                    }
                }
            }
            if finished && self.settle_hosted_exit(&id) {
                changed = true;
            } else if expired && self.expire_orphan_hosted(&id) {
                changed = true;
            }
            if initial_ready {
                if let Some(live) = self.live.get_mut(&id) {
                    let gate = live.e1_fence.gate();
                    let _gate = gate.lock().unwrap_or_else(|error| error.into_inner());
                    if live.e1_fence.is_closing() || live.input_lease != "terminal" {
                        continue;
                    }
                    if let Some(hosted) = live.hosted.as_mut() {
                        if !hosted.initial_sent {
                            if let Some(bytes) = initial.as_ref() {
                                if hosted.terminal.write(bytes).is_ok() {
                                    hosted.initial_sent = true;
                                    hosted.initial_input = None;
                                    changed = true;
                                }
                            }
                        }
                    }
                }
            }
        }
        changed
    }

    fn poll_native_bridge(&mut self) -> bool {
        #[cfg(not(windows))]
        {
            return false;
        }
        #[cfg(windows)]
        {
            let ids = self.live.keys().cloned().collect::<Vec<_>>();
            let mut changed = false;
            for id in ids {
                let mut events = Vec::new();
                if let Some(live) = self.live.get_mut(&id) {
                    if let Some(rx) = &live.bridge_events {
                        for _ in 0..64 {
                            match rx.try_recv() {
                                Ok(event) => events.push(event),
                                Err(_) => break,
                            }
                        }
                    }
                }
                for event in events {
                    changed |= self.apply_native_bridge_event(&id, event);
                }
            }
            changed
        }
    }

    #[cfg(windows)]
    fn apply_native_bridge_event(&mut self, session_id: &str, event: NativeBridgeEvent) -> bool {
        match event {
            NativeBridgeEvent::Attached { connection_seq, .. } => {
                self.bridge_generation = self.bridge_generation.saturating_add(1);
                let generation = self.bridge_generation;
                if let Some(live) = self.live.get_mut(session_id) {
                    live.bridge_active = true;
                    live.bridge_peer_generation = generation;
                    live.bridge_connection_seq = connection_seq;
                    let lease_owner = if live.input_lease == "terminal" {
                        BridgeLeaseOwner::Terminal
                    } else {
                        live.input_generation = generation;
                        BridgeLeaseOwner::Gui
                    };
                    let thread_id = if !live.binding_native.is_empty() {
                        live.binding_native.clone()
                    } else {
                        self.state.session(session_id).and_then(|session| session.native_session_id.clone()).unwrap_or_default()
                    };
                    let context_generation = self.state.session(session_id).map(|session| session.context_generation).unwrap_or(0);
                    if let Some(bridge) = &live.bridge {
                        bridge.update_binding(lease_owner, live.input_generation, &thread_id, context_generation);
                        bridge.hello(generation);
                    }
                    live.status = format!("Native TUI attached ({connection_seq})");
                }
                self.no_clients_since = None;
                self.closing_since = None;
                self.dirty = true;
                self.notice("Native TUI подключён к bridge");
                true
            }
            NativeBridgeEvent::ContextCompacted { thread_id, item_id, source } => {
                self.observe_context_compacted(session_id, &thread_id, &item_id, &source)
            }
            NativeBridgeEvent::Closed { connection_seq, reason, .. } => {
                if let Some(live) = self.live.get_mut(session_id) {
                    live.bridge_active = false;
                    live.bridge_peer_generation = 0;
                    live.bridge_connection_seq = 0;
                    live.status = format!("Native TUI closed ({connection_seq})");
                }
                if !self.live.values().any(|live| live.bridge_retained())
                    && self.server.client_count() == 0
                {
                    self.no_clients_since = Some(Instant::now());
                }
                self.notice(format!("Native TUI отсоединён: {}", short_chars(&reason, 200)));
                true
            }
            NativeBridgeEvent::ThreadChanged { previous_thread_id, thread_id, source } => {
                let changed = self.apply_native(session_id, NativeEvent::SessionReady {
                    native_id: thread_id.clone(),
                });
                let context_generation = self.state.session(session_id)
                    .map(|session| session.context_generation)
                    .unwrap_or(0);
                if let Some(live) = self.live.get_mut(session_id) {
                    if let Some(bridge) = &live.bridge {
                        let owner = if live.input_lease == "terminal" { BridgeLeaseOwner::Terminal } else { BridgeLeaseOwner::Gui };
                        bridge.update_binding(owner, live.input_generation, &thread_id, context_generation);
                    }
                }
                crate::handoff::e1_observe(&self.home, "bridge-thread-changed", serde_json::json!({
                    "session_id": session_id,
                    "previous_thread_id": previous_thread_id,
                    "thread_id": thread_id,
                    "source": source,
                    "context_generation": context_generation,
                }));
                changed
            }
            NativeBridgeEvent::Written {
                request_key, method, attempt_id, thread_id, input_sha256, input_bytes,
                components, memo_omitted, ..
            } => {
                self.record_prompt_stage(session_id, "written", None);
                if let Some(session) = self.state.session_mut(session_id) {
                    if let Some(sent) = session.last_sent.as_mut().filter(|sent| sent.attempt_id == attempt_id) {
                        sent.native_thread_id = thread_id.clone();
                    }
                }
                crate::handoff::e1_observe(&self.home, "bridge-written", serde_json::json!({
                    "session_id": session_id,
                    "request_key": request_key,
                    "method": method,
                    "attempt_id": attempt_id,
                    "thread_id": thread_id,
                    "input_sha256": input_sha256,
                    "input_bytes": input_bytes,
                    "packet_id": components.memo.as_ref().map(|memo| memo.packet_id.clone()),
                    "mark_event_id": components.mark.as_ref().map(|mark| mark.event_id.clone()),
                    "memo_omitted": memo_omitted,
                }));
                true
            }
            NativeBridgeEvent::ExactAccepted {
                attempt_id, thread_id, turn_id, components, input_sha256, input_bytes, ..
            } => {
                if let Some(live) = self.live.get_mut(session_id) {
                    if live.turn.attempt_id.as_deref() == Some(attempt_id.as_str())
                        || live.turn.pending_attempt.as_deref() == Some(attempt_id.as_str())
                    {
                        if let Some(ctx) = live.turn.ctx.as_mut() {
                            ctx.native_session_id = Some(thread_id.clone());
                        }
                    }
                }
                self.apply_native(session_id, NativeEvent::TurnStarted {
                    turn_id: turn_id.clone(),
                    attempt_id: attempt_id.clone(),
                });
                self.confirm_e1_native_acceptance(session_id, &attempt_id, &turn_id, Some(&components));
                crate::handoff::e1_observe(&self.home, "bridge-exact-accepted", serde_json::json!({
                    "session_id": session_id,
                    "attempt_id": attempt_id,
                    "turn_id": turn_id,
                    "input_sha256": input_sha256,
                    "input_bytes": input_bytes,
                }));
                true
            }
            NativeBridgeEvent::SteerAccepted { attempt_id, thread_id, turn_id, .. } => {
                if let Some(live) = self.live.get_mut(session_id) {
                    if live.turn.attempt_id.as_deref() == Some(attempt_id.as_str())
                        || live.turn.pending_attempt.as_deref() == Some(attempt_id.as_str())
                    {
                        if let Some(ctx) = live.turn.ctx.as_mut() {
                            ctx.native_session_id = Some(thread_id.clone());
                        }
                    }
                }
                if let Some(session) = self.state.session_mut(session_id) {
                    if let Some(sent) = session.last_sent.as_mut().filter(|sent| sent.attempt_id == attempt_id) {
                        sent.native_thread_id = thread_id.clone();
                        sent.native_turn_id = turn_id.clone();
                    }
                }
                self.record_prompt_stage(session_id, "accepted", Some(&turn_id));
                crate::handoff::e1_observe(&self.home, "bridge-steer-accepted", serde_json::json!({
                    "session_id": session_id,
                    "attempt_id": attempt_id,
                    "thread_id": thread_id,
                    "turn_id": turn_id,
                }));
                true
            }
            NativeBridgeEvent::Unwritten { attempt_id, reason, .. } => {
                self.finish_bridge_attempt(session_id, attempt_id.as_deref(), "not-sent", &reason);
                true
            }
            NativeBridgeEvent::Unknown { attempt_id, detail, .. } => {
                self.finish_bridge_attempt(session_id, Some(&attempt_id), "possibly-submitted", &detail);
                true
            }
            NativeBridgeEvent::NativeTerminal { attempt_id, thread_id, status, turn_id, detail, .. } => {
                if let Some(live) = self.live.get_mut(session_id) {
                    if attempt_id.as_deref().is_some_and(|attempt| {
                        live.turn.attempt_id.as_deref() == Some(attempt)
                            || live.turn.pending_attempt.as_deref() == Some(attempt)
                    }) {
                        if let Some(ctx) = live.turn.ctx.as_mut() {
                            ctx.native_session_id = Some(thread_id);
                        }
                    }
                }
                self.apply_native(session_id, NativeEvent::NativeTerminal {
                    attempt_id: attempt_id.unwrap_or_default(),
                    status,
                    native_turn_id: (!turn_id.is_empty()).then_some(turn_id),
                });
                if !detail.is_empty() {
                    self.notice(format!("Native TUI: {}", short_chars(&detail, 200)));
                }
                true
            }
            NativeBridgeEvent::Admit { request_key, method, params, .. } => {
                self.admit_native_bridge(session_id, request_key, &method, &params)
            }
            NativeBridgeEvent::ServerRequest {
                request_key, method, owner, options, ..
            } => {
                if owner == BridgePermissionOwner::Gui {
                    let permission_id = format!("bridge-{request_key}");
                    if let Some(live) = self.live.get_mut(session_id) {
                        if !live.permissions.iter().any(|request| request.id == permission_id) {
                            live.permissions.push_back(crate::backend::PermissionRequest {
                                id: permission_id.clone(),
                                title: method.clone(),
                                detail: "Native TUI approval".into(),
                                options,
                            });
                        }
                        live.bridge_permissions.insert(permission_id, (request_key.clone(), method.clone()));
                        live.status = "Native TUI: требуется approval".into();
                    }
                }
                crate::handoff::e1_observe(&self.home, "bridge-server-request", serde_json::json!({
                    "session_id": session_id,
                    "request_key": request_key,
                    "method": method,
                    "owner": if owner == BridgePermissionOwner::Gui { "gui" } else { "terminal" },
                }));
                true
            }
            NativeBridgeEvent::ServerRequestResolved { request_key, owner, .. } => {
                let permission_id = format!("bridge-{request_key}");
                if let Some(live) = self.live.get_mut(session_id) {
                    live.permissions.retain(|request| request.id != permission_id);
                    live.permission_replies.remove(&permission_id);
                    live.bridge_permissions.remove(&permission_id);
                }
                crate::handoff::e1_observe(&self.home, "bridge-server-request-resolved", serde_json::json!({
                    "session_id": session_id,
                    "request_key": request_key,
                    "owner": if owner == BridgePermissionOwner::Gui { "gui" } else { "terminal" },
                }));
                true
            }
        }
    }

    #[cfg(windows)]
    fn admit_native_bridge(
        &mut self,
        session_id: &str,
        request_key: u64,
        method: &str,
        params: &serde_json::Value,
    ) -> bool {
        let reject = |host: &Host, code: i64, message: &str| {
            if let Some(live) = host.live.get(session_id) {
                if let Some(bridge) = &live.bridge {
                    let _ = bridge.admit_result(request_key, BridgeAdmitDecision::Reject {
                        code,
                        message: message.into(),
                    });
                }
            }
            false
        };
        if !matches!(method, "turn/start" | "turn/steer") {
            return reject(self, -32601, "native bridge supports ordinary turn/start and turn/steer");
        }
        let Some(session) = self.state.session(session_id).cloned() else {
            return reject(self, -32000, "logical session is missing");
        };
        let Some(live) = self.live.get(session_id) else {
            return reject(self, -32000, "native session is missing");
        };
        if live.bridge.is_none() {
            return reject(self, -32000, "native bridge is not active");
        }
        if live.input_lease != "terminal" || live.bridge_lease.is_closing() {
            return reject(self, -32000, "terminal input lease is not active");
        }
        if method == "turn/start" && session.in_flight.is_some() {
            return reject(self, -32000, "native turn is already in flight");
        }
        if method == "turn/steer" && session.in_flight.is_none() {
            return reject(self, -32000, "turn/steer requires a current native turn");
        }
        let thread_id = params.get("threadId").and_then(|value| value.as_str()).unwrap_or("");
        if thread_id.is_empty()
            || session.native_session_id.as_deref() != Some(thread_id)
            || live.binding_native != thread_id
        {
            return reject(self, -32000, "native thread does not match the confirmed binding");
        }
        if method == "turn/steer" {
            let Some(attempt_id) = live.turn.attempt_id.clone()
                .or_else(|| session.in_flight.clone())
                .filter(|attempt| !attempt.is_empty())
            else {
                return reject(self, -32000, "turn/steer has no current exact attempt");
            };
            let context_generation = session.context_generation;
            let decision = BridgeAdmitDecision::Write {
                attempt_id,
                origin_id: uuid::Uuid::new_v4().to_string(),
                context_generation,
                components: TurnComponents {
                    memo: None,
                    mark: None,
                    thread_id: thread_id.to_string(),
                    input_sha256: String::new(),
                    input_bytes: 0,
                },
            };
            let admitted = self.live.get(session_id)
                .and_then(|live| live.bridge.as_ref())
                .is_some_and(|bridge| bridge.admit_result(request_key, decision));
            if !admitted { return reject(self, -32000, "turn/steer admission was not delivered"); }
            return true;
        }
        let capabilities = live.capabilities.clone();
        let text = bridge_input_text(params);
        let visible = if text.is_empty() { "[native input]" } else { &text };
        let attempt_id = new_id("turn");
        let origin_id = uuid::Uuid::new_v4().to_string();
        let client_generation = self.e1_client_generation(session_id);
        let owner_generation = self.owner_client_generation().unwrap_or(client_generation);
        let identity = E1TurnIdentity {
            session_id: session_id.to_string(),
            attempt_id: attempt_id.clone(),
            origin_id: origin_id.clone(),
            owner_epoch: self.epoch,
            client_generation,
            context_generation: session.context_generation,
        };
        let e1_context = self.e1_context(session_id, identity);
        let mut memo_packet = None;
        let mut memo_admission = None;
        let mut mark = None;
        if let Some(context) = e1_context.as_ref() {
            if let Some(live) = self.live.get_mut(session_id) {
                live.e1_fence.set_identity(self.epoch, client_generation, session.context_generation);
                live.e1_client_generation = client_generation;
                live.e1_owner_client_generation = owner_generation;
                if let Some(packet) = live.e1_prepare(context) {
                    if packet.validate().is_ok() && live.e1_admit(context, &packet).is_ok() {
                        let memory_epoch = self.e1_memory_epoch.load(std::sync::atomic::Ordering::SeqCst);
                        memo_admission = Some(E1Admission::from_packet(
                            &attempt_id,
                            &origin_id,
                            &packet,
                            self.epoch,
                            client_generation,
                            session.context_generation,
                            memory_epoch,
                        ));
                        memo_packet = Some(packet);
                    }
                }
                if let Ok(Some(candidate)) = live.e1_withdrawal_mark(context, None) {
                    if live.e1_stage_mark(context, &candidate).is_ok() {
                        mark = Some(candidate);
                    }
                }
            }
        }
        let project_path = self.state.project_of_session(session_id)
            .map(|project| project.path.clone())
            .filter(|path| !path.is_empty())
            .unwrap_or_else(|| session.scratch_path.clone());
        if project_path.is_empty() {
            return reject(self, -32000, "session has no project or scratch path");
        }
        let model = params.get("model").and_then(|value| value.as_str()).unwrap_or(&session.model).to_string();
        let effort = params.get("effort").and_then(|value| value.as_str()).unwrap_or(&session.effort).to_string();
        let context_generation = session.context_generation;
        let ctx = TurnContext {
            schema: crate::handoff::SCHEMA,
            at_ms: now_ms(),
            project_id: self.state.project_of_session(session_id).map(|project| project.id.clone()).unwrap_or_default(),
            project_path,
            session_id: session_id.to_string(),
            provider: session.provider.clone(),
            native_session_id: Some(thread_id.to_string()),
            model,
            effort,
            attempt_id: attempt_id.clone(),
            user_text: text.clone(),
            sent_text: text.clone(),
            capabilities,
        };
        let Some(target) = self.state.session_mut(session_id) else {
            return reject(self, -32000, "logical session disappeared");
        };
        let mut message = ChatMessage::new("you", &format!("ВЫ · {}", provider_display(&session.provider)), visible);
        message.id = format!("user-{attempt_id}");
        message.status = "pending".into();
        message.meta = "direct_user".into();
        message.origin_id = origin_id.clone();
        target.messages.push(message);
        target.in_flight = Some(attempt_id.clone());
        target.recovery_state = "idle".into();
        target.recovery_basis = target.recovery_basis.saturating_add(1);
        target.updated_at = now_ms();
        self.dirty = true;
        if let Err(error) = self.save_state() {
            if let Some(session) = self.state.session_mut(session_id) {
                session.in_flight = None;
                session.messages.retain(|message| message.id != format!("user-{attempt_id}"));
            }
            self.dirty = false;
            return reject(self, -32000, &format!("native input intent is not durable: {error}"));
        }
        let Some(live) = self.live.get_mut(session_id) else {
            return reject(self, -32000, "native session disappeared");
        };
        live.turn.pending_attempt = Some(attempt_id.clone());
        live.last_attempt = Some(attempt_id.clone());
        live.turn.attempt_id = Some(attempt_id.clone());
        live.turn.ctx = Some(ctx);
        live.turn.confirmed = false;
        live.turn.writer_thread = None;
        live.turn.writer_components = None;
        live.turn.assistant.clear();
        live.turn.codex_hook_failures.clear();
        live.turn.tools.clear();
        live.turn.started_at = Some(Instant::now());
        live.turn.native_command = false;
        live.phase = "busy".into();
        live.idle_since = None;
        let component_mark = mark.clone();
        if let Some(context) = e1_context {
            if let Some(packet) = memo_packet {
                live.e1_delivery = Some(E1Delivery {
                    attempt_id: attempt_id.clone(),
                    context: context.clone(),
                    packet,
                });
            }
            if let Some(mark) = mark {
                live.e1_mark = Some(E1Mark {
                    attempt_id: attempt_id.clone(),
                    context,
                    mark,
                });
            }
        }
        let decision = BridgeAdmitDecision::Write {
            attempt_id: attempt_id.clone(),
            origin_id,
            context_generation,
            components: TurnComponents {
                memo: memo_admission,
                mark: component_mark,
                thread_id: thread_id.to_string(),
                input_sha256: String::new(),
                input_bytes: 0,
            },
        };
        let accepted = live.bridge.as_ref().is_some_and(|bridge| bridge.admit_result(request_key, decision));
        if !accepted {
            self.finish_bridge_attempt(session_id, Some(&attempt_id), "not-sent", "bridge admission channel closed");
        }
        accepted
    }

    #[cfg(windows)]
    fn finish_bridge_attempt(&mut self, session_id: &str, attempt_id: Option<&str>, stage: &str, detail: &str) {
        let Some(attempt_id) = attempt_id else { return; };
        let matches = self.state.session(session_id)
            .and_then(|session| session.in_flight.as_deref()) == Some(attempt_id)
            || self.live.get(session_id)
                .is_some_and(|live| live.turn.attempt_id.as_deref() == Some(attempt_id));
        if !matches { return; }
        self.record_prompt_stage(session_id, stage, None);
        let uncertain = stage != "not-sent";
        if let Some(live) = self.live.get_mut(session_id) {
            if live.turn.attempt_id.as_deref() == Some(attempt_id) {
                if uncertain {
                    live.turn.confirmed = false;
                    live.turn.last_status = "unknown".into();
                    live.cleanup_pending = true;
                    live.cleanup_attempt = Some(attempt_id.to_string());
                    live.cleanup_requested = live.backend.as_ref()
                        .is_some_and(|backend| backend.send(NativeCommand::Retire { attempt_id: attempt_id.to_string() }));
                    live.phase = "cleanup_pending".into();
                } else {
                    live.turn.attempt_id = None;
                    live.turn.pending_attempt = None;
                    live.turn.confirmed = false;
                    if let Some(mark) = live.e1_mark.take() {
                        let _ = live.e1_release_unwritten_mark(&mark.context, &mark.mark);
                    }
                    live.e1_delivery = None;
                }
            }
        }
        if let Some(session) = self.state.session_mut(session_id) {
            if !uncertain && session.in_flight.as_deref() == Some(attempt_id) {
                session.in_flight = None;
            }
            if let Some(message) = session.messages.iter_mut().find(|message| message.id == format!("user-{attempt_id}")) {
                message.status = if stage == "not-sent" { "failed" } else { "unknown" }.into();
            }
        }
        self.notice(format!("Native TUI: {stage} ({})", short_chars(detail, 180)));
        self.dirty = true;
    }

    fn poll_native(&mut self) -> bool {
        self.poll_retained();
        let ids = self.live.keys().cloned().collect::<Vec<_>>();
        let mut changed = false;
        for id in ids {
            let mut events = Vec::new();
            if let Some(live) = self.live.get_mut(&id) {
                if let Some(rx) = &live.events {
                    for _ in 0..64 {
                        match rx.try_recv() {
                            Ok(event) => events.push(event),
                            Err(_) => break,
                        }
                    }
                }
            }
            for event in events {
                changed |= self.apply_native(&id, event);
            }
            if let Some(l)=self.live.get_mut(&id) {
                if l.cleanup_pending&&!l.cleanup_requested {
                    if let Some(attempt)=&l.cleanup_attempt { l.cleanup_requested=l.backend.as_ref().is_some_and(|b|b.send(NativeCommand::Retire{attempt_id:attempt.clone()})); }
                }
            }
            let batch = self
                .live
                .get(&id)
                .and_then(|l| l.backend.as_ref())
                .map(|b| b.poll_diagnostics());
            if let Some(batch) = batch {
                changed |= self.apply_diagnostics(&id, batch);
            }
            // Readiness is the adapter's own fact, and the send path already
            // owns it: `try_send_queued` checks the handshake, the provider's
            // readiness (dsh binds without a model catalogue) and the exact
            // 30s pre-dispatch budget. Requiring a non-empty catalogue here
            // duplicated that logic and starved an accepted dsh prompt that
            // has no catalogue by contract. Every normal poll therefore hands
            // the queued state to the one dispatcher and paints any change.
            let before = self.live.get(&id).map(|l| (l.queued.is_some(), l.status.clone()));
            if before.as_ref().is_some_and(|(queued, _)| *queued) {
                let result = self.try_send_queued(&id);
                let after = self.live.get(&id).map(|l| (l.queued.is_some(), l.status.clone()));
                if after != before { changed = true; }
                if let Err(e) = result {
                    self.log_error("native queued input", &e);
                    changed = true;
                }
            }
        }
        changed
    }

    fn apply_diagnostics(&mut self, session_id: &str, batch: DiagBatch) -> bool {
        use crate::diagnostics::{Kind, Stage, Severity};
        let Some(session) = self.state.session(session_id) else { return false };
        let provider = session.provider.clone();
        let prior_outcome = session.last_outcome.as_ref().filter(|outcome|
            outcome.native_session_id == session.native_session_id).cloned();
        let Some(live) = self.live.get_mut(session_id) else { return false };
        let mut changed = batch.lost > 0;
        let mut lost = batch.lost;
        for event in batch.events {
            if event.epoch != live.native_epoch || event.provider != provider { continue; }
            changed = true;
            if let Some(millis) = event.duration_ms {
                if live.timings.len() >= MAX_TIMINGS { live.timings.remove(0); }
                live.timings.push(TimingView { stage: event.stage.label().into(), millis, source: "native_stage".into() });
            }
            if event.kind == Kind::QueueLoss { lost = lost.saturating_add(event.lost.unwrap_or(0)); }
            self.diagnostics.record(event.clone());
            if event.kind.is_cause() && !event.history_only {
                let attempt_active=live.queued.is_some()||live.turn.pending_attempt.is_some()||live.turn.attempt_id.is_some();
                let terminal_recovered = !attempt_active && !live.native_background_pending() && matches!(live.turn.last_status.as_str(), "completed" | "done" | "end_turn" | "cancelled" | "interrupted");
                let recovered = (live.connected && matches!(event.stage, Stage::Spawn | Stage::Handshake | Stage::Catalog | Stage::Session))
                    || (event.stage == Stage::Turn && terminal_recovered);
                let current = event.attempt.as_deref().is_none_or(|id| live.turn.attempt_id.as_deref() == Some(id)
                    || live.turn.pending_attempt.as_deref() == Some(id)
                    || (!attempt_active && !terminal_recovered && live.last_attempt.as_deref() == Some(id)
                        && prior_outcome.as_ref().is_some_and(|outcome| outcome.attempt_id == id
                            && outcome.connection_epoch == Some(live.connection_epoch))));
                let preserve = live.diagnostic.as_ref().is_some_and(|old| old.severity == Severity::Error
                    && matches!(event.kind, Kind::Eof | Kind::Exit | Kind::Unknown | Kind::Retry)
                    && (event.attempt.is_none() || old.attempt.is_none() || event.attempt == old.attempt));
                // Codex can end its internal 401 retries with a code-less
                // native error for that exact turn. Keep the proven cause as
                // primary; the generic event is still recorded in history.
                // Concrete RPC codes and IO/protocol faults remain visible.
                let auth_summary = live.diagnostic.as_ref().is_some_and(|old|
                    old.kind == Kind::AuthError && old.code == Some(401)
                    && old.stage == Stage::Turn && event.stage == Stage::Turn
                    && old.epoch == event.epoch && old.provider == event.provider
                    && old.attempt.as_ref().is_some_and(|id| !id.is_empty()) && old.attempt == event.attempt
                    && event.kind == Kind::RpcError && event.code.is_none()
                    && event.source == crate::diagnostics::Source::NativeEvent);
                if current && !recovered && !preserve && !auth_summary { live.diagnostic = Some(event); }
            }
        }
        // Native terminal events and diagnostics have separate bounded lanes.
        // If the terminal was consumed first, enrich only the exact failed
        // native outcome; never infer a terminal state from a diagnostic.
        if live.turn.attempt_id.is_none() && live.turn.pending_attempt.is_none() && live.queued.is_none() {
            if let Some(diagnostic) = live.diagnostic.as_ref().filter(|d|
                d.kind == Kind::AuthError && d.code == Some(401) && d.stage == Stage::Turn
                && !d.history_only && d.attempt.as_ref().is_some_and(|id| !id.is_empty())) {
                if let Some(session) = self.state.session_mut(session_id) {
                    let native_session_id = session.native_session_id.as_deref();
                    if let Some(outcome) = session.last_outcome.as_mut().filter(|outcome|
                        outcome.state == "failed" && outcome.source == crate::model::OutcomeSource::NativeTerminal
                        && Some(outcome.attempt_id.as_str()) == diagnostic.attempt.as_deref()
                        && outcome.connection_epoch == Some(live.connection_epoch)
                        && outcome.native_session_id.as_deref() == native_session_id
                        && outcome.native_turn_id.as_ref().is_some_and(|id| !id.is_empty())
                        && outcome.cause.as_ref().is_none_or(|cause| cause.code == "native_rpc")) {
                        outcome.cause = safe_cause(live);
                        self.dirty = true;
                    }
                }
            }
        }
        live.diagnostics_lost = live.diagnostics_lost.saturating_add(lost);
        self.diagnostics.lost = self.diagnostics.lost.saturating_add(lost);
        if changed { self.diagnostics.submit(); }
        changed
    }

    /// Persist the exact model/effort/cwd/native address used by the current
    /// ordinary attempt. Stages only move forward: queued -> written ->
    /// accepted -> terminal. `not-sent` may replace only a queued attempt.
    fn record_prompt_stage(&mut self, session_id: &str, stage: &str, native_turn_id: Option<&str>) {
        let Some((attempt_id, ctx, connection_id, native_thread_id)) = self.live.get(session_id).and_then(|live| {
            let attempt_id = live.turn.attempt_id.clone()
                .or_else(|| live.turn.pending_attempt.clone())
                .or_else(|| live.queued.as_ref().map(|queued| queued.attempt_id.clone()))?;
            // Coordinated-return prompts are not the session's ordinary input.
            if attempt_id.starts_with("return-") { return None; }
            let ctx = live.turn.ctx.clone()
                .or_else(|| live.queued.as_ref().map(|queued| queued.ctx.clone()))?;
            let native_thread_id = ctx.native_session_id.clone().unwrap_or_default();
            Some((
                attempt_id,
                ctx,
                format!("{session_id}/{}", live.connection_epoch),
                native_thread_id,
            ))
        }) else {
            return;
        };
        let Some(session) = self.state.session_mut(session_id) else { return; };
        let existing = session.last_sent.as_ref()
            .filter(|sent| sent.attempt_id == attempt_id)
            .cloned();
        if existing.as_ref().is_some_and(|sent| prompt_stage_rank(&sent.stage) > prompt_stage_rank(stage)) {
            return;
        }
        let exact_existing_thread = existing.as_ref()
            .map(|sent| sent.native_thread_id.clone())
            .filter(|thread| !thread.is_empty())
            .filter(|_| matches!(stage, "accepted" | "terminal"));
        let mut sent: SentTurn = existing.unwrap_or_default();
        sent.attempt_id = attempt_id;
        sent.stage = stage.to_string();
        sent.model = ctx.model;
        sent.effort = ctx.effort;
        sent.cwd = ctx.project_path;
        sent.connection_id = connection_id;
        sent.native_thread_id = exact_existing_thread.unwrap_or(native_thread_id);
        if let Some(turn_id) = native_turn_id.filter(|value| !value.is_empty()) {
            sent.native_turn_id = turn_id.to_string();
        }
        sent.observed_at = now_ms();
        session.last_sent = Some(sent);
        if matches!(stage, "written" | "possibly-submitted" | "accepted" | "terminal") {
            session.native_binding_provisional = false;
        }
        self.dirty = true;
    }

    /// The successful response to the pending `turn/start` is the native
    /// acceptance boundary. It confirms the exact admitted packet and the exact
    /// withdrawal mark selected for this attempt; a generic event or local admit
    /// alone never reaches this path.
    fn confirm_e1_native_acceptance(
        &mut self,
        session_id: &str,
        attempt_id: &str,
        turn_id: &str,
        components: Option<&TurnComponents>,
    ) {
        let (delivery, mark) = self.live.get(session_id)
            .map(|live| (live.e1_delivery.clone(), live.e1_mark.clone()))
            .unwrap_or((None, None));
        let delivery = delivery.filter(|delivery| delivery.attempt_id == attempt_id);
        let mark = mark.filter(|mark| mark.attempt_id == attempt_id);
        // None means the exact ACK did not report its composition. It is not
        // evidence that the mark was omitted; keep the staged attempt pending.
        let Some(components) = components else {
            crate::handoff::e1_observe(&self.home, "e1-ack-components-unknown", serde_json::json!({
                "attempt_id": attempt_id,
                "turn_id": turn_id,
                "packet_id": delivery.as_ref().map(|delivery| delivery.packet.packet_id.clone()),
                "mark_event_id": mark.as_ref().map(|mark| mark.mark.event_id.clone()),
            }));
            return;
        };
        if let Some(delivery) = delivery {
            let mut context = delivery.context.clone();
            if let Some(native) = context.native.as_mut() {
                native.turn_id = Some(turn_id.to_string());
            }
            let expected_thread = delivery.context.native.as_ref().map(|native| native.thread_id.clone()).unwrap_or_default();
            if expected_thread != components.thread_id {
                crate::handoff::e1_observe(&self.home, "delivery-omitted", serde_json::json!({
                    "attempt_id": attempt_id,
                    "turn_id": turn_id,
                    "packet_id": delivery.packet.packet_id,
                    "reason": "actual native thread differs from admitted context",
                    "expected_thread_id": expected_thread,
                    "actual_thread_id": components.thread_id,
                }));
            } else {
            match components.memo.as_ref() {
                Some(memo) => {
                    let same = memo.packet_id == delivery.packet.packet_id
                        && memo.revisions == delivery.packet.revisions;
                    if !same {
                        crate::handoff::e1_observe(&self.home, "delivery-confirm-failed", serde_json::json!({
                            "attempt_id": attempt_id,
                            "turn_id": turn_id,
                            "packet_id": memo.packet_id,
                            "reason": "actual components differ from admitted packet",
                        }));
                    } else {
                        let confirm = fractal_mem::E1DeliveryConfirm {
                            turn_id: turn_id.to_string(),
                            packet_id: memo.packet_id.clone(),
                            revisions: memo.revisions.iter().map(to_mem_revision).collect(),
                        };
                        let result = self.live.get_mut(session_id)
                            .map(|live| live.e1_confirm_delivery(&context, &confirm))
                            .unwrap_or_else(|| Err("live session missing".into()));
                        match result {
                            Ok(()) => {
                                crate::handoff::e1_observe(&self.home, "delivery-confirmed", serde_json::json!({
                                    "attempt_id": attempt_id,
                                    "turn_id": turn_id,
                                    "packet_id": memo.packet_id,
                                    "revision_key": memo.revision_key,
                                    "revisions": memo.revisions,
                                    "thread_id": context.native.as_ref().map(|native| native.thread_id.clone()),
                                    "input_sha256": components.input_sha256.clone(),
                                    "input_bytes": components.input_bytes,
                                    "source": "matched_turn_start_response",
                                }));
                            }
                            Err(error) => {
                                crate::handoff::e1_observe(&self.home, "delivery-confirm-failed", serde_json::json!({
                                    "attempt_id": attempt_id,
                                    "turn_id": turn_id,
                                    "packet_id": memo.packet_id,
                                    "reason": short_chars(&error, 300),
                                }));
                                self.notice(format!("Память: native delivery не подтверждена: {}", short_chars(&error, 300)));
                            }
                        }
                    }
                }
                None => {
                    crate::handoff::e1_observe(&self.home, "delivery-omitted", serde_json::json!({
                        "attempt_id": attempt_id,
                        "turn_id": turn_id,
                        "packet_id": delivery.packet.packet_id,
                        "reason": "actual turn/start components contain no admitted memo",
                    }));
                }
            }
            }
            if let Some(live) = self.live.get_mut(session_id) { live.e1_delivery = None; }
        }
        if let Some(mark) = mark {
            let actual_mark = components.mark.as_ref();
            let expected_thread = mark.context.native.as_ref().map(|native| native.thread_id.clone()).unwrap_or_default();
            let thread_matches = expected_thread == components.thread_id;
            let mut context = mark.context.clone();
            if let Some(native) = context.native.as_mut() {
                native.turn_id = Some(turn_id.to_string());
            }
            match actual_mark {
                Some(_) if !thread_matches => {
                    crate::handoff::e1_observe(&self.home, "mark-confirm-failed", serde_json::json!({
                        "attempt_id": attempt_id,
                        "event_id": mark.mark.event_id,
                        "turn_id": turn_id,
                        "reason": "actual mark belongs to another native thread",
                        "expected_thread_id": expected_thread,
                        "actual_thread_id": components.thread_id,
                    }));
                }
                Some(actual) if actual == &mark.mark => {
                    let result = self.live.get_mut(session_id)
                        .map(|live| live.e1_confirm_mark(&context, &mark.mark))
                        .unwrap_or_else(|| Err("live session missing".into()));
                    match result {
                        Ok(()) => {
                            crate::handoff::e1_observe(&self.home, "mark-confirmed", serde_json::json!({
                                "attempt_id": attempt_id,
                                "event_id": mark.mark.event_id,
                                "retired": mark.mark.retired,
                                "withdrawn": mark.mark.withdrawn,
                                "mark_sha256": sha256(&mark.mark.text),
                                "turn_id": turn_id,
                                "thread_id": context.native.as_ref().map(|native| native.thread_id.clone()),
                                "input_sha256": components.input_sha256.clone(),
                            }));
                            if let Some(live) = self.live.get_mut(session_id) { live.e1_mark = None; }
                        }
                        Err(error) => {
                            crate::handoff::e1_observe(&self.home, "mark-confirm-failed", serde_json::json!({
                                "attempt_id": attempt_id,
                                "event_id": mark.mark.event_id,
                                "turn_id": turn_id,
                                "reason": short_chars(&error, 300),
                            }));
                            self.notice(format!("Память: отметка отзыва не подтверждена: {}", short_chars(&error, 300)));
                        }
                    }
                }
                Some(_) => {
                    crate::handoff::e1_observe(&self.home, "mark-confirm-failed", serde_json::json!({
                        "attempt_id": attempt_id,
                        "event_id": mark.mark.event_id,
                        "turn_id": turn_id,
                        "reason": "actual mark differs from staged mark",
                    }));
                }
                None => {
                    let result = self.live.get_mut(session_id)
                        .map(|live| live.e1_release_unwritten_mark(&context, &mark.mark))
                        .unwrap_or_else(|| Err("live session missing".into()));
                    match result {
                        Ok(()) => {
                            crate::handoff::e1_observe(&self.home, "mark-unwritten", serde_json::json!({
                                "attempt_id": attempt_id,
                                "event_id": mark.mark.event_id,
                                "turn_id": turn_id,
                                "reason": if thread_matches {
                                    "actual turn/start components contain no mark"
                                } else {
                                    "actual native thread differs and contains no mark"
                                },
                            }));
                            if let Some(live) = self.live.get_mut(session_id) { live.e1_mark = None; }
                        }
                        Err(error) => {
                            crate::handoff::e1_observe(&self.home, "mark-confirm-failed", serde_json::json!({
                                "attempt_id": attempt_id,
                                "event_id": mark.mark.event_id,
                                "turn_id": turn_id,
                                "reason": short_chars(&error, 300),
                            }));
                        }
                    }
                }
            }
        }
    }

    fn observe_context_compacted(&mut self, session_id: &str, thread_id: &str, item_id: &str, source: &str) -> bool {
        if self.state.session(session_id).and_then(|session| session.native_session_id.as_deref()) != Some(thread_id) {
            return false;
        }
        let key = format!("{thread_id}/{item_id}");
        if let Some(live) = self.live.get_mut(session_id) {
            if !live.seen_context_compactions.insert(key) {
                return false;
            }
        }
        let generation = if let Some(session) = self.state.session_mut(session_id) {
            session.context_generation = session.context_generation.saturating_add(1);
            session.context_lost_reason = format!("native_context_compacted:{source}:{item_id}");
            Some(session.context_generation)
        } else {
            None
        };
        if let (Some(live), Some(generation)) = (self.live.get_mut(session_id), generation) {
            live.e1_fence.set_context_generation(generation);
            live.status = "Native context compacted; memo/mark presence is unknown".into();
        }
        self.dirty = true;
        true
    }

    fn apply_native(&mut self,session_id:&str,event:NativeEvent)->bool {
        let before=self.session_summary(session_id).and_then(|v|serde_json::to_value(v).ok());
        let changed=self.apply_native_inner(session_id,event);
        let after=self.session_summary(session_id).and_then(|v|serde_json::to_value(v).ok());
        if before!=after {self.state.index_revision=self.state.index_revision.saturating_add(1);self.dirty=true;}
        changed
    }
    fn apply_native_inner(&mut self, session_id: &str, event: NativeEvent) -> bool {
        let Some(session) = self.state.session(session_id).cloned() else {
            return false;
        };
        let provider = session.provider.clone();
        let author = provider_display(&provider);
        match event {
            NativeEvent::ProviderAccount {
                provider,
                auth,
                reason,
                source,
                observed_at,
                connection_epoch,
            } => {
                let (executable, profile) = crate::backend::provider_status_identity(&provider);
                let observation = ProviderAuthObservation {
                    auth,
                    reason,
                    source,
                    observed_at,
                    connection_epoch,
                    executable,
                    profile,
                };
                if let Some(live) = self.live.get_mut(session_id) {
                    if live.backend.is_some() && live.native_epoch == connection_epoch {
                        live.provider_auth = Some(observation.clone());
                    }
                }
                self.provider_auth.insert(provider, observation);
                true
            }
            NativeEvent::ConnectionEpoch(epoch) => {
                if let Some(live) = self.live.get_mut(session_id) {
                    live.native_epoch = epoch;
                    live.diagnostic = None;
                    live.status = format!("{provider}: handshake");
                }
                true
            }
            NativeEvent::WriterObserved { stage, attempt_id, thread_id, components } => {
                let Some(live) = self.live.get_mut(session_id) else { return false; };
                let matches = live.turn.attempt_id.as_deref() == Some(attempt_id.as_str())
                    || live.turn.pending_attempt.as_deref() == Some(attempt_id.as_str());
                if !matches {
                    return false;
                }
                if !thread_id.is_empty() {
                    if let Some(ctx) = live.turn.ctx.as_mut() {
                        if ctx.attempt_id == attempt_id {
                            ctx.native_session_id = Some(thread_id.clone());
                        }
                    }
                    live.turn.writer_thread = Some(thread_id);
                }
                live.turn.writer_components = components;
                let truthful_stage = if stage == "written" { "written" } else { "possibly-submitted" };
                self.record_prompt_stage(session_id, truthful_stage, None);
                true
            }
            NativeEvent::Status(text) => {
                // Fallback for adapters whose write path predates the typed
                // writer observation; it never supplies a newer address.
                if text == "Ход отправлен" {
                    self.record_prompt_stage(session_id, "written", None);
                }
                if let Some(live) = self.live.get_mut(session_id) {
                    live.status = text;
                }
                true
            }
            NativeEvent::OwnedActivity{baseline,active}=>{
                if let Some(l)=self.live.get_mut(session_id){
                    l.owned_baseline=baseline;l.owned_active=active;
                    if l.turn.attempt_id.is_none()&&l.queued.is_none(){l.phase=l.idle_phase().into();}
                }
                true
            }
            NativeEvent::ToolActivity{id,pending}=>{
                if let Some(l)=self.live.get_mut(session_id){
                    if pending {
                        if let Some(id)=id {if l.pending_tools.len()<256 {l.pending_tools.insert(id);}else{l.opaque_tools=true;}}
                        else {l.opaque_tools=true;}
                    } else if let Some(id)=id {l.pending_tools.remove(&id);}
                    if l.turn.attempt_id.is_none()&&l.queued.is_none(){l.phase=l.idle_phase().into();}
                }
                true
            }
            NativeEvent::Prepared{..}=>false,
            NativeEvent::Catalog {
                provider,
                models,
                efforts,
                current_model,
                current_effort,
                observed,
            } => {
                if let Some(live) = self.live.get_mut(session_id) {
                    live.catalog.models = models.clone();
                    live.catalog.efforts = efforts.clone();
                    live.catalog.provider_reported = provider.clone();
                    if observed {
                        if !current_model.is_empty() {
                            live.effective_model = current_model.clone();
                            live.catalog.current_model = current_model.clone();
                        }
                        if !current_effort.is_empty() {
                            live.effective_effort = current_effort.clone();
                            live.catalog.current_effort = current_effort;
                        }
                        let requested_model = self.state.session(session_id).map(|s| s.model.clone()).unwrap_or_default();
                        let requested_effort = self.state.session(session_id).map(|s| s.effort.clone()).unwrap_or_default();
                        live.config_pending = (!requested_model.is_empty() && requested_model != live.effective_model)
                            || (!requested_effort.is_empty() && requested_effort != live.effective_effort);
                    }
                }
                self.dirty = true;
                true
            }
            NativeEvent::Commands { status, commands } => {
                if let Some(live) = self.live.get_mut(session_id) {
                    live.commands_status = if status=="advertised" {"available".into()} else {status};
                    live.commands = commands.into_iter().map(|command| presentation::NativeCommand {
                        id: command.id.clone(),
                        name: command.name,
                        description: command.description,
                        input_hint: command.input_hint,
                        supported: true,
                        reason: None,
                    }).collect();
                }
                true
            }
            NativeEvent::Modes { current_id, available, route } => {
                if let Some(live) = self.live.get_mut(session_id) {
                    live.mode_route = route.clone();
                    live.modes = available.into_iter().map(|mode| presentation::CapabilityView {
                        id: mode.id.clone(),
                        label: mode.name,
                        supported: matches!(route.as_str(),"session/set_mode"|"session/set_config_option"),
                        enforcement: "native".into(),
                        reason: if route.is_empty() { Some("config options take priority over legacy modes, or no mode was offered".into()) } else { mode.description.is_empty().then(|| mode.description).or(None) },
                    }).collect();
                    live.effective_mode = current_id;
                    if self.state.session(session_id).is_some_and(|s|!s.requested_mode.is_empty()&&s.requested_mode==live.effective_mode) {live.binding_policy=live.effective_mode.clone();}
                }
                true
            }
            NativeEvent::ModeCurrent { id } => {
                if let Some(live) = self.live.get_mut(session_id) {
                    if id.is_empty() {
                        live.effective_mode.clear();
                        live.config_pending = true;
                    } else {
                        live.effective_mode = id;
                        if self.state.session(session_id).is_some_and(|s|!s.requested_mode.is_empty()&&s.requested_mode==live.effective_mode) {live.binding_policy=live.effective_mode.clone();}
                        live.config_pending = false;
                    }
                }
                true
            }
            NativeEvent::ModePending(pending)=>{if let Some(live)=self.live.get_mut(session_id){live.mode_pending=pending;}true}
            NativeEvent::ConfigUnconfirmed{model,effort}=>{
                if let Some(live)=self.live.get_mut(session_id) {
                    if model {live.effective_model.clear();live.catalog.current_model.clear();}
                    if effort {live.effective_effort.clear();live.catalog.current_effort.clear();}
                    live.config_pending=true;
                }true
            }
            NativeEvent::Scope { policy, roots, confirmed_limited, read_only, reason } => {
                if let Some(live) = self.live.get_mut(session_id) {
                    live.scope_reason = reason;
                    live.effective_mode = if policy == "unknown" {String::new()} else {policy.clone()};
                    if read_only {
                        let root = PathBuf::from(roots.first().cloned().unwrap_or_else(|| live.binding_cwd.clone()));
                        live.scope_kind = ScopeKind::ReadOnly { root };
                        live.scope_confirmed = true;
                        live.effective_mode = policy;
                    } else if confirmed_limited {
                        live.scope_kind = ScopeKind::Limited { roots: roots.into_iter().map(PathBuf::from).collect() };
                        live.scope_confirmed = true;
                        live.effective_mode = policy;
                        live.config_pending = false;
                    } else {
                        live.scope_kind = ScopeKind::Unbounded;
                        live.scope_confirmed = false;
                    }
                }
                true
            }
            NativeEvent::Binding { executable, profile } => {
                if let Some(live) = self.live.get_mut(session_id) {
                    live.binding_executable = executable;
                    live.binding_profile = profile;
                    // Headless adapters bind before the first explicit input.
                    if matches!(live.binding_provider.as_str(), "dsh" | "grok" | "mlai") {
                        live.phase = if live.busy() { "busy".into() } else { "ready".into() };
                        live.connected = true;
                        if !live.busy() { live.idle_since = Some(Instant::now()); }
                    }
                }
                true
            }
            NativeEvent::Socket { endpoint } => {
                if let Some(live) = self.live.get_mut(session_id) {
                    live.socket_endpoint = endpoint.clone();
                }
                #[cfg(windows)]
                if !endpoint.is_empty() {
                    if let Err(error) = self.start_native_bridge(session_id, &endpoint) {
                        self.log_error("native bridge start", &error);
                        self.notice(format!("Native bridge: {error}"));
                    }
                }
                true
            }
            NativeEvent::Efforts {
                model: _,
                efforts,
                default_effort: _,
            } => {
                if let Some(live) = self.live.get_mut(session_id) {
                    live.catalog.efforts = efforts;
                }
                self.dirty = true;
                true
            }
            NativeEvent::SessionReady { native_id } => {
                if provider == "codex" {
                    let Some(live) = self.live.get(session_id).filter(|live| live.backend.is_some()) else {
                        return false;
                    };
                    if !live.connected && !live.native_restart_pending {
                        match session.native_resume_id() {
                            Ok(None) => {}
                            Ok(Some(expected)) if expected == native_id => {}
                            _ => return false,
                        }
                    }
                }
                if let Some(live) = self.live.get_mut(session_id) {
                    if live.native_restart_pending && self.state.session(session_id)
                        .is_some_and(|s| s.native_session_id.as_deref() == Some(&native_id)) {
                        self.drop_backend(session_id);
                        return false;
                    }
                    live.native_restart_pending = false;
                }
                // A prepared Codex→dsh switch has no inbound native address:
                // the first id dsh reports is its own, so it is authoritative
                // on arrival rather than provisional.
                let mlai_session = self.live.get(session_id).is_some_and(|live| live.binding_provider == "mlai");
                let unbound_switch = self.live.get(session_id).is_some_and(|live| live.binding_provider == "dsh")
                    && self.state.session(session_id).is_some_and(|session| {
                        session.switch_origin.is_some() && session.native_session_id.is_none()
                    });
                let context_generation = if let Some(target) = self.state.session_mut(session_id) {
                    let replaced = target
                        .native_session_id
                        .as_deref()
                        .is_some_and(|previous| previous != native_id);
                    if replaced && !target.native_binding_provisional {
                        target.context_generation = target.context_generation.saturating_add(1);
                    }
                    if replaced {
                        if let Some(previous) = target.native_session_id.clone() {
                            if !previous.is_empty() && !target.native_thread_history.contains(&previous) {
                                target.native_thread_history.push(previous);
                            }
                        }
                    }
                    if replaced || target.native_session_id.is_none() {
                        target.native_binding_provisional = !(unbound_switch || mlai_session || provider == "grok");
                    } else if provider == "grok" {
                        target.native_binding_provisional = false;
                    }
                    target.native_session_id = Some(native_id.clone());
                    // The new route confirmed its own native id: the prepared
                    // switch is committed, its one continuation handoff is
                    // spent, and the old origin receipt stays readable.
                    if let Some(origin) = target.switch_origin.as_mut() {
                        origin.continuation.clear();
                    }
                    target.context_lost_reason.clear();
                    target.updated_at = now_ms();
                    target.context_generation
                } else {
                    0
                };
                let history = self.state.session(session_id).map(|session| session.native_thread_history.clone()).unwrap_or_default();
                if let Some(live) = self.live.get_mut(session_id) {
                    {
                        let mut allowed = live.resume_threads.lock().unwrap_or_else(|error| error.into_inner());
                        for thread in history {
                            if !thread.is_empty() { allowed.insert(thread); }
                        }
                    }
                    live.binding_native = native_id.clone();
                    live.e1_fence.set_context_generation(context_generation);
                    live.connected = true;
                    live.phase = if live.busy() { "busy".into() } else { "ready".into() };
                    if !live.busy() { live.idle_since = Some(Instant::now()); }
                    if let Some(started) = live.spawn_started {
                        if live.timings.len() >= MAX_TIMINGS { live.timings.remove(0); }
                        live.timings.push(TimingView { stage: "session".into(), millis: started.elapsed().as_millis() as u64, source: "host".into() });
                    }
                    if live.diagnostic.as_ref().is_none_or(|d| d.stage != crate::diagnostics::Stage::Turn) { live.diagnostic = None; }
                    live.status = "Соединение готово".into();
                }
                // Headless adapters confirm a native id on the written turn. The
                // already-written attempt adopts that real id as its session,
                // and no turn id is invented from it.
                let written_attempt = self.live.get(session_id).and_then(|live| {
                    matches!(live.binding_provider.as_str(), "dsh" | "grok")
                        .then(|| live.turn.attempt_id.clone()).flatten()
                });
                if let Some(attempt) = written_attempt {
                    if let Some(session) = self.state.session_mut(session_id) {
                        if let Some(sent) = session.last_sent.as_mut().filter(|sent| sent.attempt_id == attempt) {
                            sent.native_thread_id = native_id.clone();
                        }
                    }
                    // This matching record is the attempt's effective native
                    // acceptance. The terminal outcome stays a separate fact
                    // and no external turn id is derived from it.
                    if let Some(live) = self.live.get_mut(session_id) {
                        live.turn.confirmed = true;
                    }
                }
                self.attach_return_session(session_id, &native_id);
                self.dirty = true;
                true
            }
            NativeEvent::ContextCompacted { thread_id, item_id, source } => {
                self.observe_context_compacted(session_id, &thread_id, &item_id, &source)
            }
            NativeEvent::AssistantDisplay { id, mode, raw } => {
                let hidden = !mode.is_empty() && mode != "show";
                if let Some(target) = self.state.session_mut(session_id) {
                    if let Some(message) = target.messages.iter_mut().find(|message| message.id == id) {
                        message.display_mode = mode.clone();
                        message.display_raw = raw.clone();
                        if hidden {
                            message.body.clear();
                        }
                        message.updated_at = now_ms();
                    } else {
                        let mut message = ChatMessage::new("assistant", author, "");
                        message.id = id.clone();
                        message.status = "streaming".into();
                        message.display_mode = mode.clone();
                        message.display_raw = raw.clone();
                        target.messages.push(message);
                    }
                }
                if hidden {
                    if let Some(live) = self.live.get_mut(session_id) {
                        if live.turn.assistant_id.as_deref() == Some(id.as_str()) {
                            live.turn.assistant.clear();
                        }
                    }
                }
                true
            }
            NativeEvent::AssistantStart { id } => {
                self.commit_pending_user(session_id);
                if let Some(target) = self.state.session_mut(session_id) {
                    if let Some(message) = target.messages.iter_mut().find(|m| m.id == id) {
                        message.status = "streaming".into();
                        message.updated_at = now_ms();
                    } else {
                        let mut message = ChatMessage::new("assistant", author, "");
                        message.id = id.clone();
                        message.status = "streaming".into();
                        target.messages.push(message);
                    }
                }
                if let Some(live) = self.live.get_mut(session_id) {
                    live.turn.assistant_id = Some(id.clone());
                    live.status = "Печатает…".into();
                }
                true
            }
            NativeEvent::AssistantDelta { id, delta } => {
                self.commit_pending_user(session_id);
                let mut hidden = false;
                if let Some(target) = self.state.session_mut(session_id) {
                    if let Some(message) = target.messages.iter_mut().find(|m| m.id == id) {
                        hidden = !message.display_mode.is_empty() && message.display_mode != "show";
                        if !hidden {
                            message.body.push_str(&delta);
                            message.status = "streaming".into();
                            message.updated_at = now_ms();
                        }
                    } else {
                        let mut message = ChatMessage::new("assistant", author, &delta);
                        message.id = id.clone();
                        message.status = "streaming".into();
                        target.messages.push(message);
                    }
                }
                if let Some(live) = self.live.get_mut(session_id) {
                    live.turn.assistant_id = Some(id);
                    if !hidden {
                        live.turn.assistant.push_str(&delta);
                    }
                    live.status = "Печатает…".into();
                }
                true
            }
            NativeEvent::AssistantDone { id, text } => {
                let mut hidden = false;
                if let Some(target) = self.state.session_mut(session_id) {
                    if let Some(message) = target.messages.iter_mut().find(|m| m.id == id) {
                        hidden = !message.display_mode.is_empty() && message.display_mode != "show";
                        if !text.is_empty() && !hidden {
                            message.body = text.clone();
                        }
                        message.status = "done".into();
                        message.updated_at = now_ms();
                    }
                }
                if let Some(live) = self.live.get_mut(session_id) {
                    if !text.is_empty() && !hidden {
                        live.turn.assistant = text;
                    }
                    if hidden {
                        live.turn.assistant.clear();
                    }
                }
                self.dirty = true;
                true
            }
            NativeEvent::Tool {
                id,
                title,
                detail,
                status,
                evidence,
            } => {
                let status = if evidence.as_ref().map(|e| !e.success).unwrap_or(false) {
                    "failed".to_string()
                } else {
                    status
                };
                if let Some(target) = self.state.session_mut(session_id) {
                    if let Some(message) = target.messages.iter_mut().find(|m| m.id == id) {
                        message.author = title.clone();
                        message.body = detail.clone();
                        message.status = status.clone();
                        message.updated_at = now_ms();
                    } else {
                        let mut message = ChatMessage::new("tool", &title, &detail);
                        message.id = id.clone();
                        message.status = status.clone();
                        message.meta = "tool".into();
                        target.messages.push(message);
                    }
                }
                let record = ToolRecord {
                    call_id: id,
                    name: title,
                    status: status.clone(),
                    detail,
                    evidence,
                };
                if let Some(live) = self.live.get_mut(session_id) {
                    crate::delegation::remember_tool(&mut live.turn.tools, record);
                    live.status = "Инструмент".into();
                }
                true
            }
            NativeEvent::DelegationProposed { rpc_id, call } => {
                let result = self.record_proposal(session_id, &call);
                if let Some(rpc_id) = rpc_id {
                    if let Some(backend) = self.live.get(session_id).and_then(|live| live.backend.as_ref()) {
                        let _ = backend.send(NativeCommand::DelegationReceipt {
                            rpc_id, native_thread_id:call.thread_id, turn_id:call.turn_id,
                            recorded:result.is_ok(),
                        });
                    }
                }
                if let Err(reason) = result { self.status_line = reason; }
                true
            }
            NativeEvent::CodexHookRun { thread, turn, run, started } => {
                if let Some(live) = self.live.get_mut(session_id) {
                    if let Some(fact) = live.turn.codex_hook_failures.iter_mut().find(|f| f.address.thread == thread
                        && f.address.turn == turn && run.ends_with(&format!(":{}", f.address.call))) {
                        if started { fact.active_hook = Some(run); }
                        else if fact.active_hook.as_deref() == Some(&run) { fact.active_hook = None; }
                    }
                }
                false
            }
            NativeEvent::CodexHookFailure(fact) => {
                if let Some(live) = self.live.get_mut(session_id) {
                    if live.turn.attempt_id.as_deref() == Some(&fact.attempt) {
                        let facts = &mut live.turn.codex_hook_failures;
                        facts.retain(|f| f.attempt == fact.attempt);
                        if let Some(old) = facts.iter_mut().find(|f| f.address.call == fact.address.call) {
                            if old.address != fact.address || old.command != fact.command || old.cause != fact.cause {
                                old.delivered = true; // conflicting native facts cannot authorize an advisory
                            }
                        } else {
                            if facts.len() == 16 { facts.remove(0); }
                            facts.push(fact);
                        }
                    }
                }
                false
            }
            NativeEvent::CodexResumeFailed { native_id, reason } => {
                let Some(session) = self.state.session_mut(session_id) else { return false };
                if session.provider != "codex" || session.native_session_id.as_deref() != Some(&native_id) { return false; }
                if reason == crate::backend::CodexResumeFailure::RolloutMissing {
                    session.context_lost_reason = "codex_rollout_missing".into();
                } else if session.context_lost_reason == "codex_rollout_missing" {
                    session.context_lost_reason.clear();
                }
                // A prompt still held in the local queue never reached turn/start.
                // Other attempts retain their own terminal or unknown evidence.
                if let Some(queued) = self.live.get_mut(session_id).and_then(|l| l.queued.take()) {
                    self.fail_queued_before_send(session_id, &queued, "failed", reason.detail());
                }
                self.dirty = true;
                true
            }
            NativeEvent::Error(text) => {
                if provider == "grok" && self.live.get(session_id).is_some_and(|live| !live.connected) {
                    if let Some(queued) = self.live.get_mut(session_id).and_then(|live| live.queued.take()) {
                        self.fail_queued_before_send(session_id, &queued, "failed", &text);
                    }
                    self.drop_backend(session_id);
                }
                if let Some(live) = self.live.get_mut(session_id) {
                    live.status = text.clone();
                }
                self.push_system(session_id, "error", &text);
                self.status_line = text;
                true
            }
            NativeEvent::Notice(text) => {
                if let Some(live) = self.live.get_mut(session_id) {
                    live.status = text.clone();
                }
                if text.starts_with("разрешение")
                    || text.starts_with("сессия")
                    || text.starts_with("остановка")
                    || text.starts_with("параметры")
                {
                    self.push_system(session_id, "notice", &text);
                }
                true
            }
            NativeEvent::TurnUnwritten { attempt_id, reason, memo_packet_id, mark_event_id } => {
                let (delivery, mark) = self.live.get(session_id)
                    .map(|live| (live.e1_delivery.clone(), live.e1_mark.clone()))
                    .unwrap_or((None, None));
                if let Some(delivery) = delivery.filter(|delivery| delivery.attempt_id == attempt_id) {
                    crate::handoff::e1_observe(&self.home, "delivery-unwritten", serde_json::json!({
                        "attempt_id": attempt_id,
                        "packet_id": delivery.packet.packet_id,
                        "reason": reason,
                    }));
                    if let Some(live) = self.live.get_mut(session_id) { live.e1_delivery = None; }
                }
                if let Some(mark) = mark.filter(|mark| mark.attempt_id == attempt_id) {
                    let result = self.live.get_mut(session_id)
                        .map(|live| live.e1_release_unwritten_mark(&mark.context, &mark.mark))
                        .unwrap_or_else(|| Err("live session missing".into()));
                    match result {
                        Ok(()) => {
                            crate::handoff::e1_observe(&self.home, "mark-unwritten", serde_json::json!({
                                "attempt_id": attempt_id,
                                "event_id": mark.mark.event_id,
                                "reason": reason,
                            }));
                            if let Some(live) = self.live.get_mut(session_id) { live.e1_mark = None; }
                        }
                        Err(error) => {
                            crate::handoff::e1_observe(&self.home, "mark-confirm-failed", serde_json::json!({
                                "attempt_id": attempt_id,
                                "event_id": mark.mark.event_id,
                                "reason": short_chars(&error, 300),
                            }));
                        }
                    }
                }
                let _ = (memo_packet_id, mark_event_id);
                true
            }
            NativeEvent::E1Omission { attempt_id, reason, expected_thread_id, actual_thread_id, packet_id, mark_event_id } => {
                if let Some(live) = self.live.get_mut(session_id) {
                    if let Some(pending) = live.e1_mark.clone().filter(|pending| {
                        pending.attempt_id == attempt_id
                            && mark_event_id.as_deref() == Some(pending.mark.event_id.as_str())
                    }) {
                        if live.e1_release_unwritten_mark(&pending.context, &pending.mark).is_ok() {
                            live.e1_mark = None;
                        }
                    }
                    if let Some(delivery) = live.e1_delivery.as_ref().filter(|delivery| {
                        delivery.attempt_id == attempt_id
                            && packet_id.as_deref() == Some(delivery.packet.packet_id.as_str())
                    }) {
                        let _ = delivery;
                        live.e1_delivery = None;
                    }
                }
                crate::handoff::e1_observe(&self.home, "e1-omitted", serde_json::json!({
                    "attempt_id": attempt_id,
                    "reason": reason,
                    "expected_thread_id": expected_thread_id,
                    "actual_thread_id": actual_thread_id,
                    "packet_id": packet_id,
                    "mark_event_id": mark_event_id,
                }));
                true
            }
            NativeEvent::TurnAccepted { turn_id, attempt_id, components } => {
                let exact_thread = components.as_ref().map(|components| components.thread_id.clone())
                    .filter(|thread| !thread.is_empty());
                if let Some(thread) = exact_thread {
                    if let Some(live) = self.live.get_mut(session_id) {
                        let matches = live.turn.attempt_id.as_deref() == Some(attempt_id.as_str())
                            || live.turn.pending_attempt.as_deref() == Some(attempt_id.as_str());
                        if matches {
                            if let Some(ctx) = live.turn.ctx.as_mut() {
                                ctx.native_session_id = Some(thread.clone());
                            }
                            live.turn.writer_thread = Some(thread.clone());
                        }
                    }
                    if let Some(session) = self.state.session_mut(session_id) {
                        if let Some(sent) = session.last_sent.as_mut().filter(|sent| sent.attempt_id == attempt_id) {
                            sent.native_thread_id = thread;
                            if !turn_id.is_empty() {
                                sent.native_turn_id = turn_id.clone();
                            }
                        }
                    }
                }
                if !turn_id.is_empty() {
                    self.confirm_e1_native_acceptance(
                        session_id,
                        &attempt_id,
                        &turn_id,
                        components.as_ref(),
                    );
                }
                true
            }
            NativeEvent::TaskWritten { attempt_id } => {
                // The stdin frame landed in the official process. That is a
                // write receipt, not native acceptance: no native session or
                // turn id is stored until the CLI reports its own.
                let matches = self.live.get(session_id).is_some_and(|live| {
                    live.turn.attempt_id.as_deref() == Some(attempt_id.as_str())
                        || live.turn.pending_attempt.as_deref() == Some(attempt_id.as_str())
                });
                if !matches {
                    return false;
                }
                self.record_prompt_stage(session_id, "written", None);
                true
            }
            NativeEvent::TurnStarted { turn_id, attempt_id } => {
                let matches = self
                    .live
                    .get(session_id)
                    .map(|l| {
                        l.turn.attempt_id.as_deref() == Some(attempt_id.as_str())
                            || l.turn.pending_attempt.as_deref() == Some(attempt_id.as_str())
                    })
                    .unwrap_or(false);
                if !matches {
                    return false;
                }
                let exact_thread = self.live.get(session_id).and_then(|live| {
                    live.turn.writer_components.as_ref().map(|components| components.thread_id.clone())
                        .or_else(|| live.turn.writer_thread.clone())
                }).filter(|thread| !thread.is_empty());
                if let Some(thread) = exact_thread {
                    if let Some(live) = self.live.get_mut(session_id) {
                        if let Some(ctx) = live.turn.ctx.as_mut() {
                            ctx.native_session_id = Some(thread.clone());
                        }
                    }
                    if let Some(session) = self.state.session_mut(session_id) {
                        if let Some(sent) = session.last_sent.as_mut().filter(|sent| sent.attempt_id == attempt_id) {
                            sent.native_thread_id = thread;
                        }
                    }
                }
                self.record_prompt_stage(session_id, "accepted", Some(turn_id.as_str()));
                crate::handoff::e1_observe(
                    &self.home,
                    "native-accepted",
                    serde_json::json!({
                        "attempt_id": attempt_id.clone(),
                        "turn_id": turn_id.clone(),
                        "thread_id": self.state.session(session_id).and_then(|session| session.native_session_id.clone()),
                    }),
                );
                if attempt_id.starts_with("return-") && !turn_id.is_empty() {
                    let notification_id = attempt_id.trim_start_matches("return-").to_string();
                    let thread = self.state.session(session_id).and_then(|s| s.native_session_id.clone()).unwrap_or_default();
                    let provider = self.state.session(session_id).map(|session| session.provider.clone()).unwrap_or_default();
                    let epoch = self.live.get(session_id).map(|live| live.connection_epoch).unwrap_or(0);
                    if let Ok(continuation_id) = self.note_return(&notification_id, "accepted", &thread, &turn_id, "", &provider, &attempt_id, epoch) {
                        if let Some(record) = self.state.works.iter_mut().rev().find(|w| w.session_id == session_id && w.return_attempt == attempt_id) {
                            record.continuation_id = continuation_id;
                            record.delivery_state = "accepted".into();
                            record.stage = "native_accepted".into();
                            record.stage_label = stage_label("native_accepted").into();
                        }
                    }
                }
                if let Some(live) = self.live.get_mut(session_id) {
                    live.turn.confirmed = true;
                    live.native_user_started=true;
                    if live.diagnostic.as_ref().and_then(|d| d.attempt.as_deref()) != Some(attempt_id.as_str()) { live.diagnostic = None; }
                    live.turn.attempt_id = Some(attempt_id.clone());
                    live.turn.pending_attempt = None;
                    live.status = "Ход идёт".into();
                    if live.instruction_attempt.as_deref() == Some(attempt_id.as_str()) {
                        live.instructions = crate::instructions::mark_delivered(&live.instructions);
                    }
                    if let Some(ctx) = live.turn.ctx.clone() {
                        let mut normalized = NormalizedEvent::new("turn_started", &ctx);
                        normalized.turn_id = turn_id;
                        normalized.turn_id_source = if provider == "codex" { "native".into() } else { "attempt".into() };
                        normalized.status = "running".into();
                        if !live.turn.native_command { live.memory.normalized(&normalized); }
                    }
                }
                if let Some(target) = self.state.session_mut(session_id) {
                    if let Some(message) = target.messages.iter_mut().find(|m| m.id == format!("user-{attempt_id}")) {
                        message.status = "done".into();
                    }
                }
                self.dirty = true;
                true
            }
            NativeEvent::NativeTerminal{attempt_id,status,native_turn_id}=>{
                let matches=self.live.get(session_id).is_some_and(|l|l.turn.attempt_id.as_deref()==Some(attempt_id.as_str())||l.turn.pending_attempt.as_deref()==Some(attempt_id.as_str()));
                if !matches {return false;}
                if !attempt_id.starts_with("return-") {
                    self.record_prompt_stage(session_id, "terminal", native_turn_id.as_deref());
                }
                self.finish_direct_turn_observed(session_id,status,String::new(),crate::model::OutcomeSource::NativeTerminal,native_turn_id)
            }
            NativeEvent::TurnDone {
                attempt_id,
                status,
                detail,
            } => {
                let matches = self
                    .live
                    .get(session_id)
                    .map(|l| {
                        l.turn.attempt_id.as_deref() == Some(attempt_id.as_str())
                            || l.turn.pending_attempt.as_deref() == Some(attempt_id.as_str())
                    })
                    .unwrap_or(false);
                if !matches {
                    return false;
                }
                let mut rolled_back = false;
                let mut rollback_attach_error: Option<String> = None;
                let return_written = attempt_id.starts_with("return-") && self.state.works.iter().any(|work| {
                    work.return_attempt == attempt_id && matches!(work.delivery_state.as_str(), "sending" | "unknown")
                });
                let ordinary_written = self.state.session(session_id).and_then(|session| session.last_sent.as_ref())
                    .is_some_and(|sent| sent.attempt_id == attempt_id && prompt_stage_rank(&sent.stage) >= prompt_stage_rank("written"));
                let can_restore = status == "failed" && !return_written && !ordinary_written;
                // Record the failed dsh attempt against its own actor and epoch.
                // Restoring the Codex actor first would lose those facts.
                let done = self.finish_direct_turn(session_id, status, detail);
                if can_restore {
                    match self.rollback_prepared_switch(session_id) {
                        Ok(true) => rolled_back = true,
                        Ok(false) => {}
                        Err(error) => {
                            rolled_back = true;
                            rollback_attach_error = Some(error);
                        }
                    }
                }
                if rolled_back {
                    if let Some(live) = self.live.get_mut(session_id) {
                        live.status = match &rollback_attach_error {
                            Some(error) => format!("dsh не запустился. Восстановление исходной привязки Codex: {error}"),
                            None => "dsh не запустился: исходная привязка Codex восстановлена; ввод остался в композере".into(),
                        };
                    }
                    // The dsh process never started, so the task was definitely
                    // not delivered: the attempt is a failure, not an uncertain
                    // send, and the restored Codex session is idle and usable.
                    if let Some(session) = self.state.session_mut(session_id) {
                        if let Some(message) = session.messages.iter_mut().find(|message| message.id == format!("user-{attempt_id}")) {
                            message.status = "failed".into();
                        }
                        session.recovery_state = "idle".into();
                        session.updated_at = now_ms();
                    }
                    let notice = match &rollback_attach_error {
                        Some(error) => format!("Восстановление исходной привязки Codex: {error}."),
                        None => "Привязка Codex восстановлена; автоматической повторной отправки нет.".to_string(),
                    };
                    self.push_system(session_id, "notice", &notice);
                }
                done
            }
            NativeEvent::StopPending { attempt_id } => {
                if let Some(live) = self.live.get_mut(session_id) {
                    if live.turn.attempt_id.as_deref() == Some(attempt_id.as_str()) {
                        live.status = "Останавливаю…".into();
                    }
                }
                true
            }
            NativeEvent::StopUnknown { attempt_id } => {
                if let Some(live) = self.live.get_mut(session_id) {
                    if live.turn.attempt_id.as_deref() == Some(attempt_id.as_str())
                        || live.turn.pending_attempt.as_deref() == Some(attempt_id.as_str())
                    {
                        live.status = "Остановка не подтверждена; жду terminal".into();
                    }
                }
                true
            }
            NativeEvent::Permission(p) => {
                if let Some(live) = self.live.get_mut(session_id) {
                    if !live.permissions.iter().any(|x| x.id == p.id) {
                        live.permissions.push_back(p.clone());
                    }
                    live.status = p.title.clone();
                }
                true
            }
            NativeEvent::PermissionResolved { id } => {
                if let Some(live) = self.live.get_mut(session_id) {
                    live.permissions.retain(|p| p.id != id);
                    live.permission_replies.remove(&id);
                    live.status = "Разрешение обработано".into();
                }
                true
            }
            NativeEvent::Context { used, size } => {
                if let Some(live) = self.live.get_mut(session_id) {
                    live.context_used = used;
                    live.context_size = size;
                }
                true
            }
            NativeEvent::Capabilities { capabilities, .. } => {
                if let Some(live) = self.live.get_mut(session_id) {
                    live.capabilities = capabilities;
                }
                true
            }
            NativeEvent::Diagnostic(diagnostic) => {
                self.apply_diagnostics(session_id, DiagBatch { events:vec![diagnostic], lost:0 })
            }
            NativeEvent::Retired{attempt_id,confirmed}=>{
                let matches=self.live.get(session_id).is_some_and(|l|l.cleanup_pending&&l.cleanup_attempt.as_deref()==Some(attempt_id.as_str()));
                if !matches {return false;}
                if confirmed {
                    if let Some(l)=self.live.get_mut(session_id) {
                        l.cleanup_pending=false;l.cleanup_requested=false;l.cleanup_attempt=None;
                        if l.turn.attempt_id.as_deref()==Some(attempt_id.as_str()) || l.turn.pending_attempt.as_deref()==Some(attempt_id.as_str()) {
                            l.turn.attempt_id=None;l.turn.pending_attempt=None;l.turn.confirmed=false;
                        }
                        l.scope_expanded=false;l.pending_tools.clear();l.opaque_tools=false;l.native_user_started=false;l.owned_active=Some(0);
                    }
                    if let Some(session)=self.state.session_mut(session_id) {
                        if session.in_flight.as_deref()==Some(attempt_id.as_str()) { session.in_flight=None; }
                    }
                    self.drop_backend(session_id);
                } else if let Some(l)=self.live.get_mut(session_id) {l.phase="cleanup_unknown".into();l.status="Owned process termination was not confirmed; exact Stop may retry cleanup".into();}
                true
            }
            NativeEvent::Disconnected(text) => {
                let mut had_turn = false;
                if let Some(live) = self.live.get_mut(session_id) {
                    had_turn = live.turn.attempt_id.is_some() || live.queued.is_some();
                    live.connected = false;
                    live.backend_started = false;
                    live.status = text.clone();
                    live.permissions.clear();
                    live.permission_replies.clear();
                }
                if had_turn {
                    self.finish_direct_turn(session_id, "unknown".into(), text.clone());
                }
                self.push_system(session_id, "error", &format!("Соединение закрыто: {text}"));
                if !self.live.get(session_id).is_some_and(|l|l.cleanup_pending) {self.drop_backend(session_id);}
                self.status_line = text;
                true
            }
        }
    }

    fn commit_pending_user(&mut self, session_id: &str) {
        let Some(live) = self.live.get(session_id) else { return };
        if !live.turn.confirmed {
            return;
        }
        let Some(attempt) = live.turn.attempt_id.clone() else { return };
        if let Some(target) = self.state.session_mut(session_id) {
            if let Some(message) = target.messages.iter_mut().find(|m| m.id == format!("user-{attempt}")) {
                if message.status != "done" {
                    message.status = "done".into();
                    message.updated_at = now_ms();
                    self.dirty = true;
                }
            }
        }
    }

    fn push_system(&mut self, session_id: &str, role: &str, text: &str) {
        if let Some(target) = self.state.session_mut(session_id) {
            target.messages.push(ChatMessage::new(role, "СИСТЕМА", text));
            target.updated_at = now_ms();
            self.dirty = true;
        }
    }

    /// A prepared codex→dsh switch whose first dsh process definitely failed
    /// (never took the task) restores the exact origin binding: same Codex
    /// thread, mode, model and effort, with the input left in the composer.
    /// An uncertain outcome never reaches this path and is never replayed.
    fn rollback_prepared_switch(&mut self, session_id: &str) -> Result<bool, String> {
        let Some(session) = self.state.session(session_id) else { return Ok(false) };
        if session.provider != "dsh" || session.native_session_id.is_some() {
            return Ok(false);
        }
        let Some(origin) = session.switch_origin.clone() else { return Ok(false) };
        if origin.provider != "codex" || origin.native_session_id.is_none() {
            return Ok(false);
        }
        let Some(target) = self.state.session_mut(session_id) else { return Ok(false) };
        target.provider = origin.provider.clone();
        target.native_session_id = origin.native_session_id.clone();
        target.native_binding_provisional = false;
        target.requested_mode = origin.requested_mode.clone();
        target.model = origin.model.clone();
        target.effort = origin.effort.clone();
        // Only a verified switch to dsh ever sets this, so a rolled-back
        // Codex binding never keeps a dsh preset.
        target.dsh_permission = None;
        target.switch_origin = None;
        target.config_revision = target.config_revision.saturating_add(1);
        target.updated_at = now_ms();
        let saved = self.save_state().map_err(|why| format!("не удалось сохранить исходную привязку: {why}"));
        if let Err(why) = &saved { self.log_error("switch rollback save", why); }
        // dsh was never spawned: the live Codex actor is still this session's
        // binding. Restore the session fields and leave that actor in place.
        let still_origin = self.live.get(session_id).is_some_and(|live| {
            live.binding_provider == "codex" && live.backend.is_some()
        }) && !self.retained.contains_key(session_id);
        if still_origin {
            return saved.map(|()| true);
        }
        // The retained owner is the exact old binding (its Receiver, roots and
        // owned scope are untouched): put it back instead of starting a lane.
        if let Some(old) = self.retained.remove(session_id) {
            if let Some(dsh) = self.live.insert(session_id.to_string(), old) {
                if let Some(backend) = dsh.backend { let _ = backend.shutdown(); }
            }
            return saved.map(|()| true);
        }
        // Re-attach the same native thread: a Codex lane resumed by the origin
        // id, never a new conversation and never a dsh address.
        self.drop_backend(session_id);
        if let Err(error) = self.ensure_backend(session_id) {
            self.log_error("switch rollback attach", &error);
            return Err(error);
        }
        saved.map(|()| true)
    }

    fn finish_direct_turn(&mut self,session_id:&str,status:String,detail:String)->bool {
        let source=if status=="unknown" {crate::model::OutcomeSource::TransportFailure}else{crate::model::OutcomeSource::AdapterRejection};
        self.finish_direct_turn_observed(session_id,status,detail,source,None)
    }
    fn finish_direct_turn_observed(&mut self, session_id: &str, status: String, detail: String, source:crate::model::OutcomeSource, native_turn_id:Option<String>) -> bool {
        let e1_home = self.home.clone();
        let session_provider = self.state.session(session_id).map(|session| session.provider.clone()).unwrap_or_default();
        let native_session = self.state.session(session_id).and_then(|session| session.native_session_id.clone()).unwrap_or_default();
        let Some(live) = self.live.get_mut(session_id) else {
            return false;
        };
        let attempt = live
            .turn
            .attempt_id
            .clone()
            .or_else(|| live.turn.pending_attempt.clone())
            .or_else(|| live.queued.as_ref().map(|q| q.attempt_id.clone()));
        let confirmed = live.turn.confirmed;
        let binding_provider = live.binding_provider.clone();
        let binding_native = live.binding_native.clone();
        let connection_epoch = live.connection_epoch;
        let dsh_terminal = source == crate::model::OutcomeSource::NativeTerminal
            && session_provider == "dsh"
            && binding_provider == "dsh"
            && !binding_native.is_empty()
            && binding_native == native_session;
        let proved_terminal = source == crate::model::OutcomeSource::NativeTerminal && (confirmed || dsh_terminal);
        let status = if !proved_terminal && matches!(status.as_str(), "completed" | "done" | "end_turn") { "unknown".into() } else { status };
        let uncertain = status == "unknown" && source != crate::model::OutcomeSource::NativeTerminal;
        live.last_attempt = attempt.clone();
        live.turn.last_status = status.clone();
        live.turn.last_detail = detail.clone();
        if matches!(status.as_str(), "completed" | "done" | "end_turn" | "cancelled" | "interrupted") { live.diagnostic = None; }
        let outcome = TurnOutcome {
            status: status.clone(),
            detail: detail.clone(),
            assistant_text: live.turn.assistant.clone(),
            tool_calls: live.turn.tools.clone(),
            context_used: live.context_used,
            context_size: live.context_size,
            duration_ms: live
                .turn
                .started_at
                .map(|t| t.elapsed().as_millis() as u64)
                .unwrap_or(0),
            turn_id: attempt.clone().unwrap_or_default(),
            turn_id_source: if confirmed { "native".into() } else { "none".into() },
        };
        let ctx = if uncertain { live.turn.ctx.clone() } else { live.turn.ctx.take() };
        if let Some(ctx) = &ctx {
            if !uncertain && !live.turn.native_command { live.memory.after_turn(ctx, &outcome); }
        }
        let notices = live.memory.take_notices();
        if !uncertain {
            live.turn.pending_attempt = None;
            live.turn.attempt_id = None;
            live.turn.confirmed = false;
            live.turn.assistant.clear();
            live.turn.codex_hook_failures.clear();
            live.turn.tools.clear();
            live.turn.started_at = None;
            live.queued = None;
            live.permissions.clear();
            live.permission_replies.clear();
        }
        let ok = matches!(status.as_str(), "completed" | "done" | "end_turn");
        let cancelled = matches!(status.as_str(), "cancelled" | "interrupted");
        let turn_status = if ok {
            "Готово".to_string()
        } else if cancelled {
            "Ход остановлен".to_string()
        } else {
            format!("Ход не завершён: {status} {}", short_chars(&detail, 160))
        };
        live.phase=live.idle_phase().into();
        live.status = turn_status.clone();
        if status=="unknown" && source!=crate::model::OutcomeSource::NativeTerminal {
            live.cleanup_pending=true; live.cleanup_attempt=attempt.clone(); live.phase="cleanup_pending".into();
            live.cleanup_requested=attempt.as_ref().is_some_and(|a|live.backend.as_ref().is_some_and(|b|b.send(NativeCommand::Retire{attempt_id:a.clone()})));
        } else if !live.scope_retained() {live.scope_expanded=false;}
        let original = ctx.as_ref().map(|ctx| ctx.user_text.clone());
        let exact_thread = attempt.as_ref().and_then(|attempt| {
            self.state.session(session_id)
                .and_then(|session| session.last_sent.as_ref())
                .filter(|sent| &sent.attempt_id == attempt && !sent.native_thread_id.is_empty())
                .map(|sent| sent.native_thread_id.clone())
        });
        let observed=crate::model::ObservedOutcome{attempt_id:attempt.clone().unwrap_or_default(),state:normalized_terminal(&status).into(),source,observed_at:now_ms(),connection_epoch:Some(live.connection_epoch),native_session_id:exact_thread.or_else(||ctx.as_ref().and_then(|ctx|ctx.native_session_id.clone())).or_else(||self.state.session(session_id).and_then(|s|s.native_session_id.clone())),native_turn_id,cause:safe_cause(live)};
        crate::handoff::e1_observe(
            &e1_home,
            "terminal",
            serde_json::json!({
                "attempt_id": observed.attempt_id.clone(),
                "state": observed.state.clone(),
                "native_turn_id": observed.native_turn_id.clone(),
                "connection_epoch": observed.connection_epoch,
                "status": status,
            }),
        );
        if attempt.as_deref().unwrap_or("").starts_with("return-") {
            let attempt_id = attempt.clone().unwrap_or_default();
            let notification_id = attempt_id.trim_start_matches("return-").to_string();
            let thread = observed.native_session_id.clone().unwrap_or_default();
            let turn = observed.native_turn_id.clone().unwrap_or_default();
            let epoch_matches = self.state.works.iter().any(|work| {
                work.return_attempt == attempt_id && work.return_connection_epoch == connection_epoch
            });
            let real_terminal = if session_provider == "dsh" {
                dsh_terminal && epoch_matches && thread == binding_native
            } else {
                confirmed && observed.source == crate::model::OutcomeSource::NativeTerminal && !turn.is_empty()
            };
            let phase = if real_terminal {
                match normalized_terminal(&status) { "completed" => "completed", "cancelled" => "cancelled", "failed" | "refused" | "max_tokens" => "failed", _ => "unknown" }
            } else { "unknown" };
            let note = if phase == "unknown" { detail.clone() } else { outcome.assistant_text.clone() };
            let evidence = self.note_return(&notification_id, phase, &thread, &turn, &note, &session_provider, &attempt_id, connection_epoch);
            if let Some(record) = self.state.works.iter_mut().rev().find(|w| w.return_attempt == attempt_id) {
                let known_terminal = phase != "unknown" && evidence.is_ok();
                match evidence {
                    Ok(id) if !id.is_empty() => record.continuation_id = id,
                    Err(error) => record.last_error = short_chars(&error, 300),
                    _ => {}
                }
                record.delivery_state = if known_terminal { "continued".into() }
                    else if !record.continuation_id.is_empty() { "accepted".into() } else { "unknown".into() };
                record.continuation_state = if known_terminal { phase.into() } else { "unknown".into() };
                record.stage = if known_terminal { "continuation_terminal".into() } else { "unknown".into() };
                record.stage_label = stage_label(&record.stage).into();
                record.terminal_at_ms = Some(now_ms());
                record.terminal_status = if known_terminal { format!("return_{phase}") } else { "return_unknown".into() };
                record.primary_final_text = short_chars(&outcome.assistant_text, 12_000);
                record.needs_human = !known_terminal || phase != "completed";
                record.can_stop = false;
                record.can_revoke = false;
                // The work is terminal, so periodic live-work inspection
                // stops. Fetch the final authoritative receipt once rather
                // than leaving continued_at/terminal facts permanently stale.
                self.pending_inspect = Some(record.work_id.clone());
            }
            self.work_session = None;
        }
        if let Some(target) = self.state.session_mut(session_id) {
            if !uncertain {
                target.in_flight = None;
            }
            target.last_outcome=Some(observed);
            target.recovery_state=if ok {"idle"}else if cancelled {"interrupted"}else{"unknown"}.into();
            target.recovery_basis=target.recovery_basis.saturating_add(1);
            let grok_delivered = session_provider == "grok" && (confirmed || (cancelled
                && target.last_sent.as_ref().is_some_and(|sent| {
                    Some(&sent.attempt_id) == attempt.as_ref() && prompt_stage_rank(&sent.stage) >= prompt_stage_rank("written")
                })));
            if !uncertain && !grok_delivered && (!confirmed || (!ok && !cancelled)) {
                if let Some(text) = original {
                    if let Some(attempt)=&attempt {store::restore_draft(target,attempt,&text);}
                }
            }
            target.draft_restore_guard=None;
            if let Some(attempt) = &attempt {
                if let Some(message) = target.messages.iter_mut().find(|m| m.id == format!("user-{attempt}")) {
                    message.status = if confirmed { "done" } else { "unknown" }.into();
                }
            }
            for message in &mut target.messages {
                if message.status == "streaming" {
                    message.status = if ok { "done" } else { "partial" }.into();
                } else if matches!(message.status.as_str(), "running" | "in_progress" | "pending") {
                    message.status = if cancelled { "cancelled" } else if ok { "done" } else { "unknown" }.into();
                }
            }
            target.updated_at = now_ms();
        }
        for notice in notices {
            self.notice(notice);
        }
        if !ok && !cancelled {
            self.push_system(session_id, "notice", &turn_status);
        }
        self.status_line = turn_status;
        self.dirty = true;
        let _ = self.save_state();
        true
    }

    fn poll_bridge(&mut self) -> bool {
        let mut events = Vec::new();
        for _ in 0..32 {
            match self.bridge.rx.try_recv() {
                Ok(event) => events.push(event),
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
            }
        }
        let mut changed = false;
        for event in events {
            match event {
                BridgeEvent::Finished { work_id, outcome } => {
                    self.finish_work(&work_id, outcome);
                    changed = true;
                }
                BridgeEvent::Revoked { work_id, adopted, message } => {
                    if let Some(record) = self.state.work_mut(&work_id) {
                        if adopted {
                            record.revoke_adopted_at_ms = Some(now_ms());
                            record.stage = "revoke_adopted".into();
                            record.stage_label = "права отозваны".into();
                            record.terminal_at_ms = Some(now_ms());
                            record.terminal_status = "revoked".into();
                        }
                        record.facts.push(fact(
                            "Revoke adoption",
                            if adopted { "owner applied revoke" } else { "not adopted" },
                            if adopted { "known" } else { "unknown" },
                            "control owner",
                            &format!("{work_id}/revoke"),
                            "host_observed",
                        ));
                        record.last_error = short_chars(&message, 300);
                    }
                    changed = true;
                }
                BridgeEvent::IssueFailed { code, message, .. } => {
                    self.status_line = format!("control issue failed: {code}: {}", short_chars(&message, 300));
                }
                BridgeEvent::RunFailed { work_id, code, message } => {
                    let mut session_id = None;
                    if let Some(record) = self.state.work_mut(&work_id) {
                        record.stage = "failed".into();
                        record.stage_label = "native запуск отклонён".into();
                        record.terminal_at_ms = Some(now_ms());
                        record.terminal_status = code;
                        record.last_error = short_chars(&message, 400);
                        record.can_stop = false;
                        record.needs_human = true;
                        session_id = Some(record.session_id.clone());
                    }
                    if let Some(id) = session_id {
                        if let Some(session) = self.state.session_mut(&id) { session.in_flight = None; }
                    }
                    self.work_stop = None;
                    self.work_session = None;
                    changed = true;
                    self.dirty = true;
                }
                BridgeEvent::Fatal { message } => {
                    self.log_error("control bridge", &message);
                }
                BridgeEvent::Ready | BridgeEvent::Issued { .. } => {}
            }
        }
        changed
    }

    fn finish_work(&mut self, work_id: &str, outcome: fractal_control::model::RunOutcome) {
        let _ = self.refresh_work_from_control(work_id);
        let direct = outcome.direct_outcome;
        let final_text = outcome.primary_final_text.clone().unwrap_or_default();
        let terminal_at = now_ms();
        let session_id;
        {
            let Some(record) = self.state.work_mut(work_id) else { return };
            session_id = record.session_id.clone();
            record.updated_at_ms = terminal_at;
            let park_return = record.mode == MODE_ADDRESSED_RETURN_V1
                && outcome.notification_state.as_deref() == Some("pending")
                && outcome.result_id.is_some()
                && record.revoke_adopted_at_ms.is_none();
            record.terminal_at_ms = if park_return { None } else { Some(terminal_at) };
            record.primary_final_text = short_chars(&final_text, 12_000);
            record.binding_id = outcome.binding_id.clone().unwrap_or_default();
            if let Some(incoming) = outcome.thread_id.clone().filter(|thread| !thread.is_empty()) {
                let keep_origin = record.mode == MODE_ADDRESSED_RETURN_V1
                    && !record.native_thread_id.is_empty()
                    && record.native_thread_id != incoming;
                if !keep_origin {
                    record.native_thread_id = incoming;
                }
            }
            record.assignment_id = outcome.assignment_id.clone().unwrap_or_default();
            record.attempt_id = outcome.attempt_id.clone().unwrap_or_default();
            record.result_id = outcome.result_id.clone().unwrap_or_default();
            record.notification_id = outcome.notification_id.clone().unwrap_or_default();
            record.continuation_id = outcome.continuation_id.clone().unwrap_or_default();
            record.delivery_state = outcome.notification_state.clone().unwrap_or_else(|| "unknown".into());
            record.continuation_state = outcome.continuation_state.clone().unwrap_or_else(|| "unknown".into());
            record.proof_path = outcome.proof_path.clone().unwrap_or_default();
            if let Some(fatal) = outcome.diagnostics.iter().rev().find(|line| line.starts_with("fatal:")) {
                record.last_error = short_chars(fatal, 400);
            }
            record.can_stop = false;
            record.can_revoke = false;
            record.direct_outcome = direct;
            if direct {
                record.stage = "direct_outcome".into();
                record.stage_label = "прямой ответ primary".into();
                record.terminal_status = "direct_outcome".into();
                record.result_status = "not_assessed".into();
                record.needs_human = final_text.trim().is_empty();
            } else if record.revoke_adopted_at_ms.is_some() {
                record.stage = "revoke_adopted".into();
                record.stage_label = "права отозваны".into();
                record.terminal_status = "revoked".into();
                record.needs_human = false;
            } else if outcome.continuation_state.as_deref() == Some("completed")
                && !matches!(outcome.result_status.as_deref(), Some("partial" | "failed" | "stale_revoked" | "stale_revision")) {
                record.stage = "continuation_terminal".into();
                record.stage_label = "продолжение завершено".into();
                record.terminal_status = "continuation_terminal".into();
                record.needs_human = false;
            } else if outcome.result_id.is_some() {
                let delivery = record.delivery_state.clone();
                let result_failed = matches!(outcome.result_status.as_deref(), Some("failed" | "partial" | "stale_revoked" | "stale_revision"));
                let continuation_ended = matches!(outcome.continuation_state.as_deref(), Some("completed" | "failed" | "cancelled" | "interrupted" | "unknown"));
                record.stage = classified_work_stage(false, outcome.result_status.as_deref(), outcome.continuation_state.as_deref(), continuation_ended, &delivery, false)
                    .unwrap_or("result_ready").into();
                record.stage_label = stage_label(&record.stage).into();
                record.terminal_status = if result_failed { "result_failed".into() } else { "result_terminal".into() };
                record.result_status = outcome.result_status.clone().unwrap_or_else(|| "reported".into());
                record.needs_human = result_failed || outcome.continuation_state.as_deref() != Some("completed");
            } else {
                record.stage = "unknown".into();
                record.stage_label = "исход неизвестен".into();
                record.terminal_status = "unknown".into();
                record.result_status = "unknown".into();
                record.needs_human = true;
            }
            record.facts.push(fact(
                "Итог",
                &format!(
                    "direct={} result={:?} notification={:?} continuation={:?}",
                    direct, outcome.result_status, outcome.notification_state, outcome.continuation_state
                ),
                if direct { "reported" } else { "known" },
                "control native evidence",
                &format!("{work_id}/terminal"),
                "host_observed",
            ));
            if park_return {
                record.stage = "return_deferred".into();
                record.stage_label = stage_label("return_deferred").into();
                record.terminal_status.clear();
                record.terminal_at_ms = None;
                record.can_stop = true;
                record.can_revoke = true;
                record.needs_human = false;
            }
        }
        let park_return = self.state.work(work_id).is_some_and(|r| {
            r.mode == MODE_ADDRESSED_RETURN_V1 && r.terminal_at_ms.is_none() && r.delivery_state == "pending"
        });
        if park_return {
            let replacement_waiting = self.state.work(work_id).is_some_and(|record| record.replacement_confirmed);
            let notice = if replacement_waiting {
                "Результат поручения записан. Возврат уйдёт подтверждённому свободному dsh этой же работы, когда ход свободен."
            } else {
                "Результат поручения записан. Возврат уйдёт в этот Codex thread, когда ход свободен."
            };
            if let Some(target) = self.state.session_mut(&session_id) {
                target.messages.push(ChatMessage::new("notice", "СИСТЕМА", notice));
            }
            self.work_stop = None;
            self.status_line = format!("Addressed work {work_id} is waiting for the same primary");
            self.dirty = true;
            let _ = self.save_state();
            return;
        }
        if let Some(target) = self.state.session_mut(&session_id) {
            target.in_flight = None;
            target.updated_at = terminal_at;
            if !final_text.trim().is_empty() {
                let mut message = ChatMessage::new("assistant", "CODEX", &final_text);
                message.meta = if direct { "direct_outcome" } else { "delegated_continuation" }.into();
                target.messages.push(message);
            } else {
                target.messages.push(ChatMessage::new(
                    "notice",
                    "СИСТЕМА",
                    "Coordinated run завершился без сохраняемого final text; исход и факты доступны для inspect, usefulness не подтверждена.",
                ));
            }
        }
        self.work_stop = None;
        self.work_session = None;
        self.notice(format!("Coordinated work {work_id} reached terminal projection"));
        self.status_line = format!("Coordinated work {work_id}: terminal");
        self.dirty = true;
        let _ = self.save_state();
    }

    fn poll_work(&mut self) -> bool {
        let mut changed = false;
        for _ in 0..4 {
            let Ok((id, result)) = self.observer.rx.try_recv() else { break };
            match result {
                Ok(view) => changed |= self.apply_control_view(&id, &view),
                Err(error) => {
                    if let Some(record) = self.state.work_mut(&id) {
                        if record.last_error.is_empty() || record.last_error.starts_with("control observer unavailable:") {
                            record.last_error = short_chars(&format!("control observer unavailable: {error}"), 300);
                        }
                    }
                }
            }
        }
        if let Some(id) = self.pending_inspect.clone() {
            if self.observer.request(&id) { self.pending_inspect = None; }
        }
        let Some(work) = self.state.live_work().cloned() else { return changed };
        if self.last_work_poll.elapsed() < WORK_POLL_INTERVAL {
            return changed;
        }
        self.last_work_poll = Instant::now();
        self.pending_inspect = Some(work.work_id);
        changed
    }

    /// Integration hook for the Codex→dsh switch. Call it on the host thread
    /// only after the replacement dsh is actually attached and authorized on
    /// the same logical parent. This does not start dsh, open a window, rewrite
    /// the origin, grant or revision, or authorize `work.read` of a previously
    /// stored result. The same binding is a no-op. A different thread, another
    /// session, a busy primary, a stale grant or revision, or a live binding
    /// that is not this free dsh thread is refused and does not send. The
    /// pending result is delivered later by the existing return drive, once,
    /// and revalidated at send. Loss of the live binding before send, and an
    /// unknown send, do not create a second effect. After the supported switch
    /// `Session.provider` is `dsh` and the Codex thread stays on `switch_origin`.
    /// A dsh id that only repeats the Codex string is not this binding.
    pub fn confirm_addressed_replacement(
        &mut self,
        confirmation: crate::model::ConfirmedAddressedReplacement,
    ) -> Result<(), String> {
        let Some(work) = self.state.work(&confirmation.work_id).cloned() else {
            return Err("replacement work was not found".into());
        };
        if work.mode != MODE_ADDRESSED_RETURN_V1
            || work.session_id != confirmation.logical_session_id
            || work.native_thread_id.is_empty()
            || work.native_thread_id != confirmation.origin_thread_id
            || work.revision != confirmation.revision
            || work.grant_id.is_empty()
            || work.grant_id != confirmation.grant_id
        {
            return Err("replacement does not match the frozen origin, grant and revision".into());
        }
        if confirmation.replacement_provider != "dsh"
            || confirmation.replacement_thread_id.trim().is_empty()
            || confirmation.replacement_thread_id == confirmation.origin_thread_id
        {
            return Err("replacement thread must be a different free dsh binding".into());
        }
        let origin_matches = self.state.session(&confirmation.logical_session_id).is_some_and(|session| {
            session.provider == "dsh" && session.switch_origin.as_ref().is_some_and(|origin| {
                origin.provider == "codex" && origin.native_session_id.as_deref() == Some(confirmation.origin_thread_id.as_str())
            })
        });
        if !origin_matches {
            return Err("replacement does not match the confirmed dsh session and Codex origin".into());
        }
        let same = work.replacement_confirmed
            && work.replacement_thread_id == confirmation.replacement_thread_id
            && work.replacement_grant_id == confirmation.grant_id
            && work.replacement_revision == confirmation.revision;
        if same {
            return self.replacement_binding_ready(&confirmation.logical_session_id, &confirmation.replacement_thread_id)
                .map(|_| ())
                .map_err(|_| "confirmed replacement is no longer the free dsh binding; no second effect".into());
        }
        if work.replacement_confirmed {
            return Err("a different replacement is already confirmed".into());
        }
        let left_pending = !work.return_attempt.is_empty()
            || matches!(work.delivery_state.as_str(), "sending" | "unknown" | "accepted" | "observed" | "continued");
        if left_pending {
            return Err("return already left the pending state".into());
        }
        self.replacement_binding_ready(&confirmation.logical_session_id, &confirmation.replacement_thread_id)?;
        let (tx, rx) = std::sync::mpsc::channel();
        self.bridge.tx.send(BridgeCommand::ConfirmAddressedReplacement { confirmation: confirmation.clone(), reply: tx })
            .map_err(|_| "control bridge is not live".to_string())?;
        rx.recv_timeout(Duration::from_secs(5))
            .map_err(|_| "replacement confirmation timed out".to_string())?
            .map_err(|error| error)?;
        if let Some(record) = self.state.work_mut(&confirmation.work_id) {
            record.replacement_thread_id = confirmation.replacement_thread_id.clone();
            record.replacement_provider = confirmation.replacement_provider.clone();
            record.replacement_grant_id = confirmation.grant_id.clone();
            record.replacement_revision = confirmation.revision;
            record.replacement_confirmed = true;
            self.dirty = true;
        }
        if let Err(error) = self.save_state() {
            if let Some(record) = self.state.work_mut(&confirmation.work_id) {
                record.replacement_thread_id.clear();
                record.replacement_provider.clear();
                record.replacement_grant_id.clear();
                record.replacement_revision = 0;
                record.replacement_confirmed = false;
            }
            return Err(error);
        }
        Ok(())
    }

    /// Separate authorization to read one previously stored result on the
    /// current live binding. The switch hook does not grant this. The live
    /// thread is taken from the binding, and the result text is not copied
    /// into the session.
    pub fn authorize_stored_result_read(&mut self, work_id: &str, logical_session_id: &str) -> Result<crate::model::ResultRef, String> {
        let Some(work) = self.state.work(work_id).cloned() else {
            return Err("stored result work was not found".into());
        };
        if work.mode != MODE_ADDRESSED_RETURN_V1 || work.session_id != logical_session_id || work.grant_id.is_empty() {
            return Err("prior_result_unauthorized".into());
        }
        let live_provider = self.state.session(logical_session_id).map(|session| session.provider.clone()).unwrap_or_default();
        let live_thread = self.replacement_binding_ready(logical_session_id, "").or_else(|_| {
            let session = self.state.session(logical_session_id).ok_or_else(|| "not_attached".to_string())?;
            let live = self.live.get(logical_session_id).ok_or_else(|| "not_attached".to_string())?;
            let thread = session.native_session_id.clone().unwrap_or_default();
            if thread.is_empty() || !live.connected || live.binding_native != thread || live.binding_provider != session.provider || session.in_flight.is_some() || live.busy() {
                return Err("not_attached".to_string());
            }
            if session.provider == "dsh" && session.switch_origin.as_ref().is_some_and(|origin| origin.native_session_id.as_deref() == Some(thread.as_str())) {
                return Err("not_attached".to_string());
            }
            Ok(thread)
        })?;
        let (tx, rx) = std::sync::mpsc::channel();
        self.bridge.tx.send(BridgeCommand::AuthorizeStoredRead {
            work_id: work_id.to_string(),
            logical_session_id: logical_session_id.to_string(),
            live_thread: live_thread.clone(),
            live_provider: live_provider.clone(),
            reply: tx,
        }).map_err(|_| "control bridge is not live".to_string())?;
        let reference = rx.recv_timeout(Duration::from_secs(5))
            .map_err(|_| "stored result authorization timed out".to_string())??;
        if !work.result_id.is_empty() && reference.id != work.result_id {
            return Err("not_recipient".into());
        }
        if let Some(record) = self.state.work_mut(work_id) {
            record.prior_result_read_thread = live_thread;
            record.prior_result_read_provider = live_provider;
            record.prior_result_read_grant = record.grant_id.clone();
            record.prior_result_read_revision = record.revision;
            self.dirty = true;
        }
        let _ = self.save_state();
        Ok(reference)
    }

    fn replacement_binding_ready(&self, session_id: &str, replacement: &str) -> Result<String, String> {
        let session = self.state.session(session_id).ok_or_else(|| "replacement session was not found".to_string())?;
        let live = self.live.get(session_id).ok_or_else(|| "replacement binding is not live".to_string())?;
        let thread = session.native_session_id.clone().unwrap_or_default();
        let required = if replacement.is_empty() { thread.as_str() } else { replacement };
        let origin_ok = session.provider == "dsh" && session.switch_origin.as_ref().is_some_and(|origin| {
            origin.provider == "codex" && origin.native_session_id.as_deref().is_some_and(|id| id != required)
        });
        let scope_ok = session.dsh_permission.is_some() || live.scope_confirmed;
        if !origin_ok
            || !scope_ok
            || thread != required
            || session.in_flight.is_some()
            || !live.connected
            || live.backend.is_none()
            || live.binding_provider != "dsh"
            || live.binding_native != required
            || live.busy()
        {
            return Err("replacement dsh is not the free current binding".into());
        }
        Ok(thread)
    }

    fn note_return(
        &mut self,
        notification_id: &str,
        phase: &str,
        thread_id: &str,
        turn_id: &str,
        detail: &str,
        provider: &str,
        attempt_id: &str,
        connection_epoch: u64,
    ) -> Result<String, String> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.bridge.tx.send(BridgeCommand::NoteReturn {
            notification_id: notification_id.to_string(),
            phase: phase.to_string(),
            thread_id: thread_id.to_string(),
            turn_id: turn_id.to_string(),
            detail: short_chars(detail, 4000),
            provider: provider.to_string(),
            attempt_id: attempt_id.to_string(),
            connection_epoch,
            reply: tx,
        }).map_err(|_| "control bridge is not live".to_string())?;
        rx.recv_timeout(Duration::from_secs(5)).map_err(|_| "control return note timed out".to_string())?
    }

    fn attach_return_session(&mut self, session_id: &str, native_id: &str) {
        if native_id.is_empty() { return; }
        let Some(session) = self.state.session(session_id) else { return; };
        if session.provider != "dsh" { return; }
        let origin = session.switch_origin.as_ref().and_then(|origin| origin.native_session_id.clone()).unwrap_or_default();
        if native_id == origin.as_str() { return; }
        let epoch = self.live.get(session_id).map(|live| live.connection_epoch).unwrap_or(0);
        if epoch == 0 { return; }
        let Some(work) = self.state.works.iter().rev().find(|work| {
            work.session_id == session_id
                && work.delivery_state == "sending"
                && work.return_connection_epoch == epoch
                && work.return_attempt.starts_with("return-")
        }).cloned() else { return; };
        let (tx, rx) = std::sync::mpsc::channel();
        if self.bridge.tx.send(BridgeCommand::AttachReturnRecipient {
            notification_id: work.return_attempt.trim_start_matches("return-").to_string(),
            thread_id: native_id.to_string(),
            provider: "dsh".into(),
            attempt_id: work.return_attempt,
            connection_epoch: epoch,
            reply: tx,
        }).is_err() { return; }
        let _ = rx.recv_timeout(Duration::from_secs(5));
    }

    fn prepared_first_return(&self, work: &WorkRecord, session: &crate::model::Session) -> bool {
        session.provider == "dsh"
            && session.native_session_id.as_deref().unwrap_or("").is_empty()
            && !work.replacement_confirmed
            && !work.native_thread_id.is_empty()
            && session.switch_origin.as_ref().is_some_and(|origin| {
                origin.provider == "codex" && origin.native_session_id.as_deref() == Some(work.native_thread_id.as_str())
            })
    }

    fn refuse_first_return(&mut self, work_id: &str, session_id: &str, cause: &str) -> bool {
        let detail = match self.rollback_prepared_switch(session_id) {
            Ok(true) => format!("{cause}. Исходная привязка Codex восстановлена."),
            Ok(false) => cause.to_string(),
            Err(why) => format!("{cause}. Восстановление исходной привязки: {why}"),
        };
        if let Some(record) = self.state.work_mut(work_id) { record.last_error = short_chars(&detail, 600); }
        self.dirty = true;
        if let Err(why) = self.save_state() { self.log_error("first return refusal", &why); }
        true
    }

    /// The child result is the first dsh input. The native id does not exist
    /// yet, so the effect is bound to the logical work, the current grant and
    /// revision, the selected provider, and this backend generation. A refusal
    /// before the process is spawned restores the Codex binding. A write that
    /// might have happened is not sent again.
    fn drive_prepared_return(&mut self, session_id: &str, work_id: &str) -> bool {
        let Some(work) = self.state.work(work_id).cloned() else { return false; };
        let Some(session) = self.state.session(session_id).cloned() else { return false; };
        let idle = session.in_flight.is_none() && !self.live.get(session_id).is_some_and(|live| live.busy());
        if !idle || work.grant_id.is_empty() { return false; }
        let (executable, _) = crate::backend::provider_identity("dsh");
        if executable.is_empty() || !std::path::Path::new(&executable).is_file() {
            return self.refuse_first_return(work_id, session_id, "Исполняемый файл dsh недоступен");
        }
        let needs_backend = self.live.get(session_id).is_none_or(|live| live.backend.is_none() || live.binding_provider != "dsh");
        if needs_backend {
            if let Err(error) = self.ensure_backend(session_id) {
                return self.refuse_first_return(work_id, session_id, &error);
            }
        }
        let ready = self.live.get(session_id).is_some_and(|live| {
            live.binding_provider == "dsh"
                && live.backend.is_some()
                && live.connected
                && live.binding_native.is_empty()
                && live.connection_epoch != 0
        });
        if !ready { return false; }
        let Some(work) = self.state.work(work_id).cloned() else { return false; };
        let Some(session) = self.state.session(session_id).cloned() else { return false; };
        if !self.prepared_first_return(&work, &session) || work.grant_id.is_empty() { return false; }
        let epoch = self.live.get(session_id).map(|live| live.connection_epoch).unwrap_or(0);
        if epoch == 0 || self.live.get(session_id).is_some_and(|live| !live.permissions.is_empty()) { return false; }
        let (tx, rx) = std::sync::mpsc::channel();
        if self.bridge.tx.send(BridgeCommand::CommitReturn {
            work_id: work.work_id.clone(),
            logical_session_id: session_id.to_string(),
            native_thread_id: work.native_thread_id.clone(),
            primary_idle: true,
            pending_permission: false,
            binding_attached: true,
            criteria: work.criteria.clone(),
            replacement_thread: String::new(),
            prepared_first_input: true,
            connection_epoch: epoch,
            reply: tx,
        }).is_err() { return false; }
        let Ok(permit) = rx.recv_timeout(Duration::from_secs(5)) else { return false; };
        let (notification_id, payload) = match permit {
            ReturnPermit::Deliver { notification_id, payload, thread_id } if thread_id.is_empty() => (notification_id, payload),
            ReturnPermit::Deliver { notification_id, thread_id, .. } => {
                let _ = self.note_return(&notification_id, "unknown", &thread_id, "", "first dsh input was given a thread before stdout; no retry", "dsh", &format!("return-{notification_id}"), epoch);
                self.mark_return_unknown(work_id, &format!("return-{notification_id}"));
                return true;
            }
            ReturnPermit::NoRetry(message) | ReturnPermit::Block(message) => {
                if let Some(record) = self.state.work_mut(work_id) {
                    record.stage = "return_deferred".into();
                    record.stage_label = stage_label("return_deferred").into();
                    record.terminal_at_ms = Some(now_ms());
                    record.terminal_status = "return_blocked".into();
                    record.last_error = short_chars(&message, 300);
                    record.needs_human = true;
                    record.can_stop = false;
                }
                self.work_session = None;
                self.dirty = true;
                let _ = self.save_state();
                return true;
            }
            ReturnPermit::Defer(message) => {
                if let Some(record) = self.state.work_mut(work_id) {
                    record.last_error = short_chars(&message, 300);
                }
                return false;
            }
        };
        let attempt = format!("return-{notification_id}");
        if let Some(record) = self.state.work_mut(work_id) {
            record.return_attempt = attempt.clone();
            record.return_connection_epoch = epoch;
            record.replacement_provider = "dsh".into();
            record.delivery_state = "sending".into();
            record.stage = "return_sending".into();
            record.stage_label = stage_label("return_sending").into();
            record.notification_id = notification_id.clone();
            record.updated_at_ms = now_ms();
        }
        let still = self.live.get(session_id).is_some_and(|live| live.connection_epoch == epoch && live.binding_provider == "dsh" && live.binding_native.is_empty())
            && self.state.session(session_id).is_some_and(|current| current.provider == "dsh" && current.native_session_id.as_deref().unwrap_or("").is_empty());
        if !still {
            let _ = self.note_return(&notification_id, "unknown", "", "", "binding changed before the first dsh input; no retry", "dsh", &attempt, epoch);
            self.mark_return_unknown(work_id, &attempt);
            return true;
        }
        // A child result may open the new native session before the first
        // human input. Its authorized delivery and the tab's own handoff
        // remain distinct. The composer draft is never part of either.
        let context = Self::first_dsh_context(self.state.session(session_id));
        let text = if context.is_empty() { payload.clone() } else { format!("{context}\n\n{payload}") };
        let sent = self.live.get(session_id).and_then(|live| live.backend.as_ref()).is_some_and(|backend| backend.send(NativeCommand::Prompt {
            attempt_id: attempt.clone(),
            text,
            model: String::new(),
            effort: String::new(),
            expected_mode: String::new(),
        }));
        if !sent {
            let _ = self.note_return(&notification_id, "unknown", "", "", "return prompt was not queued; no retry", "dsh", &attempt, epoch);
            self.mark_return_unknown(work_id, &attempt);
            return true;
        }
        if let Some(live) = self.live.get_mut(session_id) {
            live.diagnostic = None;
            live.turn.attempt_id = Some(attempt.clone());
            live.turn.pending_attempt = Some(attempt.clone());
            live.turn.native_command = true;
            live.turn.confirmed = false;
            live.turn.started_at = Some(Instant::now());
        }
        if let Some(target) = self.state.session_mut(session_id) {
            target.in_flight = Some(attempt.clone());
            let mut message = ChatMessage::new("notice", "ВОЗВРАТ", &short_chars(&payload, 4000));
            message.meta = "delegated_result".into();
            message.id = format!("user-{attempt}");
            target.messages.push(message);
        }
        self.dirty = true;
        let _ = self.save_state();
        true
    }

    fn mark_return_unknown(&mut self, work_id: &str, attempt: &str) {
        if let Some(record) = self.state.work_mut(work_id) {
            record.return_attempt = attempt.to_string();
            record.delivery_state = "unknown".into();
            record.stage = "unknown".into();
            record.stage_label = stage_label("unknown").into();
            record.terminal_at_ms = Some(now_ms());
            record.terminal_status = "return_not_retried".into();
            record.can_stop = false;
        }
        self.work_session = None;
        self.dirty = true;
        let _ = self.save_state();
    }

    fn drive_addressed_return(&mut self) -> bool {
        if self.work_stop.is_some() { return false; }
        let Some(work) = self.state.live_work().cloned() else { return false; };
        if work.mode != MODE_ADDRESSED_RETURN_V1 || work.terminal_at_ms.is_some() { return false; }
        if work.delivery_state != "pending" || !work.return_attempt.is_empty() { return false; }
        if work.stage == "stop-requested" || work.revoke_requested_at_ms.is_some() { return false; }
        let session_id = work.session_id.clone();
        let Some(session) = self.state.session(&session_id).cloned() else { return false; };
        if self.prepared_first_return(&work, &session) {
            return self.drive_prepared_return(&session_id, &work.work_id);
        }
        let switched = session.provider == "dsh"
            && session.switch_origin.as_ref().is_some_and(|origin| {
                origin.provider == "codex" && origin.native_session_id.as_deref() == Some(work.native_thread_id.as_str())
            })
            && session.native_session_id.as_ref().is_some_and(|id| !id.is_empty());
        let idle_for_switch = session.in_flight.is_none() && !self.live.get(&session_id).is_some_and(|live| live.busy());
        if switched && !idle_for_switch {
            return false;
        }
        if switched && !work.replacement_confirmed {
            let thread = session.native_session_id.clone().unwrap_or_default();
            let ready = thread != work.native_thread_id && self.live.get(&session_id).is_some_and(|live| {
                live.connected && live.backend.is_some() && live.binding_provider == "dsh" && live.binding_native == thread
                    && (session.dsh_permission.is_some() || live.scope_confirmed)
            });
            if ready {
                let confirmation = crate::model::ConfirmedAddressedReplacement {
                    work_id: work.work_id.clone(),
                    logical_session_id: session_id.clone(),
                    origin_thread_id: work.native_thread_id.clone(),
                    replacement_thread_id: thread,
                    replacement_provider: "dsh".into(),
                    grant_id: work.grant_id.clone(),
                    revision: work.revision,
                };
                if self.confirm_addressed_replacement(confirmation).is_err() {
                    return false;
                }
            } else if self.live.get(&session_id).is_some_and(|live| {
                live.binding_provider == "dsh" && live.binding_native == thread && thread != work.native_thread_id
            }) {
                return false;
            }
        }
        let Some(work) = self.state.live_work().cloned() else { return false; };
        let Some(session) = self.state.session(&session_id).cloned() else { return false; };
        let live_thread = session.native_session_id.clone().unwrap_or_default();
        let dsh_attached = self.live.get(&session_id).is_some_and(|live| {
            live.connected && live.backend.is_some() && live.binding_provider == "dsh" && live.binding_native == live_thread
        });
        let replacement = replacement_thread_if_current(&work, &live_thread, dsh_attached);
        let attached = self.live.get(&session_id).is_some_and(|live| {
            live.connected && live.backend.is_some() && !live.binding_native.is_empty() && live.binding_native == live_thread
        });
        if !attached {
            if self.live.get(&session_id).is_none_or(|live| live.backend.is_none()) && session.recovery_state != "unknown" {
                let _ = self.ensure_backend(&session_id);
            }
            return false;
        }
        let idle = session.in_flight.is_none() && !self.live.get(&session_id).is_some_and(|live| live.busy());
        let permission = self.live.get(&session_id).is_some_and(|live| !live.permissions.is_empty());
        let (action, reason) = fractal_control::route::admit_return(&fractal_control::route::ReturnQuery {
            notification_state: work.delivery_state.clone(),
            target_session: session_id.clone(),
            target_thread: work.native_thread_id.clone(),
            live_session: session_id.clone(),
            live_thread: live_thread.clone(),
            viewer_session: self.state.active_session.clone().unwrap_or_default(),
            binding_attached: true,
            primary_idle: idle,
            pending_permission: permission,
            work_revoked: false,
            revision_open: true,
            notification_revision: work.revision,
            current_revision: work.revision,
            continuation_right: true,
            host_authority: true,
            authorized_replacement_thread: replacement.clone(),
            live_provider: session.provider.clone(),
            prepared_first_input: false,
        });
        if action == fractal_control::route::ReturnAction::Block {
            if let Some(record) = self.state.work_mut(&work.work_id) {
                record.stage = "return_deferred".into();
                record.stage_label = stage_label("return_deferred").into();
                record.terminal_at_ms = Some(now_ms());
                record.terminal_status = "return_blocked".into();
                record.last_error = short_chars(&reason, 300);
                record.needs_human = true;
                record.can_stop = false;
            }
            self.work_session = None;
            self.dirty = true;
            let _ = self.save_state();
            return true;
        }
        if action != fractal_control::route::ReturnAction::Deliver { return false; }
        let model = if session.provider == "dsh" {
            session.model.clone()
        } else if !session.model.is_empty() {
            session.model.clone()
        } else {
            self.live.get(&session_id).map(|live| live.effective_model.clone()).unwrap_or_default()
        };
        if model.is_empty() && session.provider != "dsh" { return false; }
        let (tx, rx) = std::sync::mpsc::channel();
        if self.bridge.tx.send(BridgeCommand::CommitReturn {
            work_id: work.work_id.clone(),
            logical_session_id: session_id.clone(),
            native_thread_id: work.native_thread_id.clone(),
            primary_idle: idle,
            pending_permission: permission,
            binding_attached: true,
            criteria: work.criteria.clone(),
            replacement_thread: replacement.clone(),
            prepared_first_input: false,
            connection_epoch: self.live.get(&session_id).map(|live| live.connection_epoch).unwrap_or(0),
            reply: tx,
        }).is_err() { return false; }
        let Ok(permit) = rx.recv_timeout(Duration::from_secs(5)) else { return false; };
        let (notification_id, payload, thread_id) = match permit {
            ReturnPermit::Deliver { notification_id, payload, thread_id } => (notification_id, payload, thread_id),
            ReturnPermit::NoRetry(message) => {
                if let Some(record) = self.state.work_mut(&work.work_id) {
                    record.delivery_state = "unknown".into();
                    record.stage = "unknown".into();
                    record.stage_label = stage_label("unknown").into();
                    record.terminal_at_ms = Some(now_ms());
                    record.terminal_status = "return_not_retried".into();
                    record.last_error = short_chars(&message, 300);
                    record.can_stop = false;
                }
                self.work_session = None;
                self.dirty = true;
                let _ = self.save_state();
                return true;
            }
            ReturnPermit::Defer(message) => {
                if let Some(record) = self.state.work_mut(&work.work_id) {
                    record.last_error = short_chars(&message, 300);
                }
                return false;
            }
            ReturnPermit::Block(message) => {
                if let Some(record) = self.state.work_mut(&work.work_id) {
                    record.stage = "return_deferred".into();
                    record.stage_label = stage_label("return_deferred").into();
                    record.terminal_at_ms = Some(now_ms());
                    record.terminal_status = "return_blocked".into();
                    record.last_error = short_chars(&message, 300);
                    record.can_stop = false;
                    record.needs_human = true;
                }
                self.work_session = None;
                self.dirty = true;
                let _ = self.save_state();
                return true;
            }
        };
        let observed = self.state.session(&session_id).and_then(|session| session.native_session_id.clone()).unwrap_or_default();
        let still_dsh = self.live.get(&session_id).is_some_and(|live| {
            live.connected && live.backend.is_some() && live.binding_provider == "dsh" && live.binding_native == observed
        });
        let expected = replacement_thread_if_current(&work, &observed, still_dsh);
        let target = if expected.is_empty() { work.native_thread_id.clone() } else { expected };
        if observed != thread_id || target != thread_id {
            let _ = self.note_return(&notification_id, "unknown", &thread_id, "", "thread changed before send; no fresh thread", &session.provider, "", 0);
            if let Some(record) = self.state.work_mut(&work.work_id) {
                record.delivery_state = "unknown".into();
                record.stage = "unknown".into();
                record.terminal_at_ms = Some(now_ms());
                record.terminal_status = "unknown_after_thread_change".into();
                record.return_attempt = format!("return-{notification_id}");
            }
            self.work_session = None;
            self.dirty = true;
            let _ = self.save_state();
            return true;
        }
        let attempt = format!("return-{notification_id}");
        let sent = self.live.get(&session_id).and_then(|live| live.backend.as_ref()).is_some_and(|backend| backend.send(NativeCommand::Prompt {
            attempt_id: attempt.clone(),
            text: payload.clone(),
            model,
            effort: session.effort.clone(),
            expected_mode: String::new(),
        }));
        if !sent {
            let _ = self.note_return(&notification_id, "unknown", &thread_id, "", "return prompt was not queued; no retry", &session.provider, "", 0);
            if let Some(record) = self.state.work_mut(&work.work_id) {
                record.delivery_state = "unknown".into();
                record.stage = "unknown".into();
                record.terminal_at_ms = Some(now_ms());
                record.terminal_status = "return_not_queued".into();
                record.return_attempt = attempt;
            }
            self.work_session = None;
            self.dirty = true;
            let _ = self.save_state();
            return true;
        }
        if let Some(live) = self.live.get_mut(&session_id) {
            live.diagnostic = None;
            live.turn.attempt_id = Some(attempt.clone());
            live.turn.pending_attempt = Some(attempt.clone());
            live.turn.native_command = true;
            live.turn.started_at = Some(Instant::now());
        }
        if let Some(target) = self.state.session_mut(&session_id) {
            target.in_flight = Some(attempt.clone());
            let mut message = ChatMessage::new("notice", "ВОЗВРАТ", &short_chars(&payload, 4000));
            message.meta = "delegated_result".into();
            message.id = format!("user-{attempt}");
            target.messages.push(message);
        }
        if let Some(record) = self.state.work_mut(&work.work_id) {
            record.return_attempt = attempt;
            record.return_connection_epoch = self.live.get(&session_id).map(|live| live.connection_epoch).unwrap_or(0);
            record.delivery_state = "sending".into();
            record.stage = "return_sending".into();
            record.stage_label = stage_label("return_sending").into();
            record.notification_id = notification_id;
            record.updated_at_ms = now_ms();
        }
        self.dirty = true;
        let _ = self.save_state();
        true
    }

    fn refresh_work_from_control(&mut self, work_id: &str) -> bool {
        self.pending_inspect = Some(work_id.to_string());
        false
    }

    fn apply_control_view(&mut self, work_id: &str, view: &fractal_control::store::InspectView) -> bool {
        let Some(admitted_mode) = self.state.work(work_id).map(|work| work.mode.clone()) else { return false; };
        let revision = view.revisions.last();
        let grant = view.grants.last();
        let binding = view.bindings.last();
        let assignment = view.assignments.last();
        let attempt = view.attempts.last();
        let result = view.results.last();
        let notification = view.notifications.last();
        let continuation = view.continuations.last();
        let mut facts = Vec::new();
        facts.push(fact(
            "Режим",
            &admitted_mode,
            "known",
            "host work admission",
            &format!("{work_id}/issued"),
            "host_observed",
        ));
        if let Some(grant) = grant {
            facts.push(fact(
                "Права",
                &format!(
                    "destination={} filesystem={:?} max_assignments={} exact_task_sha256={}",
                    grant.destination, grant.execution_policy.filesystem, grant.max_assignments, grant.allowed_task_hash
                ),
                "known",
                "frozen control grant",
                &format!("grant/{}", grant.id),
                "host_observed",
            ));
            facts.push(fact(
                "Проект",
                &grant.execution_policy.project_root,
                "known",
                "control grant",
                &format!("grant/{}/root", grant.id),
                "host_observed",
            ));
        }
        if let Some(binding) = binding {
            facts.push(fact(
                "Native binding",
                &format!(
                    "adapter={} version={} thread={} connection={}",
                    binding.adapter, binding.adapter_version, short_chars(&binding.thread_id, 28), short_chars(&binding.connection_id, 22)
                ),
                "known",
                "control binding",
                &format!("binding/{}", binding.id),
                "host_observed",
            ));
            facts.push(fact(
                "Primary модель/усилие",
                &format!(
                    "reported={:?}/{:?}; requested values are stored separately",
                    binding.model_reported, binding.effort_reported
                ),
                if binding.model_reported.is_some() { "reported" } else { "unknown" },
                "Codex thread/start",
                &format!("binding/{}/reported", binding.id),
                "native_reported",
            ));
        }
        if let Some(assignment) = assignment {
            facts.push(fact(
                "Assignment",
                &format!(
                    "id={} state={} origin_call={} payload_sha256={}",
                    assignment.id, assignment.state, short_chars(&assignment.origin_call, 24), short_chars(&assignment.payload_hash, 20)
                ),
                "known",
                "control journal",
                &format!("assignment/{}", assignment.id),
                "host_observed",
            ));
        }
        if let Some(attempt) = attempt {
            facts.push(fact(
                "dsh worker",
                &format!(
                    "state={} exit={:?} native_session={:?} cancel_requested={}",
                    attempt.state, attempt.exit_code, attempt.native_session, attempt.native_cancel_requested_at_ms.is_some()
                ),
                if matches!(attempt.state.as_str(), "running" | "presend") { "unknown" } else { "known" },
                "control attempt",
                &format!("attempt/{}", attempt.id),
                "host_observed",
            ));
            facts.push(fact(
                "Worker модель/усилие",
                "actual provider-reported model/effort not exposed by saved dsh metadata; requested profile only",
                "unknown",
                "dsh native profile",
                &format!("attempt/{}/model", attempt.id),
                "inferred",
            ));
        }
        if let Some(result) = result {
            facts.push(fact(
                "Результат",
                &format!(
                    "id={} status={} bytes={} sha256={} reason={}",
                    result.id, result.status, result.bytes, short_chars(&result.sha256, 20), short_chars(&result.reason, 120)
                ),
                "known",
                "durable result artifact",
                &format!("result/{}", result.id),
                "host_observed",
            ));
        }
        if let Some(notification) = notification {
            facts.push(fact(
                "Возврат",
                &format!(
                    "state={} delivery_id={} accepted={} observed={} submitted={}",
                    notification.state,
                    notification.delivery_id,
                    notification.accepted_at_ms.is_some(),
                    notification.observed_at_ms.is_some(),
                    notification.sending_at_ms.is_some()
                ),
                "known",
                "control outbox",
                &format!("notification/{}", notification.id),
                "host_observed",
            ));
        }
        if let Some(continuation) = continuation {
            facts.push(fact(
                "Продолжение",
                &format!(
                    "state={} turn={} completed={} final_present={}",
                    continuation.state,
                    short_chars(&continuation.turn_id, 24),
                    continuation.completed_at_ms.is_some(),
                    continuation.final_text.as_deref().map(|t| !t.trim().is_empty()).unwrap_or(false)
                ),
                "known",
                "same-thread continuation",
                &format!("continuation/{}", continuation.id),
                "host_observed",
            ));
        }
        facts.push(fact(
            "Проверка",
            "independent acceptance/usefulness: not assessed; native terminal is not verification",
            "unknown",
            "no independent acceptance invoked",
            &format!("{work_id}/acceptance"),
            "inferred",
        ));
        facts.push(fact(
            "Source authority",
            "typed direct-user WorkRequest; reference/system return is not a user command",
            "known",
            "host admission",
            &format!("{work_id}/origin"),
            "host_observed",
        ));

        let revoked = view.work.revoked_at_ms.is_some();
        let attempt_unknown = attempt
            .map(|a| a.state.starts_with("unknown"))
            .unwrap_or(false);
        let continuation_ended = continuation.and_then(|c| c.completed_at_ms).is_some();
        let terminal_continuation = continuation_ended && continuation.is_some_and(|c| c.state == "completed");
        let delivery = notification.map(|n| n.state.as_str()).unwrap_or("none");
        let result_failed = matches!(
            result.map(|r| r.status.as_str()),
            Some("failed" | "partial" | "stale_revoked" | "stale_revision")
        );
        let stage = if let Some(stage) = classified_work_stage(revoked, result.map(|r| r.status.as_str()), continuation.map(|c| c.state.as_str()), continuation_ended, delivery, attempt_unknown) {
            stage
        } else if result.is_some() {
            "result_ready"
        } else if attempt.map(|a| a.state == "running").unwrap_or(false)
            || assignment.map(|a| a.state == "worker_running").unwrap_or(false)
        {
            "worker_running"
        } else if assignment.is_some() {
            "assignment_accepted"
        } else {
            "issued"
        };
        let terminal = revoked
            || continuation_ended
            || matches!(delivery, "blocked" | "failed" | "superseded" | "unknown");
        let needs_human = matches!(stage, "unknown" | "revoke_requested" | "failed" | "partial" | "stale_revoked" | "stale_revision")
            || matches!(attempt.map(|a| a.state.as_str()), Some("unknown_after_crash" | "unknown" | "timed_out" | "interrupted"))
            || matches!(result.map(|r| r.status.as_str()), Some("partial" | "failed" | "stale_revoked" | "stale_revision"))
            || matches!(delivery, "blocked" | "failed");
        let newer_than = view.work.created_at_ms as u64;
        let Some(record) = self.state.work_mut(work_id) else {
            return false;
        };
        let before = activity_book(record);
        let stage = if record.terminal_at_ms.is_some() && !terminal { record.stage.clone() }
            else if record.direct_outcome && record.terminal_at_ms.is_some() { "direct_outcome".into() }
            else if !terminal && record.revoke_requested_at_ms.is_some() { "revoke_requested".into() }
            else if !terminal && record.stage == "stop-requested" { "stop-requested".into() }
            else { stage.into() };
        record.stage = stage.clone();
        record.stage_label = stage_label(&stage).into();
        record.needs_human = needs_human;
        record.can_inspect = true;
        record.can_revoke = record.terminal_at_ms.is_none() && !terminal && !revoked;
        record.can_stop = record.terminal_at_ms.is_none() && !terminal && (assignment.is_some() || attempt.is_some());
        record.revoke_adopted_at_ms = view.work.revoked_at_ms.map(|v| v.max(0) as u64);
        if revoked && record.revoke_requested_at_ms.is_none() {
            record.revoke_requested_at_ms = record.revoke_adopted_at_ms;
        }
        record.result_status = result.map(|r| r.status.clone()).unwrap_or_default();
        let next_sha = result.map(|r| r.sha256.clone()).unwrap_or_default();
        // Same artifact: keep the bounded copy. Do not clone the body on every poll.
        let result_text_changed = record.result_sha256 != next_sha;
        if result_text_changed {
            record.result_text = result.map(|r| short_chars(&r.text, 20 * 1024)).unwrap_or_default();
        }
        record.result_sha256 = next_sha;
        if let Some(found) = binding {
            record.binding_id = found.id.clone();
            if !found.thread_id.is_empty() {
                let keep_origin = record.mode == MODE_ADDRESSED_RETURN_V1
                    && !record.native_thread_id.is_empty()
                    && record.native_thread_id != found.thread_id;
                if !keep_origin {
                    record.native_thread_id = found.thread_id.clone();
                }
            }
            if !found.connection_id.is_empty() { record.native_connection_id = found.connection_id.clone(); }
            record.primary_model_reported = found.model_reported.clone().unwrap_or_default();
            record.primary_effort_reported = found.effort_reported.clone().unwrap_or_default();
        }
        record.assignment_id = assignment.map(|a| a.id.clone()).unwrap_or_default();
        record.attempt_id = attempt.map(|a| a.id.clone()).unwrap_or_default();
        record.result_id = result.map(|r| r.id.clone()).unwrap_or_default();
        record.notification_id = notification.map(|n| n.id.clone()).unwrap_or_default();
        record.continuation_id = continuation.map(|c| c.id.clone()).unwrap_or_default();
        record.delivery_state = delivery.into();
        record.continuation_state = continuation.map(|c| c.state.clone()).unwrap_or_else(|| "unknown".into());
        record.accepted_at_ms = notification.and_then(|n| n.accepted_at_ms).map(|v| v.max(0) as u64);
        record.observed_at_ms = notification.and_then(|n| n.observed_at_ms).map(|v| v.max(0) as u64);
        record.continued_at_ms = continuation
            .and_then(|c| c.completed_at_ms)
            .or_else(|| notification.and_then(|n| n.continued_at_ms))
            .map(|v| v.max(0) as u64);
        record.last_error = attempt
            .filter(|a| a.state != "exited" || a.exit_code != Some(0) || result_failed)
            .and_then(|a| a.diagnostic.clone())
            .or_else(|| notification.and_then(|n| n.last_error.clone()))
            .map(|e| short_chars(&e, 400))
            .unwrap_or_default();
        let facts_changed = record.facts != facts;
        record.facts = facts;
        record.activity = recorded_activity(view.latest_event.as_ref());
        if terminal && record.terminal_at_ms.is_none() && self.work_session.as_deref() != Some(record.session_id.as_str()) {
            // The public event clock stays on activity.at_ms. A later unrelated
            // event does not become the terminal time. Use the matching
            // terminal stamp, or this host's one-time observation.
            record.terminal_at_ms = Some(matching_terminal_ms(
                revoked, continuation_ended, continuation, delivery, notification, &view.work,
            ).unwrap_or_else(now_ms));
            record.terminal_status = if revoked {
                "revoked".into()
            } else if terminal_continuation {
                "continuation_terminal".into()
            } else if continuation_ended {
                format!("continuation_{}", continuation.map(|c| c.state.as_str()).unwrap_or("unknown"))
            } else {
                delivery.into()
            };
        }
        if record.created_at_ms == 0 {
            record.created_at_ms = newer_than;
        }
        if revision.is_some() && record.goal_sha256.is_empty() {
            record.goal_sha256 = sha256(&record.goal);
        }
        let changed = result_text_changed || facts_changed || activity_book(record) != before;
        if !changed {
            return false;
        }
        // Bookkeeping of a real mutation. The public event time stays on activity.at_ms.
        record.updated_at_ms = now_ms();
        self.dirty = true;
        true
    }
}

enum ActivitySlot {
    Work(usize),
    Actor(String),
    Warm(String),
}

fn positive_ms(value: Option<i64>) -> Option<u64> {
    value.and_then(|stamp| u64::try_from(stamp).ok()).filter(|stamp| *stamp > 0)
}

/// Time of the fact that made the row terminal. A newest nonterminal event is not a candidate.
fn matching_terminal_ms(
    revoked: bool,
    continuation_ended: bool,
    continuation: Option<&fractal_control::model::Continuation>,
    delivery: &str,
    notification: Option<&fractal_control::model::Notification>,
    work: &fractal_control::model::Work,
) -> Option<u64> {
    if revoked {
        return positive_ms(work.revoked_at_ms);
    }
    if continuation_ended {
        return continuation.and_then(|item| positive_ms(item.completed_at_ms));
    }
    if matches!(delivery, "blocked" | "failed" | "superseded" | "unknown") {
        let note = notification?;
        return positive_ms(note.observed_at_ms)
            .or_else(|| positive_ms(note.accepted_at_ms))
            .or_else(|| positive_ms(note.sending_at_ms))
            .or_else(|| positive_ms(Some(note.created_at_ms)));
    }
    None
}

fn recorded_activity(event: Option<&fractal_control::store::RecordedEvent>) -> crate::model::WorkActivityFact {
    let Some(event) = event else { return crate::model::WorkActivityFact::default(); };
    crate::model::WorkActivityFact {
        event_id: event.id.clone(),
        kind: event.kind.clone(),
        source: event.producer.clone(),
        attempt_id: event.attempt_id.clone(),
        at_ms: u64::try_from(event.created_at_ms).unwrap_or(0),
    }
}

#[derive(PartialEq, Eq)]
struct ActivityBook {
    stage: String,
    stage_label: String,
    needs_human: bool,
    can_inspect: bool,
    can_revoke: bool,
    can_stop: bool,
    revoke_adopted_at_ms: Option<u64>,
    revoke_requested_at_ms: Option<u64>,
    result_status: String,
    result_sha256: String,
    binding_id: String,
    native_thread_id: String,
    native_connection_id: String,
    primary_model_reported: String,
    primary_effort_reported: String,
    assignment_id: String,
    attempt_id: String,
    result_id: String,
    notification_id: String,
    continuation_id: String,
    delivery_state: String,
    continuation_state: String,
    accepted_at_ms: Option<u64>,
    observed_at_ms: Option<u64>,
    continued_at_ms: Option<u64>,
    last_error: String,
    activity: crate::model::WorkActivityFact,
    terminal_at_ms: Option<u64>,
    terminal_status: String,
    created_at_ms: u64,
    goal_sha256: String,
}

fn activity_book(record: &crate::model::WorkRecord) -> ActivityBook {
    ActivityBook {
        stage: record.stage.clone(),
        stage_label: record.stage_label.clone(),
        needs_human: record.needs_human,
        can_inspect: record.can_inspect,
        can_revoke: record.can_revoke,
        can_stop: record.can_stop,
        revoke_adopted_at_ms: record.revoke_adopted_at_ms,
        revoke_requested_at_ms: record.revoke_requested_at_ms,
        result_status: record.result_status.clone(),
        result_sha256: record.result_sha256.clone(),
        binding_id: record.binding_id.clone(),
        native_thread_id: record.native_thread_id.clone(),
        native_connection_id: record.native_connection_id.clone(),
        primary_model_reported: record.primary_model_reported.clone(),
        primary_effort_reported: record.primary_effort_reported.clone(),
        assignment_id: record.assignment_id.clone(),
        attempt_id: record.attempt_id.clone(),
        result_id: record.result_id.clone(),
        notification_id: record.notification_id.clone(),
        continuation_id: record.continuation_id.clone(),
        delivery_state: record.delivery_state.clone(),
        continuation_state: record.continuation_state.clone(),
        accepted_at_ms: record.accepted_at_ms,
        observed_at_ms: record.observed_at_ms,
        continued_at_ms: record.continued_at_ms,
        last_error: record.last_error.clone(),
        activity: record.activity.clone(),
        terminal_at_ms: record.terminal_at_ms,
        terminal_status: record.terminal_status.clone(),
        created_at_ms: record.created_at_ms,
        goal_sha256: record.goal_sha256.clone(),
    }
}

fn classified_work_stage(revoked: bool, result: Option<&str>, continuation: Option<&str>,
    continuation_ended: bool, delivery: &str, attempt_unknown: bool) -> Option<&'static str> {
    if revoked { return Some("revoke_adopted"); }
    match result {
        Some("partial") => return Some("partial"),
        Some("failed") => return Some("failed"),
        Some("stale_revoked") => return Some("stale_revoked"),
        Some("stale_revision") => return Some("stale_revision"),
        _ => {}
    }
    if continuation_ended {
        return Some(match continuation {
            Some("completed") => "continuation_terminal",
            Some("failed") => "failed",
            Some("cancelled" | "interrupted") => "stopped",
            _ => "unknown",
        });
    }
    if attempt_unknown { return Some("unknown"); }
    match delivery {
        "unknown" | "continued" => Some("unknown"),
        "failed" => Some("failed"),
        "superseded" => Some("stale_revision"),
        "observed" => Some("output_observed"),
        "accepted" => Some("native_accepted"),
        "sending" => Some("return_sending"),
        "pending" | "blocked" => Some("return_deferred"),
        _ => None,
    }
}

fn stage_label(stage: &str) -> &'static str {
    match stage {
        "issued" => "выдано",
        "assignment_accepted" => "поручение принято",
        "worker_running" => "dsh работает",
        "result_ready" => "результат получен",
        "direct_outcome" => "прямой ответ primary",
        "partial" => "частичный результат",
        "stale_revoked" | "stale_revision" => "устаревший результат; только просмотр",
        "stopped" => "native ход остановлен",
        "return_deferred" => "ожидает возврата",
        "return_sending" => "возврат не подтверждён",
        "native_accepted" => "native принял возврат",
        "output_observed" => "вывод замечен",
        "continued" => "primary продолжает",
        "continuation_terminal" => "продолжение завершено",
        "revoke_requested" => "отзыв запрошен",
        "revoke_adopted" => "права отозваны",
        "failed" => "ошибка",
        "unknown" => "исход неизвестен",
        "stop-requested" => "остановка запрошена",
        _ => "состояние неизвестно",
    }
}

