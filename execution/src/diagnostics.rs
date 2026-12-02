//! Bounded, allowlisted diagnostics for the native CLI transports.
//!
//! The native CLIs are external processes. Their stdout/stderr and protocol
//! payloads are untrusted: they may contain credentials, file paths, prompts or
//! arbitrary service text. This module therefore has no field for a raw
//! line/message. A diagnostic is built from a fixed enum vocabulary, the
//! provider/stage/source enums, a small set of numeric codes, counters, and a
//! measured duration. Truncation and regex redaction are not used as a safety
//! boundary; unsupported text simply never reaches this representation.
//!
//! The UI keeps a fixed-size history and writes one bounded snapshot
//! (`home/diagnostics/recent.json`) so a later failure can be inspected without
//! enabling the opt-in raw debug log. Snapshot writes are best effort and never
//! block native work.

use serde::Serialize;
use std::cell::Cell;
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub const SCHEMA: &str = "fractal.window.diagnostics.v1";
pub const HISTORY_CAP: usize = 32;
pub const STAGE_CAP: usize = 8;
pub const SNAPSHOT_MAX_BYTES: usize = 24 * 1024;
pub const SNAPSHOT_DIR: &str = "diagnostics";
pub const SNAPSHOT_FILE: &str = "recent.json";
/// Backend → UI diagnostic mailbox. Native RPC events do not use this queue.
pub const UI_DIAG_CAPACITY: usize = 32;
/// Fixed allowlisted fact. It never includes an OS error, path, or native text.
pub const SNAPSHOT_FAULT_LABEL: &str = "снимок диагностики не записан";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Spawn,
    Handshake,
    Catalog,
    Session,
    Turn,
    Unknown,
}

impl Stage {
    pub fn label(self) -> &'static str {
        match self {
            Stage::Spawn => "spawn",
            Stage::Handshake => "handshake",
            Stage::Catalog => "catalog",
            Stage::Session => "session",
            Stage::Turn => "turn",
            Stage::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Spawn,
    Stdin,
    Stdout,
    Stderr,
    Rpc,
    NativeEvent,
    Eof,
    Exit,
    Unknown,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::Spawn => "spawn",
            Source::Stdin => "stdin",
            Source::Stdout => "stdout",
            Source::Stderr => "stderr",
            Source::Rpc => "rpc",
            Source::NativeEvent => "native event",
            Source::Eof => "eof",
            Source::Exit => "exit",
            Source::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    SpawnFailed,
    WriteFailed,
    ReadFailed,
    ProtocolInvalid,
    RecordLimit,
    ServiceOutput,
    AuthError,
    AccessDenied,
    Retry,
    RpcError,
    Eof,
    Exit,
    QueueLoss,
    Stage,
    Unknown,
}

impl Kind {
    pub fn severity(self) -> Severity {
        match self {
            Kind::SpawnFailed
            | Kind::WriteFailed
            | Kind::ReadFailed
            | Kind::ProtocolInvalid
            | Kind::RecordLimit
            | Kind::AuthError
            | Kind::AccessDenied
            | Kind::RpcError => Severity::Error,
            Kind::Retry => Severity::Service,
            Kind::Eof | Kind::Exit | Kind::Unknown => Severity::Unknown,
            Kind::ServiceOutput | Kind::QueueLoss | Kind::Stage => Severity::Info,
        }
    }

