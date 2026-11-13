//! Demand-started single execution host.
//!
//! One serial reactor owns state.json (version2), the native session map, the
//! memory consumer, and command admission. Native adapters and the coordinated
//! work coordinator run behind typed channels; no reader/writer thread mutates
//! authority state or the store. The IPC door is bounded and never on the native
//! pump path.

use crate::backend::{Backend, Command as NativeCommand, Event as NativeEvent, PermissionRequest};
use crate::diagnostics::DiagBatch;
use crate::handoff::{MemoryHooks, NormalizedEvent, ToolRecord, TurnContext, TurnOutcome};
use crate::ipc::{self, ServerHandle, ServerIncoming};
use crate::memory::AutomaticMemory;
use crate::model::{
    choose_effort, new_id, now_ms, AppState, ChatMessage, CommandReceipt,
    ReceiptRecord, Session, WorkFactRecord, WorkRecord, MODE_CODEX_DSH_PRIVATE_V1,
    STATE_VERSION,
};
use crate::protocol::{
    bounded_snapshot_state, CatalogView, CommandEnvelope, PermissionView, Snapshot,
    WireReply, OP_CHAT_CONFIG, OP_CHAT_PERMISSION, OP_CHAT_SEND, OP_CHAT_STOP,
    OP_DRAFT_SET, OP_PROJECT_ENSURE, OP_SESSION_CLOSE, OP_SESSION_CREATE, OP_SESSION_SELECT,
    OP_SHUTDOWN, OP_SNAPSHOT, OP_WORK_INSPECT, OP_WORK_REVOKE, OP_WORK_START, OP_WORK_STATUS,
    OP_WORK_STOP, PROTOCOL,
};
use crate::store;
use crate::work::{self, Bridge, BridgeCommand, BridgeEvent, GeneralWorkRequest};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

const PROMPT_LIMIT_CHARS: usize = 120_000;
const GOAL_LIMIT_BYTES: usize = 16 * 1024;
const WORK_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const WORK_POLL_INTERVAL: Duration = Duration::from_millis(200);
const SAVE_INTERVAL: Duration = Duration::from_millis(500);
const IDLE_GRACE: Duration = Duration::from_secs(20);
const MAX_RECEIPTS: usize = 500;

#[derive(Clone)]
struct QueuedPrompt {
    attempt_id: String,
    original: String,
    requested_model: String,
    requested_effort: String,
    ctx: TurnContext,
}

struct TurnState {
    attempt_id: Option<String>,
    pending_attempt: Option<String>,
    ctx: Option<TurnContext>,
    confirmed: bool,
    assistant: String,
    tools: Vec<ToolRecord>,
    started_at: Option<Instant>,
    last_status: String,
    last_detail: String,
}

impl Default for TurnState {
    fn default() -> Self {
        Self {
            attempt_id: None,
            pending_attempt: None,
            ctx: None,
            confirmed: false,
            assistant: String::new(),
            tools: Vec::new(),
            started_at: None,
            last_status: String::new(),
            last_detail: String::new(),
        }
    }
}

struct LiveSession {
    backend: Option<Backend>,
    events: Option<Receiver<NativeEvent>>,
    connected: bool,
    connection_epoch: u64,
    backend_started: bool,
    catalog: CatalogView,
    queued: Option<QueuedPrompt>,
    turn: TurnState,
    permissions: VecDeque<PermissionRequest>,
    context_used: u64,
    context_size: u64,
    capabilities: serde_json::Value,
    status: String,
    diagnostic: Option<String>,
    diagnostics_lost: u64,
    memory: AutomaticMemory,
}

impl LiveSession {
    fn new(home: &Path) -> Self {
        Self {
            backend: None,
            events: None,
            connected: false,
            connection_epoch: 0,
            backend_started: false,
            catalog: CatalogView::default(),
            queued: None,
            turn: TurnState::default(),
            permissions: VecDeque::new(),
            context_used: 0,
            context_size: 0,
            capabilities: serde_json::Value::Null,
            status: String::new(),
            diagnostic: None,
            diagnostics_lost: 0,
            memory: AutomaticMemory::new(home),
        }
    }

    fn busy(&self) -> bool {
        self.queued.is_some() || self.turn.pending_attempt.is_some() || self.turn.attempt_id.is_some()
    }
}

pub struct HostOptions {
    pub home: PathBuf,
    pub cwd: Option<PathBuf>,
}

pub struct Host {
    home: PathBuf,
    _lease: File,
    epoch: u64,
    seq: u64,
    state: AppState,
    live: HashMap<String, LiveSession>,
    bridge: Bridge,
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
}

pub fn run(options: HostOptions) -> Result<(), String> {
    let home = ipc::canonical_home(&options.home).map_err(|e| format!("authority home unavailable: {e}"))?;
    let default_cwd = options
        .cwd
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| home.join("projects").join("default")));
    std::fs::create_dir_all(&default_cwd).map_err(|e| format!("default project unavailable: {e}"))?;

    // Authority-store consistency check before creating a fresh writer. A
    // control database without state2 is a foreign/legacy writer home.
    let class = store::classify(&home);
    let control = home.join("control.db");
    if matches!(class, store::StateClass::Fresh) && control.exists() {
        if std::fs::metadata(&control).map(|m| m.len() > 0).unwrap_or(true) {
            return Err("control authority exists without state version2; no silent fallback or migration".into());
        }
    }
    let _lease = store::claim_home(&home).map_err(|e| format!("cannot claim state writer lease: {e}"))?;
    let loaded = store::load_writer(&home, &default_cwd).map_err(|e| format!("state load refused: {e}"))?;
    let mut state = loaded.state;
    let recovered = if state.clean_shutdown { 0 } else { store::recover_interrupted(&mut state) };
    state.host_epoch_last = state.host_epoch_last.saturating_add(1).max(1);
    let epoch = state.host_epoch_last;
    state.clean_shutdown = false;
    state.version = STATE_VERSION;
    ensure_default_workspace(&mut state, &default_cwd);
    store::save(&home, &state).map_err(|e| format!("initial state save failed: {e}"))?;

    let bridge = work::start(&home).map_err(|e| format!("control bridge refused: {e}"))?;
    let server = ipc::start_server(&home, epoch).map_err(|e| format!("IPC endpoint failed: {e}"))?;
    let mut host = Host {
        home: home.clone(),
        _lease,
        epoch,
        seq: 0,
        state,
        live: HashMap::new(),
        bridge,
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
        work_session: None,
        shutdown: false,
        no_clients_since: None,
    };
    host.notice("Host epoch запущен; fresh state version2");
    if let Some(session_id) = host.state.active_session.clone() {
        if let Err(e) = host.ensure_backend(&session_id) {
            host.log_error("startup native attach", &e);
        }
    }
    host.run_loop()
}