    /// A service/stderr fact or a bookkeeping entry is not a user-visible
    /// alarm. Everything else is a real current cause until a recovery event
    /// clears it.
    pub fn is_cause(self) -> bool {
        !matches!(
            self,
            Kind::ServiceOutput | Kind::QueueLoss | Kind::Stage
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Service,
    Error,
    Unknown,
}

#[derive(Clone, Debug, Serialize)]
pub struct Diagnostic {
    pub schema: &'static str,
    pub seq: u64,
    /// Monotonic milliseconds since the backend thread started.
    pub at_ms: u64,
    pub provider: String,
    pub epoch: u64,
    /// Only set when the request/notification context proves the attempt.
    pub attempt: Option<String>,
    /// A request had no proven current turn origin, or its origin was retired.
    /// Keep the fact in history instead of making it a current global alarm.
    pub history_only: bool,
    pub stage: Stage,
    pub source: Source,
    pub kind: Kind,
    pub severity: Severity,
    /// A known numeric protocol/HTTP/process code. Never text.
    pub code: Option<i32>,
    /// True only when the native protocol explicitly declared a retry.
    pub retrying: bool,
    /// Measured adapter boundary for `Kind::Stage`.
    pub duration_ms: Option<u64>,
    /// Whether the measured stage boundary was reached (`false` for a failed
    /// attempt) for `Kind::Stage`.
    pub completed: Option<bool>,
    /// Count of affected lines/records, when the category has a count.
    pub lines: Option<u64>,
    /// Count of discarded bytes, when the category has a byte count.
    pub bytes: Option<u64>,
    /// Honest loss counter for dropped queue/history records.
    pub lost: Option<u64>,
}

impl Diagnostic {
    pub fn new(provider: &str, epoch: u64) -> Self {
        let provider = safe_provider(provider);
        Self {
            schema: SCHEMA,
            seq: 0,
            at_ms: 0,
            provider,
            epoch,
            attempt: None,
            history_only: false,
            stage: Stage::Unknown,
            source: Source::Unknown,
            kind: Kind::Unknown,
            severity: Severity::Unknown,
            code: None,
            retrying: false,
            duration_ms: None,
            completed: None,
            lines: None,
            bytes: None,
            lost: None,
        }
    }

    pub fn set_kind(&mut self, kind: Kind) -> &mut Self {
        self.kind = kind;
        self.severity = kind.severity();
        self
    }

    /// User-facing safe summary. It contains only fixed labels and numeric
    /// counters; no native text can enter this string.
    pub fn summary(&self) -> String {
        let provider = provider_label(&self.provider);
        let mut out = String::new();
        let _ = write!(out, "{provider}: ");
        match self.kind {
            Kind::SpawnFailed => {
                let _ = write!(out, "не удалось запустить native CLI · этап {}", self.stage.label());
            }
            Kind::WriteFailed => {
                let _ = write!(
                    out,
                    "не удалось записать в stdin native CLI · этап {}",
                    self.stage.label()
                );
            }
            Kind::ReadFailed => {
                let _ = write!(
                    out,
                    "ошибка чтения {} native CLI · этап {}",
                    self.source.label(),
                    self.stage.label()
                );
            }
            Kind::ProtocolInvalid => {
                let _ = write!(
                    out,
                    "некорректный вывод native CLI · {} · детали исключены",
                    self.source.label()
                );
                if self.lines.unwrap_or(0) > 0 {
                    let _ = write!(out, " · строк: {}", self.lines.unwrap_or(0));
                }
                if self.bytes.unwrap_or(0) > 0 {
                    let _ = write!(out, " · отброшено байт: {}", self.bytes.unwrap_or(0));
                }
            }
            Kind::RecordLimit => {
                let _ = write!(out,
                    "запись stdout превысила локальный предел адаптера; подключение прервано, исход неизвестен");
                if let Some(bytes) = self.bytes {
                    let _ = write!(out, " · байт: {bytes}");
                }
            }
            Kind::ServiceOutput => {
                let _ = write!(
                    out,
                    "служебный вывод · {} · детали исключены (не ошибка)",
                    self.source.label()
                );
                if self.lines.unwrap_or(0) > 0 {
                    let _ = write!(out, " · строк: {}", self.lines.unwrap_or(0));
                }
                if self.bytes.unwrap_or(0) > 0 {
                    let _ = write!(out, " · байт: {}", self.bytes.unwrap_or(0));
                }
            }
            Kind::AuthError => {
                let _ = write!(
                    out,
                    "auth error{} · этап {} · повтор: {}",
                    code_suffix(self.code),
                    self.stage.label(),
                    if self.retrying { "заявлен" } else { "не подтверждён" }
                );
            }
            Kind::AccessDenied => {
                let _ = write!(
                    out,
                    "доступ отклонён{} · этап {}",
                    code_suffix(self.code),
                    self.stage.label()
                );
            }
            Kind::Retry => {
                let _ = write!(
                    out,
                    "native CLI заявил повтор · этап {} · причина не раскрыта",
                    self.stage.label()
                );
            }
            Kind::RpcError => {
                let _ = write!(
                    out,
                    "ошибка протокола native CLI{} · этап {} · детали исключены",
                    code_suffix(self.code),
                    self.stage.label()
                );
            }
            Kind::Eof => {
                let _ = write!(
                    out,
                    "поток native CLI завершился (EOF) · этап {}",
                    self.stage.label()
                );
                if self.stage == Stage::Turn {
                    out.push_str(" · исход хода неизвестен");
                }
            }
            Kind::Exit => {
                if let Some(code) = self.code {
                    let _ = write!(out, "процесс native CLI завершился · код {code}");
                } else {
                    let _ = write!(out, "процесс native CLI завершился · код неизвестен");
                }
            }
            Kind::QueueLoss => {
                let _ = write!(
                    out,
                    "диагностическая очередь переполнена · потеряно записей: {}",
                    self.lost.unwrap_or(0)
                );
            }
            Kind::Stage => {
                let _ = write!(
                    out,
                    "этап {}{}",
                    self.stage.label(),
                    if let Some(ms) = self.duration_ms {
                        format!(": {ms} мс")
                    } else {
                        String::new()
                    }
                );
                if self.completed == Some(false) {
                    let _ = write!(out, " · граница не завершена");
                } else {
                    let _ = write!(out, " · измеренная граница адаптера");
                }
            }
            Kind::Unknown => {
                let _ = write!(
                    out,
                    "неизвестное состояние native CLI · {} · этап {} · детали исключены",
                    self.source.label(),
                    self.stage.label()
                );
            }
        }
        out
    }
}

fn code_suffix(code: Option<i32>) -> String {
    match code {
        Some(code) => format!(" (код {code})"),
        None => String::new(),
    }
}

/// The provider is part of the safe allowlist too; an unexpected value is not
/// stored.
pub fn safe_provider(provider: &str) -> String {
    match provider {
        "codex" | "grok" | "dsh" | "mlai" => provider.to_string(),
        _ => "native".to_string(),
    }
}

fn provider_label(provider: &str) -> &'static str {
    match provider {
        "codex" => "Codex",
        "grok" => "Grok",
        "dsh" => "dsh",
        "mlai" => "ML.AI",
        _ => "Native CLI",
    }
}

/// A stage sample is a measured adapter interval between two real received
/// boundaries. It is not a provider/network latency measurement and the
/// intervals are not additive across providers.
pub fn stage_sample(
    provider: &str,
    epoch: u64,
    stage: Stage,
    duration: std::time::Duration,
    attempt: Option<String>,
    completed: bool,
) -> Diagnostic {
    let mut d = Diagnostic::new(provider, epoch);
    d.stage = stage;
    d.source = Source::NativeEvent;
    d.set_kind(Kind::Stage);
    d.attempt = attempt;
    d.duration_ms = Some(duration.as_millis().min(u64::MAX as u128) as u64);
    d.completed = Some(completed);
    d
}

#[derive(Serialize)]
struct Snapshot<'a> {
    schema: &'static str,
    saved_at_ms: u64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    events: Vec<&'a Diagnostic>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    stages: Vec<&'a Diagnostic>,
    history_dropped: u64,
    queue_lost: u64,
}

/// Serialize one bounded snapshot. The newest entries are kept. This does not
/// touch the filesystem.
pub fn render_snapshot(
    events: &VecDeque<Diagnostic>,
    stages: &VecDeque<Diagnostic>,
    history_dropped: u64,
    queue_lost: u64,
    saved_at_ms: u64,
) -> io::Result<Vec<u8>> {
    let mut keep = events.len();
    let mut stages_keep = stages.len();
    loop {
        let snap = Snapshot {
            schema: SCHEMA,
            saved_at_ms,
            events: events.iter().skip(events.len() - keep).collect(),
            stages: stages.iter().skip(stages.len() - stages_keep).collect(),
            history_dropped,
            queue_lost,
        };
        let bytes = serde_json::to_vec_pretty(&snap).map_err(io::Error::other)?;
        if bytes.len() <= SNAPSHOT_MAX_BYTES || (keep == 0 && stages_keep == 0) {
            return Ok(bytes);
        }
        if keep > 0 {
            keep -= 1;
        } else if stages_keep > 0 {
            stages_keep -= 1;
        }
        // The loop is bounded: keep/stages_keep only decrease and the terminal
        // condition above always fires.
    }
}

fn commit_snapshot_file(home: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = home.join(SNAPSHOT_DIR);
    fs::create_dir_all(&dir)?;
    let path = dir.join(SNAPSHOT_FILE);
    let tmp = dir.join(format!("{SNAPSHOT_FILE}.tmp"));
    fs::write(&tmp, bytes)?;
    if let Err(err) = fs::rename(&tmp, &path) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

/// Write the single bounded diagnostics snapshot. I/O failure is returned to
/// the caller and is never announced as a successful save.
#[cfg_attr(not(test), allow(dead_code))]
pub fn save_snapshot(
    home: &Path,
    events: &VecDeque<Diagnostic>,
    stages: &VecDeque<Diagnostic>,
    history_dropped: u64,
    queue_lost: u64,
    saved_at_ms: u64,
) -> io::Result<()> {
    let bytes = render_snapshot(events, stages, history_dropped, queue_lost, saved_at_ms)?;
    commit_snapshot_file(home, &bytes)
}

/// What the UI may show after a snapshot attempt. The worker never includes
/// the filesystem error text: paths and OS messages stay out of the product.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapNote {
    Saved,
    Failed,
}

pub trait SnapshotCommit: Send + Sync {
    fn commit(&self, bytes: &[u8]) -> io::Result<()>;
}

struct FsCommit {
    home: PathBuf,
}

impl SnapshotCommit for FsCommit {
    fn commit(&self, bytes: &[u8]) -> io::Result<()> {
        commit_snapshot_file(&self.home, bytes)
    }
}

#[derive(Default)]
struct SnapshotState {
    pending: Option<Vec<u8>>,
    working: bool,
    note: Option<SnapNote>,
    stopping: bool,
}

#[derive(Default)]
struct SnapshotShared {
    state: Mutex<SnapshotState>,
    changed: Condvar,
}

/// One active commit and one newest pending snapshot. The filesystem never
/// runs while the mailbox mutex is held, and an old pending request cannot
/// overtake a newer queued request because there is only one pending slot.
pub struct SnapshotWorker {
    shared: Arc<SnapshotShared>,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl SnapshotWorker {
    pub fn fs(home: PathBuf) -> Self {
        Self::start(Arc::new(FsCommit { home }))
    }

    #[cfg(test)]
    pub fn with_commit(commit: Arc<dyn SnapshotCommit>) -> Self {
        Self::start(commit)
    }

    fn start(commit: Arc<dyn SnapshotCommit>) -> Self {
        let shared = Arc::new(SnapshotShared::default());
        let worker = shared.clone();
        let join = thread::Builder::new()
            .name("fractal-diag-snapshot".into())
            .spawn(move || snapshot_loop(worker, commit))
            .expect("snapshot worker thread");
        Self { shared, join: Mutex::new(Some(join)) }
    }

    pub fn submit(&self, bytes: Vec<u8>) {
        let mut state = self.shared.state.lock().unwrap_or_else(|err| err.into_inner());
        if state.stopping || bytes.len() > SNAPSHOT_MAX_BYTES {
            state.note = Some(SnapNote::Failed);
            return;
        }
        state.pending = Some(bytes);
        self.shared.changed.notify_all();
    }

    pub fn poll_note(&self) -> Option<SnapNote> {
        self.shared.state.lock().unwrap_or_else(|err| err.into_inner()).note.take()
    }

    #[cfg(test)]
    pub fn wait_idle(&self, timeout: Duration) -> bool {
        let started = Instant::now();
        let mut state = self.shared.state.lock().unwrap_or_else(|err| err.into_inner());
        while state.working || state.pending.is_some() {
            let remaining = timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                return false;
            }
            let (next, result) = self.shared.changed.wait_timeout(state, remaining)
                .unwrap_or_else(|err| err.into_inner());
            state = next;
            if result.timed_out() && (state.working || state.pending.is_some()) {
                return false;
            }
        }
        true
    }