fn ensure_default_workspace(state: &mut AppState, cwd: &Path) {
    if state.projects.is_empty() || state.active_project().is_none() {
        state.ensure_project(cwd);
    }
    let need_session = state
        .active_project()
        .map(|p| p.sessions.is_empty())
        .unwrap_or(true);
    if need_session {
        let provider = if crate::model::PROVIDERS.contains(&state.last_provider.as_str()) {
            state.last_provider.clone()
        } else {
            "codex".into()
        };
        state.new_session(&provider);
    } else if state.active_session().is_none() {
        if let Some(id) = state
            .active_project()
            .and_then(|p| p.sessions.iter().max_by_key(|s| s.updated_at).map(|s| s.id.clone()))
        {
            state.select_session(&id);
        }
    }
}

impl Host {
    fn run_loop(&mut self) -> Result<(), String> {
        let mut last_tick = Instant::now();
        while !self.shutdown {
            loop {
                match self.server.incoming.try_recv() {
                    Ok(ServerIncoming::Command { command, reply }) => {
                        if std::env::var_os("FRACTAL_DEBUG_IPC").is_some() {
                            eprintln!("fractal host: command id={} op={}", command.request_id, command.op);
                        }
                        let op = command.op.clone();
                        let mut response = self.handle_command(command);
                        if op != OP_SNAPSHOT {
                            self.seq = self.seq.saturating_add(1);
                        }
                        response.snapshot_seq = self.seq;
                        response.snapshot = Some(self.snapshot(Some(self.seq)));
                        if reply.send(response).is_err() {
                            if std::env::var_os("FRACTAL_DEBUG_IPC").is_some() {
                                eprintln!("fractal host: client reply channel closed");
                            }
                        }
                    }
                    Ok(ServerIncoming::Disconnected { client_id }) => {
                        let _ = client_id;
                        self.no_clients_since = Some(Instant::now());
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        self.shutdown = true;
                        break;
                    }
                }
            }
            self.poll_native();
            self.poll_bridge();
            self.poll_work();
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

    fn graceful_shutdown(&mut self) -> Result<(), String> {
        let active_work = self.state.live_work().is_some();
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
        for live in self.live.values() {
            if let Some(backend) = &live.backend {
                backend.shutdown();
            }
        }
        self.server.stop();
        self.state.clean_shutdown = !active_work;
        self.state.host_epoch_last = self.epoch;
        store::save(&self.home, &self.state).map_err(|e| format!("state save failed: {e}"))?;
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
            for request in &live.permissions {
                permissions.push(PermissionView {
                    session_id: session_id.clone(),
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
        }
        .redacted()
    }

    fn active_surfaces(&self) -> (String, String, String) {
        let session = self.state.active_session().map(|s| s.id.clone());
        if let Some(id) = session {
            if let Some(live) = self.live.get(&id) {
                let diagnostic = live.diagnostic.clone().unwrap_or_default();
                let status = if diagnostic.is_empty() {
                    if live.status.is_empty() { self.status_line.clone() } else { live.status.clone() }
                } else {
                    diagnostic.clone()
                };
                let process = if self.state.session(&id).map(|s| s.in_flight.is_some()).unwrap_or(false) {
                    short_chars(&status, 360)
                } else {
                    short_chars(&status, 360)
                };
                return (status, String::new(), process);
            }
        }
        (self.status_line.clone(), String::new(), short_chars(&self.status_line, 360))
    }

    fn update_idle_grace(&mut self) {
        let clients = self.server.client_count();
        let work_live = self.state.live_work().is_some();
        let direct_live = self.live.values().any(LiveSession::busy);
        if clients == 0 && !work_live && !direct_live {
            let since = self.no_clients_since.get_or_insert_with(Instant::now);
            if since.elapsed() >= IDLE_GRACE {
                self.shutdown = true;
            }
        } else {
            self.no_clients_since = None;
        }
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

fn session_id_from(command: &CommandEnvelope) -> Option<String> {
    command
        .target
        .get("session_id")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .or_else(|| command.payload.get("session_id").and_then(|v| v.as_str()).map(str::to_string))
}

fn target_hash(command: &CommandEnvelope) -> String {
    sha256(&canonical_json(&command.target))
}

fn payload_hash(command: &CommandEnvelope) -> String {
    sha256(&canonical_json(&command.payload))
}

impl Host {
    fn handle_command(&mut self, command: CommandEnvelope) -> WireReply {
        let op = command.op.clone();
        let request_id = command.request_id.clone();
        if command.protocol != PROTOCOL || command.kind != "command" {
            return self.reply(
                CommandReceipt::rejected(&request_id, &op, self.seq, "protocol_mismatch", "unsupported wire protocol"),
                None,
            );
        }
        if command.op == OP_SNAPSHOT {
            let receipt = CommandReceipt::accepted(&request_id, &op, self.seq, "snapshot");
            let snapshot = self.snapshot(Some(self.seq));
            return self.reply(receipt, Some(snapshot));
        }
        let th = target_hash(&command);
        let ph = payload_hash(&command);
        if let Some(existing) = self
            .state
            .receipts
            .iter()
            .find(|r| r.request_id == request_id)
            .cloned()
        {
            if existing.op == op && existing.target_hash == th && existing.payload_hash == ph {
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
            let receipt = CommandReceipt::rejected(
                &request_id,
                &op,
                self.seq.saturating_add(1),
                "request_id_conflict",
                "same request_id with different op/target/payload was refused before effect",
            );
            return self.reply(receipt, None);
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

        let receipt = match op.as_str() {
            OP_PROJECT_ENSURE => self.command_project(&command),
            OP_SESSION_CREATE => self.command_new_session(&command),
            OP_SESSION_SELECT => self.command_select_session(&command),
            OP_SESSION_CLOSE => {
                CommandReceipt::accepted(&request_id, &op, self.seq, "viewer close only")
            }
            OP_DRAFT_SET => self.command_draft(&command),
            OP_CHAT_SEND => self.command_chat_send(&command),
            OP_CHAT_STOP => self.command_chat_stop(&command),
            OP_CHAT_PERMISSION => self.command_permission(&command),
            OP_CHAT_CONFIG => self.command_config(&command),
            OP_WORK_START => self.command_work_start(&command),
            OP_WORK_STATUS | OP_WORK_INSPECT => self.command_work_view(&command),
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
        self.remember_receipt(&receipt, &th, &ph);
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
        let provider = self
            .state
            .active_session()
            .map(|s| s.provider.clone())
            .unwrap_or_else(|| "codex".into());
        self.state.ensure_project(&path);
        if self.state.active_session().is_none() {
            self.state.new_session(&provider);
        }
        let session_id = self.state.active_session.clone().unwrap_or_default();
        if let Err(e) = self.save_state() {
            return self.reject(command, "storage_failed", e);
        }
        if let Err(e) = self.ensure_backend(&session_id) {
            self.status_line = e.clone();
            return self.reject(command, "native_unavailable", e);
        }
        CommandReceipt::accepted(
            &command.request_id,
            &command.op,
            self.seq.saturating_add(1),
            "project opened; active session preserved",
        )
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
        if self.state.active_project().is_none() {
            return self.reject(command, "no_project", "no active project");
        }
        let Some(id) = self.state.new_session(&provider) else {
            return self.reject(command, "no_project", "no active project");
        };
        if let Err(e) = self.ensure_backend(&id) {
            self.status_line = e.clone();
            return self.reject(command, "native_unavailable", e);
        }
        if let Err(e) = self.save_state() {
            return self.reject(command, "storage_failed", e);
        }
        CommandReceipt::accepted(&command.request_id, &command.op, self.seq.saturating_add(1), "session created")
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
        if !session.is_work() {
            if let Err(e) = self.ensure_backend(&id) {
                self.status_line = e.clone();
                return self.reject(command, "native_unavailable", e);
            }
        }
        if let Err(e) = self.save_state() {
            return self.reject(command, "storage_failed", e);
        }
        CommandReceipt::accepted(&command.request_id, &command.op, self.seq.saturating_add(1), "session selected")
    }

    fn command_draft(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let Some(id) = session_id_from(command) else {
            return self.reject(command, "invalid_argument", "session_id missing");
        };
        let Some(text) = command.payload.get("text").and_then(|v| v.as_str()) else {
            return self.reject(command, "invalid_argument", "draft text missing");
        };
        if text.chars().count() > PROMPT_LIMIT_CHARS {
            return self.reject(command, "too_large", "draft exceeds 120000 characters");
        }
        let Some(session) = self.state.session_mut(&id) else {
            return self.reject(command, "not_found", "session not found");
        };
        if session.draft != text {
            session.draft = text.to_string();
            session.updated_at = now_ms();
            self.dirty = true;
            if let Err(e) = self.save_state() {
                return self.reject(command, "storage_failed", e);
            }
        }
        CommandReceipt::accepted(&command.request_id, &command.op, self.seq.saturating_add(1), "draft saved")
    }

    fn command_config(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let Some(id) = session_id_from(command) else {
            return self.reject(command, "invalid_argument", "session_id missing");
        };
        if self.state.session(&id).map(Session::is_work).unwrap_or(false) {
            return self.reject(command, "unsupported", "coordinated work mode has frozen primary/worker config");
        }
        let Some(model) = command.payload.get("model").and_then(|v| v.as_str()) else {
            return self.reject(command, "invalid_argument", "model missing");
        };
        let effort = command.payload.get("effort").and_then(|v| v.as_str()).unwrap_or("");
        let catalog = self.live.get(&id).map(|l| l.catalog.clone()).unwrap_or_default();
        if !catalog.models.iter().any(|m| m.id == model) {
            return self.reject(command, "unavailable", "model is not in the provider-reported catalog");
        }
        let efforts = catalog
            .models
            .iter()
            .find(|m| m.id == model)
            .map(|m| if m.efforts.is_empty() { catalog.efforts.clone() } else { m.efforts.clone() })
            .unwrap_or_default();
        if !effort.is_empty() && !efforts.is_empty() && !efforts.iter().any(|e| e.id == effort) {
            return self.reject(command, "unavailable", "effort is not offered for this model");
        }
        let Some(session) = self.state.session_mut(&id) else {
            return self.reject(command, "not_found", "session not found");
        };
        if session.in_flight.is_some() {
            return self.reject(command, "busy", "native turn is in flight; config not changed");
        }
        session.model = model.to_string();
        session.effort = if effort.is_empty() {
            choose_effort(&efforts, &session.effort)
        } else {
            effort.to_string()
        };
        session.updated_at = now_ms();
        let effort = session.effort.clone();
        if let Some(live) = self.live.get_mut(&id) {
            if let Some(backend) = &live.backend {
                backend.send(NativeCommand::SetConfig {
                    model: model.to_string(),
                    effort: effort.clone(),
                });
                backend.send(NativeCommand::ModelSelected { model: model.to_string() });
            }
            live.catalog.current_model = model.to_string();
            live.catalog.current_effort = effort;
        }
        if let Err(e) = self.save_state() {
            return self.reject(command, "storage_failed", e);
        }
        CommandReceipt::accepted(&command.request_id, &command.op, self.seq.saturating_add(1), "next-turn config accepted")
    }

    fn command_permission(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let Some(id) = session_id_from(command) else {
            return self.reject(command, "invalid_argument", "session_id missing");
        };
        let Some(permission_id) = command.payload.get("permission_id").and_then(|v| v.as_str()) else {
            return self.reject(command, "invalid_argument", "permission_id missing");
        };
        let Some(option) = command.payload.get("option").and_then(|v| v.as_str()) else {
            return self.reject(command, "invalid_argument", "option missing");
        };
        let Some(live) = self.live.get_mut(&id) else {
            return self.reject(command, "not_found", "live session not found");
        };
        let Some(pos) = live.permissions.iter().position(|p| p.id == permission_id) else {
            return self.reject(command, "not_found", "permission request is not current");
        };
        let request = live.permissions[pos].clone();
        if !request.options.iter().any(|o| o.id == option) {
            return self.reject(command, "invalid_argument", "option was not offered by the native request");
        }
        live.permissions.remove(pos);
        let Some(backend) = &live.backend else {
            return self.reject(command, "native_unavailable", "backend is not live");
        };
        if !backend.send(NativeCommand::Permission {
            id: permission_id.to_string(),
            option: option.to_string(),
        }) {
            return self.reject(command, "native_unavailable", "native connection did not accept the permission reply");
        }
        CommandReceipt::accepted(&command.request_id, &command.op, self.seq.saturating_add(1), "permission option sent to exact request")
    }
}

fn request_id_key(record: &ReceiptRecord) -> &str {
    &record.request_id
}

impl Host {
    fn ensure_backend(&mut self, session_id: &str) -> Result<(), String> {
        let Some(session) = self.state.session(session_id).cloned() else {
            return Err("session not found".into());
        };
        if session.is_work() {
            return Ok(());
        }
        if !self.live.contains_key(session_id) {
            self.live.insert(session_id.to_string(), LiveSession::new(&self.home));
        }
        let already = self
            .live
            .get(session_id)
            .map(|l| l.backend.is_some())
            .unwrap_or(false);
        if already {
            return Ok(());
        }
        let Some(project) = self.state.project_of_session(session_id).cloned() else {
            return Err("project not found for session".into());
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let backend = Backend::spawn(self.home.clone(), tx);
        let connect = NativeCommand::Connect {
            provider: session.provider.clone(),
            cwd: project.path.clone(),
            model: session.model.clone(),
            effort: session.effort.clone(),
            resume: session.native_session_id.clone(),
        };
        if !backend.send(connect) {
            backend.shutdown();
            return Err("native backend did not accept connect".into());
        }
        let Some(live) = self.live.get_mut(session_id) else {
            return Err("live session vanished".into());
        };
        live.backend = Some(backend);
        live.events = Some(rx);
        live.backend_started = true;
        live.connected = false;
        live.connection_epoch = live.connection_epoch.saturating_add(1);
        live.status = format!("Подключение {}…", session.provider);
        Ok(())
    }

    fn drop_backend(&mut self, session_id: &str) {
        if let Some(live) = self.live.get_mut(session_id) {
            if let Some(backend) = live.backend.take() {
                backend.shutdown();
            }
            live.events = None;
            live.connected = false;
            live.backend_started = false;
            live.permissions.clear();
            live.catalog = CatalogView::default();
        }
    }

    fn command_chat_send(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let Some(session_id) = session_id_from(command) else {
            return self.reject(command, "invalid_argument", "session_id missing");
        };
        let Some(text) = command.payload.get("text").and_then(|v| v.as_str()) else {
            return self.reject(command, "invalid_argument", "text missing");
        };
        let text = text.trim().to_string();
        if text.is_empty() {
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
        if session.in_flight.is_some() {
            return self.reject(command, "busy", "native turn is in flight; input/draft preserved");
        }
        if !self.live.contains_key(&session_id) {
            if let Err(e) = self.ensure_backend(&session_id) {
                return self.reject(command, "native_unavailable", e);
            }
        } else if self.live.get(&session_id).map(|l| !l.backend_started).unwrap_or(true) {
            if let Err(e) = self.ensure_backend(&session_id) {
                return self.reject(command, "native_unavailable", e);
            }
        }
        let attempt_id = new_id("turn");
        let Some(project) = self.state.project_of_session(&session_id).cloned() else {
            return self.reject(command, "not_found", "project not found");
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
        let ctx = TurnContext {
            schema: crate::handoff::SCHEMA,
            at_ms: now_ms(),
            project_id: project.id.clone(),
            project_path: project.path.clone(),
            session_id: session_id.clone(),
            provider: session.provider.clone(),
            native_session_id: session.native_session_id.clone(),
            model: requested_model.clone(),
            effort: requested_effort.clone(),
            attempt_id: attempt_id.clone(),
            user_text: text.clone(),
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
        message.meta = "direct_user".into();
        target.messages.push(message);
        target.in_flight = Some(attempt_id.clone());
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
        if let Some(session) = self.state.session_mut(&session_id) {
            session.draft.clear();
            session.updated_at = now_ms();
        }
        let Some(live) = self.live.get_mut(&session_id) else {
            return self.reject(command, "native_unavailable", "live session missing");
        };
        live.turn.pending_attempt = Some(attempt_id.clone());
        live.turn.attempt_id = Some(attempt_id.clone());
        live.turn.ctx = Some(ctx.clone());
        live.turn.confirmed = false;
        live.turn.assistant.clear();
        live.turn.tools.clear();
        live.turn.started_at = Some(Instant::now());
        live.queued = Some(QueuedPrompt {
            attempt_id,
            original: text,
            requested_model,
            requested_effort,
            ctx,
        });
        live.status = "Подготовка хода…".into();
        if let Err(e) = self.try_send_queued(&session_id) {
            self.status_line = e.clone();
            return self.reject(command, "native_unavailable", e);
        }
        CommandReceipt::accepted(
            &command.request_id,
            &command.op,
            self.seq.saturating_add(1),
            "input accepted and durably recorded",
        )
    }

    fn try_send_queued(&mut self, session_id: &str) -> Result<(), String> {
        let (connected, models_empty, catalog, has_backend) = {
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
            )
        };
        if !connected {
            if let Some(live) = self.live.get_mut(session_id) {
                live.status = "Ожидание native handshake; отправка не выполнена".into();
            }
            return Ok(());
        }
        if models_empty {
            if let Some(live) = self.live.get_mut(session_id) {
                live.status = "Ожидание реального каталога модели; отправка не выполнена".into();
            }
            return Ok(());
        }
        if !has_backend {
            return Ok(());
        }
        let Some(queued) = self.live.get_mut(session_id).and_then(|l| l.queued.take()) else {
            return Ok(());
        };
        let model = if !queued.requested_model.is_empty() {
            if !catalog.models.iter().any(|m| m.id == queued.requested_model) {
                let message = format!(
                    "requested model {:?} is not in the provider-reported catalog; no native send",
                    queued.requested_model
                );
                self.fail_queued_before_send(session_id, &queued, "failed", &message);
                return Err(message);
            }
            queued.requested_model.clone()
        } else if catalog.models.iter().any(|m| m.id == catalog.current_model) {
            catalog.current_model.clone()
        } else {
            catalog.models.first().map(|m| m.id.clone()).unwrap_or_default()
        };
        let efforts = catalog
            .models
            .iter()
            .find(|m| m.id == model)
            .map(|m| if m.efforts.is_empty() { catalog.efforts.clone() } else { m.efforts.clone() })
            .unwrap_or_default();
        let effort = if !queued.requested_effort.is_empty() {
            if !efforts.is_empty() && !efforts.iter().any(|e| e.id == queued.requested_effort) {
                let message = format!(
                    "requested effort {:?} is not offered for model {:?}; no native send",
                    queued.requested_effort, model
                );
                self.fail_queued_before_send(session_id, &queued, "failed", &message);
                return Err(message);
            }
            queued.requested_effort.clone()
        } else {
            choose_effort(&efforts, &catalog.current_effort)
        };
        let mut ctx = queued.ctx.clone();
        let (sent_text, notices, send_ok) = {
            let Some(live) = self.live.get_mut(session_id) else {
                return Ok(());
            };
            // The direct-user memory seam runs only for trusted direct input.
            // Reference/delegated/system never reaches this method.
            let prefix = live.memory.before_send(&ctx);
            let notices = live.memory.take_notices();
            let sent_text = match prefix {
                Some(prefix) if !prefix.trim().is_empty() => format!("{prefix}\n\n{}", queued.original),
                _ => queued.original.clone(),
            };
            ctx.model = model.clone();
            ctx.effort = effort.clone();
            ctx.sent_text = sent_text.clone();
            live.turn.ctx = Some(ctx.clone());
            live.status = "Отправка…".into();
            let send_ok = live.backend.as_ref().map(|backend| {
                backend.send(NativeCommand::Prompt {
                    attempt_id: queued.attempt_id.clone(),
                    text: sent_text.clone(),
                    model: model.clone(),
                    effort: effort.clone(),
                })
            }).unwrap_or(false);
            if !send_ok {
                live.queued = Some(queued.clone());
            }
            (sent_text, notices, send_ok)
        };
        for notice in notices {
            self.notice(notice);
        }
        if !send_ok {
            return Err("backend did not accept prompt; input remains unknown, no automatic retry".into());
        }
        if let Some(session) = self.state.session_mut(session_id) {
            session.model = model;
            session.effort = effort;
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
        }
        if let Some(session) = self.state.session_mut(session_id) {
            session.in_flight = None;
            if session.draft.is_empty() {
                session.draft = queued.original.clone();
            }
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
        if self.state.session(&session_id).map(Session::is_work).unwrap_or(false) {
            return self.stop_work(command);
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
        _ => "CODEX",
    }
}

impl Host {
    fn command_work_start(&mut self, command: &CommandEnvelope) -> CommandReceipt {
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
        if let Some(from) = command
            .payload
            .get("from_session")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            let Some(session) = self.state.session(from) else {
                return self.reject(command, "not_found", "selected source session not found");
            };
            if session.provider != "codex" || session.is_work() {
                return self.reject(command, "unsupported", "/work requires selected ordinary Codex session; no hidden primary switch");
            }
        }
        if let Some(work) = self.state.live_work() {
            return self.reject(
                command,
                "busy",
                format!("coordinated work {} is still active; one work per home", work.work_id),
            );
        }
        let Some(project) = self.state.active_project().cloned() else {
            return self.reject(command, "no_project", "no active project");
        };
        let project_root = match std::fs::canonicalize(&project.path) {
            Ok(path) if path.is_dir() => normalize_windows_path(&path),
            _ => return self.reject(command, "invalid_argument", "project root unavailable; no writable admission"),
        };
        if let Err(e) = fractal_control::scope::separate_home(&self.home, &project_root) {
            return self.reject(
                command,
                "scope_rejected",
                format!("authority home and writable project must be non-overlapping siblings: {e}"),
            );
        }
        let criteria = command
            .payload
            .get("criteria")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .chars()
            .take(8 * 1024)
            .collect::<String>();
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
        let request = GeneralWorkRequest {
            project_label: project.name.clone(),
            project_root: project_root.clone(),
            goal: goal.clone(),
            criteria,
            requested_model: requested_model.clone(),
            requested_effort: requested_effort.clone(),
            timeout: WORK_TIMEOUT,
        };
        if self.bridge.tx.send(BridgeCommand::Issue(request)).is_err() {
            return self.reject(command, "control_unavailable", "control coordinator is not live");
        }
        let issued = loop {
            match self.bridge.rx.recv_timeout(Duration::from_secs(30)) {
                Ok(BridgeEvent::Issued { work_id, revision, grant_id }) => {
                    break Some((work_id, revision, grant_id))
                }
                Ok(BridgeEvent::IssueFailed { code, message }) => {
                    return self.reject(command, &code, message);
                }
                Ok(BridgeEvent::Fatal { message }) => {
                    return self.reject(command, "control_unavailable", message);
                }
                Ok(_) => continue,
                Err(_) => return self.reject(command, "control_timeout", "control work admission did not answer"),
            }
        };
        let Some((work_id, revision, grant_id)) = issued else {
            return self.reject(command, "control_unavailable", "control work admission failed");
        };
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
            request_id: command.request_id.clone(),
            session_id: session_id.clone(),
            project_id: project.id.clone(),
            mode: MODE_CODEX_DSH_PRIVATE_V1.into(),
            goal: goal.clone(),
            goal_sha256: sha256(&goal),
            criteria: command
                .payload
                .get("criteria")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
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
            self.state.projects.iter_mut().for_each(|p| p.sessions.retain(|s| s.id != session_id));
            self.state.active_session = None;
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
        if let Some(stop) = &self.work_stop {
            stop.store(true, Ordering::SeqCst);
        }
        let work_id = self
            .state
            .live_work()
            .map(|w| w.work_id.clone())
            .unwrap_or_default();
        if work_id.is_empty() {
            return self.reject(command, "not_found", "no live coordinated work to stop");
        }
        if let Some(record) = self.state.work_mut(&work_id) {
            record.stage = "unknown".into();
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
        if self.state.live_work().is_some() || self.live.values().any(LiveSession::busy) {
            return self.reject(command, "busy", "cannot shutdown with accepted undelivered work; Stop/revoke first");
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

impl Host {
    fn poll_native(&mut self) -> bool {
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
            let batch = self
                .live
                .get(&id)
                .and_then(|l| l.backend.as_ref())
                .map(|b| b.poll_diagnostics());
            if let Some(batch) = batch {
                changed |= self.apply_diagnostics(&id, batch);
            }
            let queued_ready = self
                .live
                .get(&id)
                .map(|l| l.queued.is_some() && l.connected && !l.catalog.models.is_empty())
                .unwrap_or(false);
            if queued_ready {
                if let Err(e) = self.try_send_queued(&id) {
                    self.log_error("native queued input", &e);
                    changed = true;
                }
            }
        }
        changed
    }

    fn apply_diagnostics(&mut self, session_id: &str, batch: DiagBatch) -> bool {
        let mut changed = false;
        let mut lost = 0u64;
        let mut cause: Option<String> = None;
        for event in &batch.events {
            if let Some(n) = event.lost {
                lost = lost.saturating_add(n);
            }
            if event.severity == crate::diagnostics::Severity::Error && !event.history_only {
                cause = Some(event.summary());
            }
        }
        lost = lost.saturating_add(batch.lost);
        if let Some(live) = self.live.get_mut(session_id) {
            if lost > 0 {
                live.diagnostics_lost = live.diagnostics_lost.saturating_add(lost);
                changed = true;
            }
            if let Some(cause) = cause {
                live.diagnostic = Some(cause.clone());
                live.status = cause;
                changed = true;
            }
        }
        changed
    }

    fn apply_native(&mut self, session_id: &str, event: NativeEvent) -> bool {
        let Some(session) = self.state.session(session_id).cloned() else {
            return false;
        };
        let provider = session.provider.clone();
        let author = provider_display(&provider);
        match event {
            NativeEvent::ConnectionEpoch(epoch) => {
                if let Some(live) = self.live.get_mut(session_id) {
                    if epoch >= live.connection_epoch {
                        live.connection_epoch = epoch;
                        live.diagnostic = None;
                        live.status = format!("{provider}: handshake");
                    }
                }
                true
            }
            NativeEvent::Status(text) => {
                if let Some(live) = self.live.get_mut(session_id) {
                    live.status = text;
                }
                true
            }
            NativeEvent::Catalog {
                provider,
                models,
                efforts,
                current_model,
                current_effort,
            } => {
                if let Some(live) = self.live.get_mut(session_id) {
                    live.catalog = CatalogView {
                        models: models.clone(),
                        efforts: efforts.clone(),
                        current_model: current_model.clone(),
                        current_effort: current_effort.clone(),
                        provider_reported: provider.clone(),
                    };
                }
                let mut changed = false;
                if let Some(target) = self.state.session_mut(session_id) {
                    if target.model.is_empty() || !models.iter().any(|m| m.id == target.model) {
                        let model = if models.iter().any(|m| m.id == current_model) {
                            current_model
                        } else {
                            models.first().map(|m| m.id.clone()).unwrap_or_default()
                        };
                        let available = models
                            .iter()
                            .find(|m| m.id == model)
                            .map(|m| if m.efforts.is_empty() { efforts.clone() } else { m.efforts.clone() })
                            .unwrap_or_else(|| efforts.clone());
                        target.model = model;
                        target.effort = choose_effort(&available, &current_effort);
                        changed = true;
                    }
                    if !efforts.is_empty() && !efforts.iter().any(|e| e.id == target.effort) {
                        target.effort = choose_effort(&efforts, &current_effort);
                        changed = true;
                    }
                }
                let _ = changed;
                self.dirty = true;
                true
            }
            NativeEvent::Efforts {
                model,
                efforts,
                default_effort,
            } => {
                if let Some(target) = self.state.session_mut(session_id) {
                    if target.model == model {
                        if !efforts.is_empty() && !efforts.iter().any(|e| e.id == target.effort) {
                            target.effort = if !default_effort.is_empty() {
                                default_effort.clone()
                            } else {
                                choose_effort(&efforts, &target.effort)
                            };
                        }
                    }
                }
                if let Some(live) = self.live.get_mut(session_id) {
                    live.catalog.efforts = efforts;
                    live.catalog.current_effort = default_effort;
                }
                self.dirty = true;
                true
            }
            NativeEvent::SessionReady { native_id } => {
                if let Some(target) = self.state.session_mut(session_id) {
                    target.native_session_id = Some(native_id);
                    target.updated_at = now_ms();
                }
                if let Some(live) = self.live.get_mut(session_id) {
                    live.connected = true;
                    live.diagnostic = None;
                    live.status = "Соединение готово".into();
                }
                self.dirty = true;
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
                        message.id = id;
                        message.status = "streaming".into();
                        target.messages.push(message);
                    }
                }
                if let Some(live) = self.live.get_mut(session_id) {
                    live.status = "Печатает…".into();
                }
                true
            }
            NativeEvent::AssistantDelta { id, delta } => {
                self.commit_pending_user(session_id);
                if let Some(target) = self.state.session_mut(session_id) {
                    if let Some(message) = target.messages.iter_mut().find(|m| m.id == id) {
                        message.body.push_str(&delta);
                        message.status = "streaming".into();
                        message.updated_at = now_ms();
                    } else {
                        let mut message = ChatMessage::new("assistant", author, &delta);
                        message.id = id;
                        message.status = "streaming".into();
                        target.messages.push(message);
                    }
                }
                if let Some(live) = self.live.get_mut(session_id) {
                    live.turn.assistant.push_str(&delta);
                    live.status = "Печатает…".into();
                }
                true
            }
            NativeEvent::AssistantDone { id, text } => {
                if let Some(target) = self.state.session_mut(session_id) {
                    if let Some(message) = target.messages.iter_mut().find(|m| m.id == id) {
                        if !text.is_empty() {
                            message.body = text.clone();
                        }
                        message.status = "done".into();
                        message.updated_at = now_ms();
                    }
                }
                if let Some(live) = self.live.get_mut(session_id) {
                    if !text.is_empty() {
                        live.turn.assistant = text;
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
                    if let Some(existing) = live.turn.tools.iter_mut().find(|t| t.call_id == record.call_id) {
                        *existing = record;
                    } else {
                        live.turn.tools.push(record);
                    }
                    live.status = "Инструмент".into();
                }
                true
            }
            NativeEvent::Error(text) => {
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
                if let Some(live) = self.live.get_mut(session_id) {
                    live.turn.confirmed = true;
                    live.turn.attempt_id = Some(attempt_id.clone());
                    live.turn.pending_attempt = None;
                    live.status = "Ход идёт".into();
                    if let Some(ctx) = live.turn.ctx.clone() {
                        let mut normalized = NormalizedEvent::new("turn_started", &ctx);
                        normalized.turn_id = turn_id;
                        normalized.turn_id_source = if provider == "codex" { "native".into() } else { "attempt".into() };
                        normalized.status = "running".into();
                        live.memory.normalized(&normalized);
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
                self.finish_direct_turn(session_id, status, detail)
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
                if let Some(live) = self.live.get_mut(session_id) {
                    if diagnostic.severity == crate::diagnostics::Severity::Error && !diagnostic.history_only {
                        live.diagnostic = Some(diagnostic.summary());
                    }
                }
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
                }
                if had_turn {
                    self.finish_direct_turn(session_id, "unknown".into(), text.clone());
                }
                self.push_system(session_id, "error", &format!("Соединение закрыто: {text}"));
                self.drop_backend(session_id);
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

    fn finish_direct_turn(&mut self, session_id: &str, status: String, detail: String) -> bool {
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
        let ctx = live.turn.ctx.take();
        if let Some(ctx) = &ctx {
            live.memory.after_turn(ctx, &outcome);
        }
        let notices = live.memory.take_notices();
        live.turn.pending_attempt = None;
        live.turn.attempt_id = None;
        live.turn.confirmed = false;
        live.turn.assistant.clear();
        live.turn.tools.clear();
        live.turn.started_at = None;
        live.queued = None;
        live.permissions.clear();
        let ok = matches!(status.as_str(), "completed" | "done" | "end_turn");
        let cancelled = matches!(status.as_str(), "cancelled" | "interrupted");
        let turn_status = if ok {
            "Готово".to_string()
        } else if cancelled {
            "Ход остановлен".to_string()
        } else {
            format!("Ход не завершён: {status} {}", short_chars(&detail, 160))
        };
        live.status = turn_status.clone();
        let original = ctx.as_ref().map(|ctx| ctx.user_text.clone());
        if let Some(target) = self.state.session_mut(session_id) {
            target.in_flight = None;
            if (!confirmed || (!ok && !cancelled))
                && target.draft.is_empty()
                && original.is_some()
            {
                target.draft = original.unwrap();
            }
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
        loop {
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
                BridgeEvent::IssueFailed { code, message } => {
                    self.status_line = format!("control issue failed: {code}: {}", short_chars(&message, 300));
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
        let direct = outcome.assignment_id.is_none() && outcome.result_id.is_none();
        let final_text = outcome.primary_final_text.clone().unwrap_or_default();
        let terminal_at = now_ms();
        let session_id;
        {
            let Some(record) = self.state.work_mut(work_id) else { return };
            session_id = record.session_id.clone();
            record.updated_at_ms = terminal_at;
            record.terminal_at_ms = Some(terminal_at);
            record.primary_final_text = short_chars(&final_text, 12_000);
            record.binding_id = outcome.binding_id.clone().unwrap_or_default();
            record.native_thread_id = outcome.thread_id.clone().unwrap_or_default();
            record.assignment_id = outcome.assignment_id.clone().unwrap_or_default();
            record.attempt_id = outcome.attempt_id.clone().unwrap_or_default();
            record.result_id = outcome.result_id.clone().unwrap_or_default();
            record.notification_id = outcome.notification_id.clone().unwrap_or_default();
            record.continuation_id = outcome.continuation_id.clone().unwrap_or_default();
            record.delivery_state = outcome.notification_state.clone().unwrap_or_else(|| "unknown".into());
            record.continuation_state = outcome.continuation_state.clone().unwrap_or_else(|| "unknown".into());
            record.proof_path = outcome.proof_path.clone().unwrap_or_default();
            record.can_stop = false;
            record.can_revoke = false;
            record.direct_outcome = direct;
            if direct {
                record.stage = "native_accepted".into();
                record.stage_label = "прямой ответ primary".into();
                record.terminal_status = "direct_outcome".into();
                record.result_status = "not_assessed".into();
                record.needs_human = final_text.trim().is_empty();
            } else if record.revoke_adopted_at_ms.is_some() {
                record.stage = "revoke_adopted".into();
                record.stage_label = "права отозваны".into();
                record.terminal_status = "revoked".into();
                record.needs_human = false;
            } else if outcome.continuation_state.as_deref() == Some("completed") {
                record.stage = "continuation_terminal".into();
                record.stage_label = "продолжение завершено".into();
                record.terminal_status = "continuation_terminal".into();
                record.needs_human = false;
            } else if outcome.result_id.is_some() {
                let delivery = record.delivery_state.clone();
                let result_failed = matches!(record.result_status.as_str(), "failed" | "partial" | "stale_revoked" | "stale_revision");
                record.stage = if result_failed {
                    "failed".into()
                } else if delivery == "continued" {
                    "continuation_terminal".into()
                } else if delivery == "observed" {
                    "output_observed".into()
                } else if delivery == "accepted" {
                    "native_accepted".into()
                } else if delivery == "sending" {
                    "return_sending".into()
                } else if delivery == "pending" {
                    "return_deferred".into()
                } else {
                    "result_ready".into()
                };
                record.stage_label = stage_label(&record.stage).into();
                record.terminal_status = if result_failed { "result_failed".into() } else { "result_terminal".into() };
                record.result_status = outcome.result_status.clone().unwrap_or_else(|| "reported".into());
                record.needs_human = result_failed
                    || !matches!(delivery.as_str(), "continued" | "observed" | "accepted");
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
        let Some(work) = self.state.live_work().cloned() else { return false };
        if self.last_work_poll.elapsed() < WORK_POLL_INTERVAL {
            return false;
        }
        self.last_work_poll = Instant::now();
        match work::inspect_work(&self.home, &work.work_id) {
            Ok(view) => self.apply_control_view(&work.work_id, &view),
            Err(e) => {
                if let Some(record) = self.state.work_mut(&work.work_id) {
                    record.last_error = short_chars(&format!("control observer unavailable: {e}"), 300);
                }
                false
            }
        }
    }

    fn refresh_work_from_control(&mut self, work_id: &str) -> bool {
        match work::inspect_work(&self.home, work_id) {
            Ok(view) => self.apply_control_view(work_id, &view),
            Err(_) => false,
        }
    }

    fn apply_control_view(&mut self, work_id: &str, view: &fractal_control::store::InspectView) -> bool {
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
            MODE_CODEX_DSH_PRIVATE_V1,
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
        let terminal_continuation = continuation.and_then(|c| c.completed_at_ms).is_some();
        let delivery = notification.map(|n| n.state.as_str()).unwrap_or("none");
        let result_failed = matches!(
            result.map(|r| r.status.as_str()),
            Some("failed" | "partial" | "stale_revoked" | "stale_revision")
        );
        let stage = if revoked {
            "revoke_adopted"
        } else if result_failed {
            "failed"
        } else if terminal_continuation {
            "continuation_terminal"
        } else if attempt_unknown {
            "unknown"
        } else if delivery == "observed" {
            "output_observed"
        } else if delivery == "accepted" {
            "native_accepted"
        } else if delivery == "sending" {
            "return_sending"
        } else if delivery == "pending" || delivery == "blocked" {
            "return_deferred"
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
            || terminal_continuation
            || matches!(delivery, "blocked" | "failed" | "superseded" | "unknown");
        let needs_human = matches!(stage, "unknown" | "revoke_requested")
            || matches!(attempt.map(|a| a.state.as_str()), Some("unknown_after_crash" | "unknown" | "timed_out" | "interrupted"))
            || matches!(result.map(|r| r.status.as_str()), Some("partial" | "failed" | "stale_revoked" | "stale_revision"))
            || matches!(delivery, "blocked" | "failed");
        let result_text = result.map(|r| r.text.clone()).unwrap_or_default();
        let newer_than = view.work.created_at_ms as u64;
        let Some(record) = self.state.work_mut(work_id) else {
            return false;
        };
        let before = (
            record.stage.clone(),
            record.result_id.clone(),
            record.notification_id.clone(),
            record.continuation_id.clone(),
            record.terminal_status.clone(),
        );
        record.updated_at_ms = now_ms();
        record.stage = stage.into();
        record.stage_label = stage_label(stage).into();
        record.needs_human = needs_human;
        record.can_inspect = true;
        record.can_revoke = !terminal && !revoked;
        record.can_stop = !terminal && (assignment.is_some() || attempt.is_some());
        record.revoke_adopted_at_ms = view.work.revoked_at_ms.map(|v| v.max(0) as u64);
        if revoked && record.revoke_requested_at_ms.is_none() {
            record.revoke_requested_at_ms = record.revoke_adopted_at_ms;
        }
        record.result_status = result.map(|r| r.status.clone()).unwrap_or_default();
        record.result_text = short_chars(&result_text, 20 * 1024);
        record.result_sha256 = result.map(|r| r.sha256.clone()).unwrap_or_default();
        record.binding_id = binding.map(|b| b.id.clone()).unwrap_or_default();
        record.native_thread_id = binding.map(|b| b.thread_id.clone()).unwrap_or_default();
        record.native_connection_id = binding.map(|b| b.connection_id.clone()).unwrap_or_default();
        record.primary_model_reported = binding.and_then(|b| b.model_reported.clone()).unwrap_or_default();
        record.primary_effort_reported = binding.and_then(|b| b.effort_reported.clone()).unwrap_or_default();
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
            .and_then(|a| a.diagnostic.clone())
            .or_else(|| notification.and_then(|n| n.last_error.clone()))
            .map(|e| short_chars(&e, 400))
            .unwrap_or_default();
        record.facts = facts;
        if terminal && record.terminal_at_ms.is_none() {
            record.terminal_at_ms = Some(now_ms());
            record.terminal_status = if revoked {
                "revoked".into()
            } else if terminal_continuation {
                "continuation_terminal".into()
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
        let after = (
            record.stage.clone(),
            record.result_id.clone(),
            record.notification_id.clone(),
            record.continuation_id.clone(),
            record.terminal_status.clone(),
        );
        if before != after {
            self.dirty = true;
            return true;
        }
        // Facts/time can change even when the tuple does not.
        true
    }
}

fn stage_label(stage: &str) -> &'static str {
    match stage {
        "issued" => "выдано",
        "assignment_accepted" => "поручение принято",
        "worker_running" => "dsh работает",
        "result_ready" => "результат получен",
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