    /// A kernel write cannot be cancelled here. Stop new work and join only
    /// when finished, with at most 200ms of grace for a normal active commit.
    pub fn shutdown(&self) {
        {
            let mut state = self.shared.state.lock().unwrap_or_else(|err| err.into_inner());
            state.stopping = true;
            self.shared.changed.notify_all();
        }
        let handle = self.join.lock().unwrap_or_else(|err| err.into_inner()).take();
        if let Some(handle) = handle {
            let deadline = Instant::now() + Duration::from_millis(200);
            while !handle.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            if handle.is_finished() {
                let _ = handle.join();
            } else {
                // Finish only the already active kernel write after the grace;
                // do not start another pending write when it finally returns.
                self.shared.state.lock().unwrap_or_else(|err| err.into_inner()).pending = None;
            }
        }
    }
}

impl Drop for SnapshotWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn snapshot_loop(shared: Arc<SnapshotShared>, commit: Arc<dyn SnapshotCommit>) {
    loop {
        let bytes = {
            let mut state = shared.state.lock().unwrap_or_else(|err| err.into_inner());
            while state.pending.is_none() && !state.stopping {
                state = shared.changed.wait(state).unwrap_or_else(|err| err.into_inner());
            }
            if state.stopping && state.pending.is_none() {
                return;
            }
            state.working = true;
            state.pending.take().expect("pending snapshot")
        };
        // The mutex guard above has ended before arbitrary filesystem work.
        let note = if commit.commit(&bytes).is_ok() { SnapNote::Saved } else { SnapNote::Failed };
        let mut state = shared.state.lock().unwrap_or_else(|err| err.into_inner());
        state.working = false;
        state.note = Some(note);
        shared.changed.notify_all();
    }
}

#[derive(Default)]
struct DiagOverflow {
    lost: u64,
    latest: Option<Diagnostic>,
    cause: Option<Diagnostic>,
}

/// Non-blocking diagnostic sender. A full mailbox keeps the newest event in
/// one service slot and one current-cause slot, with replacement counts.
pub struct DiagSender {
    tx: SyncSender<Diagnostic>,
    overflow: Arc<Mutex<DiagOverflow>>,
    side_lost: Arc<AtomicU64>,
}

pub struct DiagInbox {
    rx: Receiver<Diagnostic>,
    capacity: usize,
    last_cause: Cell<Option<u64>>,
    overflow: Arc<Mutex<DiagOverflow>>,
    side_lost: Arc<AtomicU64>,
}

pub struct DiagBatch {
    pub events: Vec<Diagnostic>,
    pub lost: u64,
}

pub fn diag_bus(capacity: usize) -> (DiagSender, DiagInbox) {
    let capacity = capacity.max(1);
    let (tx, rx) = mpsc::sync_channel(capacity);
    let overflow = Arc::new(Mutex::new(DiagOverflow::default()));
    let side_lost = Arc::new(AtomicU64::new(0));
    (
        DiagSender {
            tx,
            overflow: overflow.clone(),
            side_lost: side_lost.clone(),
        },
        DiagInbox {
            rx,
            capacity,
            last_cause: Cell::new(None),
            overflow,
            side_lost,
        },
    )
}

impl DiagSender {
    pub fn push(&self, event: Diagnostic) {
        match self.tx.try_send(event) {
            Ok(()) => {}
            Err(TrySendError::Full(event)) => match self.overflow.try_lock() {
                Ok(mut slot) => {
                    let previous = if event.kind.is_cause() && !event.history_only {
                        slot.cause.replace(event)
                    } else {
                        slot.latest.replace(event)
                    };
                    if previous.is_some() {
                        slot.lost = slot.lost.saturating_add(1);
                    }
                }
                Err(_) => {
                    self.side_lost.fetch_add(1, Ordering::Relaxed);
                }
            },
            Err(TrySendError::Disconnected(_)) => {}
        }
    }
}

impl DiagInbox {
    pub fn poll(&self) -> DiagBatch {
        let mut events = Vec::with_capacity(self.capacity + 2);
        // A continuing producer must not turn a poll into an unbounded UI loop.
        for _ in 0..self.capacity {
            match self.rx.try_recv() {
                Ok(event) => events.push(event),
                Err(_) => break,
            }
        }
        let (latest, cause, mut lost) = match self.overflow.try_lock() {
            Ok(mut slot) => (slot.latest.take(), slot.cause.take(), std::mem::take(&mut slot.lost)),
            Err(_) => (None, None, 0),
        };
        events.extend(latest);
        events.extend(cause);
        events.sort_by_key(|event| event.seq);
        // A delayed overflow cause cannot replace a newer cause already seen.
        // Informational records do not advance this watermark: they must not
        // make an as-yet unread current auth/error cause disappear.
        events.retain(|event| {
            if !event.kind.is_cause() || event.history_only {
                return true;
            }
            if self.last_cause.get().is_some_and(|seq| event.seq <= seq) {
                lost = lost.saturating_add(1);
                return false;
            }
            self.last_cause.set(Some(event.seq));
            true
        });
        DiagBatch { events, lost: lost.saturating_add(self.side_lost.swap(0, Ordering::Relaxed)) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sol_service_flood_keeps_the_latest_unread_system_cause() {
        let (tx, rx) = diag_bus(4);
        for seq in 0..1_000u64 {
            let mut event = Diagnostic::new("codex", 1);
            event.seq = seq;
            event.set_kind(if seq == 4 { Kind::AuthError } else if seq % 2 == 0 {
                Kind::RpcError
            } else { Kind::ServiceOutput });
            event.history_only = seq != 4 && seq % 2 == 0;
            tx.push(event);
        }
        let batch = rx.poll();
        assert!(batch.events.len() <= 6);
        assert_eq!(batch.events.len() as u64 + batch.lost, 1_000);
        assert!(batch.events.iter().any(|event| event.kind == Kind::AuthError),
            "benign service output displaced the unread current system cause");
    }

    #[test]
    fn sol_concurrent_mailbox_polls_have_a_fixed_budget_and_honest_total() {
        let (tx, rx) = diag_bus(UI_DIAG_CAPACITY);
        let producer = thread::spawn(move || {
            for seq in 0..50_000u64 {
                let mut event = Diagnostic::new("codex", 1);
                event.seq = seq;
                event.set_kind(Kind::ServiceOutput);
                tx.push(event);
            }
        });
        let mut total = 0u64;
        loop {
            let batch = rx.poll();
            assert!(batch.events.len() <= UI_DIAG_CAPACITY + 2);
            total += batch.events.len() as u64 + batch.lost;
            if producer.is_finished() && batch.events.is_empty() && batch.lost == 0 {
                break;
            }
            thread::yield_now();
        }
        producer.join().unwrap();
        assert_eq!(total, 50_000);
    }

    struct MonotonicCommit {
        latest: AtomicU64,
        rewound: std::sync::atomic::AtomicBool,
    }

    impl SnapshotCommit for MonotonicCommit {
        fn commit(&self, bytes: &[u8]) -> io::Result<()> {
            let seq = u64::from_le_bytes(bytes.try_into().unwrap());
            if seq < self.latest.swap(seq, Ordering::SeqCst) {
                self.rewound.store(true, Ordering::SeqCst);
            }
            Ok(())
        }
    }

    #[test]
    fn sol_coalesced_snapshot_never_rewinds_and_keeps_the_newest_request() {
        let commit = Arc::new(MonotonicCommit {
            latest: AtomicU64::new(0),
            rewound: std::sync::atomic::AtomicBool::new(false),
        });
        let worker = SnapshotWorker::with_commit(commit.clone());
        for seq in 0..20_000u64 {
            worker.submit(seq.to_le_bytes().to_vec());
            if seq % 32 == 0 { thread::yield_now(); }
        }
        assert!(worker.wait_idle(Duration::from_secs(3)));
        assert!(!commit.rewound.load(Ordering::SeqCst), "an older snapshot overtook a newer one");
        assert_eq!(commit.latest.load(Ordering::SeqCst), 19_999);
        assert_eq!(worker.poll_note(), Some(SnapNote::Saved));
    }

    #[test]
    fn sol_normal_shutdown_flushes_the_latest_pending_snapshot() {
        let commit = Arc::new(MonotonicCommit {
            latest: AtomicU64::new(0),
            rewound: std::sync::atomic::AtomicBool::new(false),
        });
        let worker = SnapshotWorker::with_commit(commit.clone());
        for seq in 1..=1_000u64 {
            worker.submit(seq.to_le_bytes().to_vec());
        }
        worker.shutdown();
        assert_eq!(commit.latest.load(Ordering::SeqCst), 1_000);
        assert!(!commit.rewound.load(Ordering::SeqCst));
    }

    #[test]
    fn summary_uses_only_allowlisted_vocabulary_and_counts() {
        let mut d = Diagnostic::new("codex", 2);
        d.stage = Stage::Turn;
        d.source = Source::NativeEvent;
        d.set_kind(Kind::AuthError);
        d.code = Some(401);
        d.retrying = true;
        let text = d.summary();
        assert!(text.contains("auth error"));
        assert!(text.contains("401"));
        assert!(text.contains("повтор: заявлен"));
        assert!(text.contains("turn"));
        assert!(!text.contains("http"));
    }

    #[test]
    fn service_output_is_not_an_error() {
        let mut d = Diagnostic::new("dsh", 1);
        d.stage = Stage::Unknown;
        d.source = Source::Stderr;
        d.set_kind(Kind::ServiceOutput);
        d.lines = Some(3);
        assert_eq!(d.severity, Severity::Info);
        assert!(!d.kind.is_cause());
        assert!(d.summary().contains("не ошибка"));
    }

    #[test]
    fn unexpected_provider_is_not_stored() {
        assert_eq!(safe_provider("codex"), "codex");
        assert_eq!(safe_provider("secret-provider"), "native");
    }

    #[test]
    fn snapshot_io_failure_is_returned_not_hidden() {
        let home = std::env::temp_dir().join(crate::model::new_id("diag-io"));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join(SNAPSHOT_DIR), b"blocked").unwrap();
        let events = VecDeque::new();
        let stages = VecDeque::new();
        assert!(save_snapshot(&home, &events, &stages, 0, 0, 1).is_err());
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn snapshot_keeps_the_newest_bounded_history() {
        let home = std::env::temp_dir().join(crate::model::new_id("diag-bound"));
        std::fs::create_dir_all(&home).unwrap();
        let mut events = VecDeque::new();
        for i in 0..(HISTORY_CAP + 8) {
            let mut event = Diagnostic::new("codex", 1);
            event.seq = i as u64;
            event.stage = Stage::Turn;
            event.source = Source::Rpc;
            event.attempt = Some("a".repeat(2000));
            event.set_kind(Kind::RpcError);
            event.code = Some(-32601);
            events.push_back(event);
        }
        let stages = VecDeque::new();
        save_snapshot(&home, &events, &stages, 8, 3, 1).unwrap();
        let bytes = std::fs::read(home.join(SNAPSHOT_DIR).join(SNAPSHOT_FILE)).unwrap();
        assert!(bytes.len() <= SNAPSHOT_MAX_BYTES);
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let kept = value["events"].as_array().unwrap();
        assert!(!kept.is_empty());
        assert!(kept.len() < HISTORY_CAP + 8);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn diagnostic_bus_keeps_a_finite_backlog_and_an_honest_loss_count() {
        let (tx, rx) = diag_bus(UI_DIAG_CAPACITY);
        let started = std::time::Instant::now();
        for i in 0..10_000u64 {
            let mut event = Diagnostic::new("codex", 1);
            event.seq = i;
            event.set_kind(if i + 1 == 10_000 {
                Kind::AuthError
            } else {
                Kind::ServiceOutput
            });
            tx.push(event);
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        let batch = rx.poll();
        assert!(batch.events.len() <= UI_DIAG_CAPACITY + 2, "{}", batch.events.len());
        assert_eq!(
            batch.events.len() as u64 + batch.lost,
            10_000,
            "delivered {} lost {}",
            batch.events.len(),
            batch.lost
        );
        assert!(batch.lost > 0);
        assert!(batch.events.iter().any(|event| event.kind == Kind::AuthError && event.seq == 9_999));
    }

    struct CountingCommit {
        calls: AtomicU64,
        fail: bool,
    }

    impl SnapshotCommit for CountingCommit {
        fn commit(&self, _bytes: &[u8]) -> io::Result<()> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.fail {
                Err(io::Error::other("synthetic snapshot failure"))
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn snapshot_worker_coalesces_failures_without_writing_the_error_again() {
        let commit = Arc::new(CountingCommit { calls: AtomicU64::new(0), fail: true });
        let worker = SnapshotWorker::with_commit(commit.clone());
        for i in 0..40u8 {
            worker.submit(vec![i]);
        }
        assert!(worker.wait_idle(std::time::Duration::from_secs(2)));
        let calls = commit.calls.load(Ordering::SeqCst);
        assert!(calls >= 1 && calls <= 40, "{calls}");
        assert_eq!(worker.poll_note(), Some(SnapNote::Failed));
        std::thread::sleep(std::time::Duration::from_millis(40));
        assert_eq!(commit.calls.load(Ordering::SeqCst), calls);
    }

    struct HoldCommit {
        hold: Mutex<bool>,
        cv: std::sync::Condvar,
        entered: std::sync::Condvar,
        inside: Mutex<bool>,
    }

    impl SnapshotCommit for HoldCommit {
        fn commit(&self, _bytes: &[u8]) -> io::Result<()> {
            let mut inside = self.inside.lock().unwrap();
            *inside = true;
            self.entered.notify_all();
            drop(inside);
            let mut hold = self.hold.lock().unwrap();
            while *hold {
                hold = self.cv.wait(hold).unwrap();
            }
            Ok(())
        }
    }

    #[test]
    fn snapshot_shutdown_returns_while_a_commit_is_blocked() {
        let gate = Arc::new(HoldCommit {
            hold: Mutex::new(true),
            cv: std::sync::Condvar::new(),
            entered: std::sync::Condvar::new(),
            inside: Mutex::new(false),
        });
        let worker = SnapshotWorker::with_commit(gate.clone());
        worker.submit(b"{}".to_vec());
        let start_wait = std::time::Instant::now();
        let mut inside = gate.inside.lock().unwrap();
        while !*inside {
            assert!(start_wait.elapsed() < std::time::Duration::from_secs(2));
            inside = gate.entered.wait(inside).unwrap();
        }
        drop(inside);
        let submit_started = Instant::now();
        for seq in 0..1_000u64 {
            worker.submit(seq.to_le_bytes().to_vec());
        }
        assert!(submit_started.elapsed() < Duration::from_millis(500),
            "snapshot submit waited for a blocked filesystem commit");
        let started = std::time::Instant::now();
        worker.shutdown();
        assert!(started.elapsed() < std::time::Duration::from_millis(500));
        *gate.hold.lock().unwrap() = false;
        gate.cv.notify_all();
        std::thread::sleep(std::time::Duration::from_millis(50));
    }

    #[test]
    fn snapshot_worker_replaces_one_file_on_a_normal_sink() {
        let home = std::env::temp_dir().join(format!("fractal-snap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let worker = SnapshotWorker::fs(home.clone());
        let events = VecDeque::new();
        let stages = VecDeque::new();
        worker.submit(render_snapshot(&events, &stages, 0, 0, 7).unwrap());
        assert!(worker.wait_idle(std::time::Duration::from_secs(2)));
        assert_eq!(worker.poll_note(), Some(SnapNote::Saved));
        let path = home.join(SNAPSHOT_DIR).join(SNAPSHOT_FILE);
        let tmp = home.join(SNAPSHOT_DIR).join(format!("{SNAPSHOT_FILE}.tmp"));
        assert!(path.is_file());
        assert!(!tmp.exists());
        let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(value["schema"], SCHEMA);
        assert_eq!(value["saved_at_ms"], 7);
        drop(worker);
        let _ = std::fs::remove_dir_all(&home);
    }
}
