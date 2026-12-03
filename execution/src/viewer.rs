//! Bounded viewer lanes. No pipe wait runs on the renderer thread.
//!
//! Ordinary/query work keeps the caller's [`Client`]. Exact Stop, permission,
//! work stop, revoke and shutdown use a second attached client. `send` reserves
//! a reply slot and admits directly onto that lane. `Ok` means this process
//! accepted the command into that finite lane, not that the host or a native
//! adapter finished it. A full or closed lane returns before admission.
//!
//! Each accepted command keeps its own correlated result. The worker can always
//! deliver that result without blocking, including when the consumer is behind
//! and when the lane fails. Snapshot faults use one extra reserved slot and do
//! not replace those results. A failed call is not retried. Drop retires the
//! workers without joining them and without sending shutdown.

use crate::ipc::Client;
use crate::model::new_id;
use crate::protocol::{
    CommandEnvelope, Snapshot, WireReply, OP_CHAT_PERMISSION, OP_CHAT_STOP, OP_SHUTDOWN, OP_SNAPSHOT,
    OP_TERMINAL_CLOSE, OP_TERMINAL_WRITE, OP_TERMINAL_BACKGROUND, OP_TERMINAL_TERMINATE, OP_WINDOW_CLOSE,
    OP_WORK_REVOKE, OP_WORK_STOP, PROTOCOL,
};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

const LANE_CAPACITY: usize = 8;
const REPLY_BOUND: usize = LANE_CAPACITY + 1;
const IDLE_POLL: Duration = Duration::from_millis(250);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);

const ORDINARY_CLOSED: &str = "viewer detached; request outcome unknown, reattach before a new intent";
const ORDINARY_FULL: &str = "viewer command queue full; command was not admitted";
const CONTROL_CLOSED: &str = "viewer control lane detached; request outcome unknown, reattach before a new intent";
const CONTROL_FULL: &str = "viewer control lane full; command was not admitted";

pub struct Reply {
    pub command: CommandEnvelope,
    pub result: Result<WireReply, String>,
}

/// Minimal transport seam at the Viewer boundary. Production uses the IPC
/// [`Client`]; an in-process test can drive the same lanes and the same
/// production handlers with a recording transport instead of a named pipe.
#[doc(hidden)]
pub trait ViewerTransport: Send {
    fn call(&self, command: CommandEnvelope, timeout: Duration) -> std::io::Result<WireReply>;
}

impl ViewerTransport for Client {
    fn call(&self, command: CommandEnvelope, timeout: Duration) -> std::io::Result<WireReply> {
        Client::call(self, command, timeout)
    }
}

enum Delivered {
    Exact(Reply),
    Fault(Reply),
}

struct LaneGate {
    open: bool,
    outstanding: usize,
    replies: VecDeque<Delivered>,
    fault_used: bool,
    invariant: Option<String>,
}

struct Lane {
    jobs: mpsc::SyncSender<CommandEnvelope>,
    gate: Arc<Mutex<LaneGate>>,
    broken: Arc<AtomicBool>,
    closed_error: &'static str,
    full_error: &'static str,
}

pub struct Viewer {
    ordinary: Lane,
    control: Lane,
    latest: Arc<Mutex<Option<Snapshot>>>,
    stop: Arc<AtomicBool>,
    pub host_epoch: u64,
    pub host_executable: Option<std::path::PathBuf>,
}

#[cfg(test)]
thread_local! {
    static COMMAND_TIMEOUT_MS: std::cell::Cell<Option<u64>> = std::cell::Cell::new(None);
}

fn configured_command_timeout() -> Duration {
    #[cfg(test)]
    {
        if let Some(millis) = COMMAND_TIMEOUT_MS.with(|cell| cell.get()) {
            if millis > 0 {
                return Duration::from_millis(millis);
            }
        }
    }
    COMMAND_TIMEOUT
}

#[cfg(test)]
fn set_command_timeout_ms(value: Option<u64>) {
    COMMAND_TIMEOUT_MS.with(|cell| cell.set(value));
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

fn is_control(op: &str) -> bool {
    matches!(op, OP_CHAT_STOP | OP_CHAT_PERMISSION | OP_WORK_STOP | OP_WORK_REVOKE | OP_SHUTDOWN | OP_TERMINAL_WRITE | OP_TERMINAL_CLOSE | OP_TERMINAL_BACKGROUND | OP_TERMINAL_TERMINATE | OP_WINDOW_CLOSE)
}

fn epoch_label(epoch: Option<u64>) -> String {
    match epoch {
        Some(epoch) => epoch.to_string(),
        None => "unset".into(),
    }
}

fn sanitize_public(text: &str) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        if out.len() >= 120 {
            break;
        }
        if ch.is_control() {
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    out.trim().to_string()
}

fn io_cause(error: &std::io::Error) -> String {
    let text = error.to_string();
    const ALLOWED: &[&str] = &[
        "host reply timed out",
        "host closed",
        "host epoch changed; reset required",
        "client is detached; reattach before issuing a new command",
        "host epoch missing",
        "host home mismatch; attach refused",
        "host peer user/logon identity mismatch",
    ];
    if ALLOWED.contains(&text.as_str()) {
        return text;
    }
    match error.kind() {
        std::io::ErrorKind::TimedOut => "host reply timed out".into(),
        std::io::ErrorKind::UnexpectedEof
        | std::io::ErrorKind::BrokenPipe
        | std::io::ErrorKind::ConnectionReset
        | std::io::ErrorKind::ConnectionAborted => "host closed".into(),
        std::io::ErrorKind::PermissionDenied => "host refused".into(),
        std::io::ErrorKind::NotFound => "host pipe unavailable".into(),
        std::io::ErrorKind::InvalidData => "host reply invalid".into(),
        _ => "lane io failed".into(),
    }
}

fn inflight_error(command: &CommandEnvelope, error: &std::io::Error) -> String {
    format!(
        "possibly sent; outcome unknown; no retry; request {} op {} host_epoch {} cause {}",
        command.request_id,
        command.op,
        epoch_label(command.expected_epoch),
        io_cause(error),
    )
}

fn not_submitted_error(command: &CommandEnvelope) -> String {
    format!(
        "not submitted; lane closed before host call; no retry; request {} op {} host_epoch {}",
        command.request_id,
        command.op,
        epoch_label(command.expected_epoch),
    )
}

fn fault_reply(request_id: &str, host_epoch: u64, message: String) -> Reply {
    Reply {
        command: CommandEnvelope {
            protocol: PROTOCOL,
            kind: "command".into(),
            request_id: request_id.into(),
            op: OP_SNAPSHOT.into(),
            target: serde_json::Value::Null,
            payload: serde_json::Value::Null,
            expected_seq: None,
            expected_epoch: Some(host_epoch),
        },
        result: Err(message),
    }
}

fn snapshot_envelope(host_epoch: u64) -> CommandEnvelope {
    CommandEnvelope {
        protocol: PROTOCOL,
        kind: "command".into(),
        request_id: new_id("snapshot"),
        op: OP_SNAPSHOT.into(),
        target: serde_json::Value::Null,
        payload: serde_json::Value::Null,
        expected_seq: None,
        expected_epoch: Some(host_epoch),
    }
}

fn snapshot_reset_text(reply: &WireReply) -> String {
    let code = sanitize_public(&reply.receipt.code);
    let message = sanitize_public(&reply.receipt.message);
    match (code.is_empty(), message.is_empty()) {
        (true, true) => "snapshot reset required: host rejected snapshot".into(),
        (false, true) => format!("snapshot reset required: {code}"),
        (true, false) => format!("snapshot reset required: {message}"),
        (false, false) => format!("snapshot reset required: {code} {message}"),
    }
}

fn snapshot_from_reply(reply: &WireReply, host_epoch: u64) -> Result<Snapshot, String> {
    if reply.receipt.outcome != "accepted" {
        return Err(snapshot_reset_text(reply));
    }
    let Some(snapshot) = reply.snapshot.clone() else {
        return Err("snapshot reset required: host returned no snapshot".into());
    };
    if snapshot.host_epoch != host_epoch {
        return Err("snapshot reset required: host epoch changed".into());
    }
    Ok(snapshot)
}

fn store_snapshot(slot: &Mutex<Option<Snapshot>>, snapshot: Snapshot) {
    let mut guard = lock(slot);
    let stale = guard.as_ref().is_some_and(|current| current.host_epoch == snapshot.host_epoch && current.seq > snapshot.seq);
    if !stale {
        *guard = Some(snapshot);
    }
}

fn fail_closed(gate: &mut LaneGate, broken: &AtomicBool) {
    gate.open = false;
    broken.store(true, Ordering::SeqCst);
}

fn push_exact(gate: &mut LaneGate, reply: Reply) -> bool {
    let exact = gate.replies.iter().filter(|item| matches!(item, Delivered::Exact(_))).count();
    if exact >= LANE_CAPACITY || gate.replies.len() >= REPLY_BOUND {
        let note = format!(
            "invariant broken; accepted reply has no slot; request {} op {}; earlier replies kept",
            reply.command.request_id, reply.command.op
        );
        if gate.invariant.is_none() {
            gate.invariant = Some(note);
        }
        return false;
    }
    gate.replies.push_back(Delivered::Exact(reply));
    true
}

fn push_fault(gate: &mut LaneGate, reply: Reply) {
    if gate.fault_used {
        return;
    }
    gate.fault_used = true;
    if gate.replies.len() >= REPLY_BOUND {
        if gate.invariant.is_none() {
            let detail = match &reply.result {
                Err(message) => message.clone(),
                Ok(_) => "terminal fault had no error text".into(),
            };
            gate.invariant = Some(format!("invariant broken; terminal fault kept off the accepted replies: {detail}"));
        }
        return;
    }
    gate.replies.push_back(Delivered::Fault(reply));
}

fn close_and_drain(
    gate: &mut LaneGate,
    jobs: &mpsc::Receiver<CommandEnvelope>,
    broken: &AtomicBool,
    fault: Option<Reply>,
) {
    fail_closed(gate, broken);
    while let Ok(command) = jobs.try_recv() {
        let reply = Reply { result: Err(not_submitted_error(&command)), command };
        let _ = push_exact(gate, reply);
    }
    if let Some(reply) = fault {
        push_fault(gate, reply);
    }
}

fn run_command(
    client: &dyn ViewerTransport,
    command: CommandEnvelope,
    timeout: Duration,
    gate: &Mutex<LaneGate>,
    jobs: &mpsc::Receiver<CommandEnvelope>,
    broken: &AtomicBool,
) -> bool {
    let result = client.call(command.clone(), timeout).map_err(|error| inflight_error(&command, &error));
    let failed = result.is_err();
    let mut gate = lock(gate);
    let stored = push_exact(&mut gate, Reply { command, result });
    if failed || !stored {
        close_and_drain(&mut gate, jobs, broken, None);
        return false;
    }
    true
}

fn poll_snapshot(
    client: &dyn ViewerTransport,
    jobs: &mpsc::Receiver<CommandEnvelope>,
    gate: &Mutex<LaneGate>,
    broken: &AtomicBool,
    latest: &Mutex<Option<Snapshot>>,
    host_epoch: u64,
    timeout: Duration,
) -> bool {
    {
        let gate = lock(gate);
        if !gate.open {
            return false;
        }
    }
    let command = snapshot_envelope(host_epoch);
    match client.call(command.clone(), timeout) {
        Ok(reply) => match snapshot_from_reply(&reply, host_epoch) {
            Ok(snapshot) => {
                store_snapshot(latest, snapshot);
                true
            }
            Err(message) => {
                let mut gate = lock(gate);
                let fault = fault_reply(&command.request_id, host_epoch, message);
                close_and_drain(&mut gate, jobs, broken, Some(fault));
                false
            }
        },
        Err(error) => {
            let mut gate = lock(gate);
            let fault = fault_reply(&command.request_id, host_epoch, format!("snapshot reset required: {}", io_cause(&error)));
            close_and_drain(&mut gate, jobs, broken, Some(fault));
            false
        }
    }
}

fn lane_loop(
    client: Box<dyn ViewerTransport>,
    jobs: mpsc::Receiver<CommandEnvelope>,
    gate: Arc<Mutex<LaneGate>>,
    broken: Arc<AtomicBool>,
    latest: Option<Arc<Mutex<Option<Snapshot>>>>,
    stop: Arc<AtomicBool>,
    host_epoch: u64,
    timeout: Duration,
) {
    loop {
        let next = if latest.is_none() {
            match jobs.recv() {
                Ok(command) => Some(command),
                Err(_) => break,
            }
        } else {
            match jobs.try_recv() {
                Ok(command) => Some(command),
                Err(mpsc::TryRecvError::Disconnected) => break,
                Err(mpsc::TryRecvError::Empty) => match jobs.recv_timeout(IDLE_POLL) {
                    Ok(command) => Some(command),
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                },
            }
        };
        if let Some(command) = next {
            if !run_command(client.as_ref(), command, timeout, &gate, &jobs, &broken) {
                break;
            }
            continue;
        }
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let Some(latest) = &latest else { continue };
        if !poll_snapshot(client.as_ref(), &jobs, &gate, &broken, latest, host_epoch, timeout) {
            break;
        }
    }
}

fn spawn_lane(
    name: &str,
    client: Box<dyn ViewerTransport>,
    jobs: mpsc::Receiver<CommandEnvelope>,
    gate: Arc<Mutex<LaneGate>>,
    broken: Arc<AtomicBool>,
    latest: Option<Arc<Mutex<Option<Snapshot>>>>,
    stop: Arc<AtomicBool>,
    host_epoch: u64,
    timeout: Duration,
) -> Result<(), String> {
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || lane_loop(client, jobs, gate, broken, latest, stop, host_epoch, timeout))
        .map(|_| ())
        .map_err(|_| "viewer worker failed to start".to_string())
}

fn new_gate() -> Arc<Mutex<LaneGate>> {
    Arc::new(Mutex::new(LaneGate {
        open: true,
        outstanding: 0,
        replies: VecDeque::new(),
        fault_used: false,
        invariant: None,
    }))
}

impl Lane {
    fn admit(&self, command: CommandEnvelope) -> Result<(), String> {
        let mut gate = lock(&self.gate);
        if !gate.open {
            return Err(self.closed_error.into());
        }
        if gate.outstanding >= LANE_CAPACITY {
            return Err(self.full_error.into());
        }
        gate.outstanding += 1;
        match self.jobs.try_send(command) {
            Ok(()) => Ok(()),
            Err(mpsc::TrySendError::Full(_)) => {
                gate.outstanding -= 1;
                fail_closed(&mut gate, &self.broken);
                if gate.invariant.is_none() {
                    gate.invariant = Some("invariant broken; lane command queue rejected a reserved command; command was not admitted".into());
                }
                Err("viewer lane invariant broken; command was not admitted".into())
            }
            Err(mpsc::TrySendError::Disconnected(_)) => {
                gate.outstanding -= 1;
                fail_closed(&mut gate, &self.broken);
                Err(self.closed_error.into())
            }
        }
    }

    fn take_replies(&self, host_epoch: u64) -> Vec<Reply> {
        let mut gate = lock(&self.gate);
        let mut exact = 0usize;
        let mut out = Vec::with_capacity(gate.replies.len());
        for item in gate.replies.drain(..) {
            match item {
                Delivered::Exact(reply) => {
                    exact += 1;
                    out.push(reply);
                }
                Delivered::Fault(reply) => out.push(reply),
            }
        }
        if let Some(message) = gate.invariant.take() {
            out.push(fault_reply("viewer-invariant", host_epoch, message));
            gate.fault_used = true;
            fail_closed(&mut gate, &self.broken);
        }
        if exact > gate.outstanding {
            gate.outstanding = 0;
            fail_closed(&mut gate, &self.broken);
            out.push(fault_reply(
                "viewer-invariant",
                host_epoch,
                "invariant broken; reservation release exceeded outstanding; lane closed".into(),
            ));
        } else {
            gate.outstanding -= exact;
        }
        out
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        // Workers notice the disconnected job senders and leave. A call already
        // inside Client::call stays bounded by the command timeout. Do not join:
        // the renderer must not wait, and drop must not send host.shutdown.
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl Viewer {
    pub fn start(client: Client) -> Result<Self, String> {
        let host_epoch = client.host_epoch;
        let host_executable = client.host_executable.clone();
        let owner_capability = client.owner_capability.clone();
        let control = Client::attach_control(&client.home, "viewer-control", &owner_capability)
            .map_err(|error| format!("control lane attach failed: {}", io_cause(&error)))?;
        if control.host_epoch != host_epoch || host_epoch == 0 {
            return Err(format!(
                "viewer lanes disagree on host epoch; reattach before a new intent; ordinary {host_epoch} control {}",
                control.host_epoch
            ));
        }
        let timeout = configured_command_timeout();
        let (ordinary_tx, ordinary_rx) = mpsc::sync_channel(LANE_CAPACITY);
        let (control_tx, control_rx) = mpsc::sync_channel(LANE_CAPACITY);
        let ordinary_gate = new_gate();
        let control_gate = new_gate();
        let ordinary_broken = Arc::new(AtomicBool::new(false));
        let control_broken = Arc::new(AtomicBool::new(false));
        let latest = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        spawn_lane(
            "fractal-viewer-query",
            Box::new(client),
            ordinary_rx,
            ordinary_gate.clone(),
            ordinary_broken.clone(),
            Some(latest.clone()),
            stop.clone(),
            host_epoch,
            timeout,
        )?;
        if let Err(error) = spawn_lane(
            "fractal-viewer-control",
            Box::new(control),
            control_rx,
            control_gate.clone(),
            control_broken.clone(),
            None,
            stop.clone(),
            host_epoch,
            timeout,
        ) {
            stop.store(true, Ordering::SeqCst);
            return Err(error);
        }
        Ok(Self {
            ordinary: Lane {
                jobs: ordinary_tx,
                gate: ordinary_gate,
                broken: ordinary_broken,
                closed_error: ORDINARY_CLOSED,
                full_error: ORDINARY_FULL,
            },
            control: Lane {
                jobs: control_tx,
                gate: control_gate,
                broken: control_broken,
                closed_error: CONTROL_CLOSED,
                full_error: CONTROL_FULL,
            },
            latest,
            stop,
            host_epoch,
            host_executable,
        })
    }

    /// In-process lanes over an arbitrary transport. Used by the window's
    /// behavioural tests where the sandbox denies the owned named pipe; it
    /// drives the same production lanes and the same `Ui` handlers.
    #[doc(hidden)]
    pub fn over_transport(
        host_epoch: u64,
        ordinary: Box<dyn ViewerTransport>,
        control: Box<dyn ViewerTransport>,
    ) -> Result<Self, String> {
        if host_epoch == 0 {
            return Err("viewer requires a nonzero host epoch".into());
        }
        let timeout = configured_command_timeout();
        let (ordinary_tx, ordinary_rx) = mpsc::sync_channel(LANE_CAPACITY);
        let (control_tx, control_rx) = mpsc::sync_channel(LANE_CAPACITY);
        let ordinary_gate = new_gate();
        let control_gate = new_gate();
        let ordinary_broken = Arc::new(AtomicBool::new(false));
        let control_broken = Arc::new(AtomicBool::new(false));
        let latest = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        spawn_lane(
            "fractal-viewer-query",
            ordinary,
            ordinary_rx,
            ordinary_gate.clone(),
            ordinary_broken.clone(),
            None,
            stop.clone(),
            host_epoch,
            timeout,
        )?;
        if let Err(error) = spawn_lane(
            "fractal-viewer-control",
            control,
            control_rx,
            control_gate.clone(),
            control_broken.clone(),
            None,
            stop.clone(),
            host_epoch,
            timeout,
        ) {
            stop.store(true, Ordering::SeqCst);
            return Err(error);
        }
        Ok(Self {
            ordinary: Lane {
                jobs: ordinary_tx,
                gate: ordinary_gate,
                broken: ordinary_broken,
                closed_error: ORDINARY_CLOSED,
                full_error: ORDINARY_FULL,
            },
            control: Lane {
                jobs: control_tx,
                gate: control_gate,
                broken: control_broken,
                closed_error: CONTROL_CLOSED,
                full_error: CONTROL_FULL,
            },
            latest,
            stop,
            host_epoch,
            host_executable: None,
        })
    }

    pub fn send(&self, command: CommandEnvelope) -> Result<(), String> {
        if is_control(&command.op) {
            self.control.admit(command)
        } else {
            self.ordinary.admit(command)
        }
    }

    pub fn replies(&self) -> Vec<Reply> {
        let mut out = self.control.take_replies(self.host_epoch);
        out.extend(self.ordinary.take_replies(self.host_epoch));
        out
    }

    pub fn snapshot(&self) -> Option<Snapshot> {
        lock(&self.latest).take()
    }

    pub fn is_closed(&self) -> bool {
        self.ordinary.broken.load(Ordering::SeqCst) || self.control.broken.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::{set_command_timeout_ms, Reply, Viewer, LANE_CAPACITY};
    use crate::ipc;
    use crate::model::{AppState, CommandReceipt};
    use crate::protocol::{
        CommandEnvelope, Snapshot, WireReply, OP_CHAT_STOP, OP_SESSION_INSPECT, OP_SHUTDOWN, OP_SNAPSHOT, PROTOCOL,
    };
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{self, Sender};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    struct TimeoutOverride;
    impl TimeoutOverride {
        fn ms(millis: u64) -> Self {
            set_command_timeout_ms(Some(millis));
            Self
        }
    }
    impl Drop for TimeoutOverride {
        fn drop(&mut self) {
            set_command_timeout_ms(None);
        }
    }

    fn envelope(id: &str, op: &str, epoch: u64) -> CommandEnvelope {
        CommandEnvelope {
            protocol: PROTOCOL,
            kind: "command".into(),
            request_id: id.into(),
            op: op.into(),
            target: serde_json::json!({"session_id": "s"}),
            payload: serde_json::json!({"attempt_id": "attempt-1"}),
            expected_seq: None,
            expected_epoch: Some(epoch),
        }
    }

    fn accept(command: &CommandEnvelope) -> WireReply {
        WireReply {
            protocol: PROTOCOL,
            kind: "reply".into(),
            receipt: CommandReceipt::accepted(&command.request_id, &command.op, 1, "ok"),
            snapshot_seq: 1,
            snapshot: None,
        }
    }

    fn tiny_snapshot(epoch: u64) -> Snapshot {
        Snapshot {
            protocol: PROTOCOL,
            kind: "snapshot".into(),
            home: "fixture".into(),
            host_epoch: epoch,
            seq: 1,
            state: AppState::default(),
            catalogs: Default::default(),
            contexts: Default::default(),
            connected_sessions: Vec::new(),
            permissions: Vec::new(),
            status_line: String::new(),
            process_label: String::new(),
            process_text: String::new(),
            notices: Vec::new(),
            history_truncated: false,
            runtime: Default::default(),
            runtime_truncated: false,
        }
    }

    fn snapshot_reply(command: &CommandEnvelope, epoch: u64) -> WireReply {
        WireReply {
            protocol: PROTOCOL,
            kind: "reply".into(),
            receipt: CommandReceipt::accepted(&command.request_id, &command.op, 1, "ok"),
            snapshot_seq: 1,
            snapshot: Some(tiny_snapshot(epoch)),
        }
    }

    fn rejected_snapshot(command: &CommandEnvelope) -> WireReply {
        WireReply {
            protocol: PROTOCOL,
            kind: "reply".into(),
            receipt: CommandReceipt::rejected(&command.request_id, &command.op, 1, "reset", "snapshot incomplete"),
            snapshot_seq: 1,
            snapshot: None,
        }
    }

    enum Seen {
        Command { id: String, op: String },
        Disconnected,
    }

    struct Pipe {
        home: std::path::PathBuf,
        epoch: u64,
        server: Option<ipc::ServerHandle>,
        _dir: tempfile::TempDir,
    }

    fn start_pipe(epoch: u64) -> Pipe {
        let dir = tempfile::tempdir().expect("temp home");
        let home = ipc::canonical_home(&dir.path().join("authority")).expect("canonical home");
        let server = ipc::start_server(&home, epoch).expect("pipe server");
        Pipe { home, epoch, server: Some(server), _dir: dir }
    }

    fn take_server(pipe: &mut Pipe) -> ipc::ServerHandle {
        pipe.server.take().expect("pipe server")
    }

    fn attach(home: &Path, epoch: u64) -> Viewer {
        // start_server publishes its first pipe on a listener thread. Wait for
        // that read-only attach boundary; no command/effect is retried here.
        let deadline=Instant::now()+Duration::from_secs(2);
        let client=loop {
            match ipc::Client::attach(home,"viewer") {
                Ok(client)=>break client,
                Err(error) if Instant::now()<deadline && error.kind()!=std::io::ErrorKind::PermissionDenied=>std::thread::sleep(Duration::from_millis(10)),
                Err(error)=>panic!("query attach: {error}"),
            }
        };
        let viewer = Viewer::start(client).expect("production viewer");
        assert_eq!(viewer.host_epoch, epoch);
        viewer
    }

    fn wait_replies(viewer: &Viewer, mut ready: impl FnMut(&[Reply]) -> bool, bound: Duration) -> Vec<Reply> {
        let start = Instant::now();
        let mut all = Vec::new();
        while start.elapsed() < bound {
            all.extend(viewer.replies());
            if ready(&all) {
                all.extend(viewer.replies());
                return all;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        all.extend(viewer.replies());
        all
    }

    fn ids_of(replies: &[Reply]) -> Vec<String> {
        replies.iter().map(|reply| reply.command.request_id.clone()).collect()
    }

    struct Finish(Option<Sender<()>>);
    impl Finish {
        fn signal(&mut self) {
            if let Some(tx) = self.0.take() {
                let _ = tx.send(());
            }
        }
    }
    impl Drop for Finish {
        fn drop(&mut self) {
            self.signal();
        }
    }

    #[test]
    fn delayed_read_does_not_hold_stop_on_the_production_viewer() {
        let mut pipe = start_pipe(4);
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let (stop_tx, stop_rx) = mpsc::channel::<Instant>();
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let (seen_tx, seen_rx) = mpsc::channel::<Seen>();
        let epoch = pipe.epoch;
        let server = take_server(&mut pipe);
        let owner = std::thread::spawn(move || {
            let mut release = false;
            let mut held: Option<ipc::ServerIncoming> = None;
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if done_rx.try_recv().is_ok() {
                    break;
                }
                if release_rx.try_recv().is_ok() {
                    release = true;
                }
                if release {
                    if let Some(ipc::ServerIncoming::Command { command, reply, .. }) = held.take() {
                        let _ = reply.send(accept(&command));
                    }
                }
                match server.incoming.recv_timeout(Duration::from_millis(20)) {
                    Ok(ipc::ServerIncoming::Command { command, reply, .. }) => {
                        let _ = seen_tx.send(Seen::Command { id: command.request_id.clone(), op: command.op.clone() });
                        if command.op == OP_SNAPSHOT {
                            let _ = reply.send(snapshot_reply(&command, epoch));
                        } else if command.op == OP_CHAT_STOP {
                            let _ = stop_tx.send(Instant::now());
                            let _ = reply.send(accept(&command));
                        } else if release {
                            let _ = reply.send(accept(&command));
                        } else {
                            held = Some(ipc::ServerIncoming::Command { client_id: "test".into(), client_generation: 1, owner_client_id: None, owner_generation: None, command, reply });
                        }
                    }
                    Ok(ipc::ServerIncoming::Connected { .. }) => {}
                    Ok(ipc::ServerIncoming::Disconnected { .. }) => {
                        let _ = seen_tx.send(Seen::Disconnected);
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            if let Some(ipc::ServerIncoming::Command { command, reply, .. }) = held.take() {
                let _ = reply.send(accept(&command));
            }
            server.stop();
        });
        let mut release_on_exit = Finish(Some(release_tx));
        let mut stop_owner = Finish(Some(done_tx));
        let viewer = attach(&pipe.home, pipe.epoch);
        viewer.send(envelope("read-1", crate::protocol::OP_SESSION_INSPECT, viewer.host_epoch)).unwrap();
        let started = Instant::now();
        viewer.send(envelope("stop-1", OP_CHAT_STOP, viewer.host_epoch)).unwrap();
        let seen = stop_rx.recv_timeout(Duration::from_secs(2)).expect("owner observed Stop while the read was held");
        assert!(seen.saturating_duration_since(started) < Duration::from_secs(2));
        let dropped = Instant::now();
        drop(viewer);
        assert!(dropped.elapsed() < Duration::from_millis(150));
        release_on_exit.signal();
        stop_owner.signal();
        owner.join().expect("owner");
        let mut shutdowns = 0usize;
        while let Ok(seen) = seen_rx.try_recv() {
            if let Seen::Command { op, .. } = seen {
                if op == OP_SHUTDOWN {
                    shutdowns += 1;
                }
            }
        }
        assert_eq!(shutdowns, 0);
    }

    #[test]
    fn full_ordinary_lane_rejects_next_send_and_keeps_every_result() {
        let mut pipe = start_pipe(9);
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let (stop_tx, stop_rx) = mpsc::channel::<Instant>();
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let (seen_tx, seen_rx) = mpsc::channel::<Seen>();
        let epoch = pipe.epoch;
        let server = take_server(&mut pipe);
        let owner = std::thread::spawn(move || {
            let mut release = false;
            let mut held: Vec<ipc::ServerIncoming> = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if done_rx.try_recv().is_ok() {
                    break;
                }
                if release_rx.try_recv().is_ok() {
                    release = true;
                }
                if release {
                    for item in held.drain(..) {
                        if let ipc::ServerIncoming::Command { command, reply, .. } = item {
                            let _ = reply.send(accept(&command));
                        }
                    }
                }
                match server.incoming.recv_timeout(Duration::from_millis(20)) {
                    Ok(ipc::ServerIncoming::Command { command, reply, .. }) => {
                        let _ = seen_tx.send(Seen::Command { id: command.request_id.clone(), op: command.op.clone() });
                        if command.op == OP_SNAPSHOT {
                            let _ = reply.send(snapshot_reply(&command, epoch));
                        } else if command.op == OP_CHAT_STOP {
                            let _ = stop_tx.send(Instant::now());
                            let _ = reply.send(accept(&command));
                        } else if release {
                            let _ = reply.send(accept(&command));
                        } else {
                            held.push(ipc::ServerIncoming::Command { client_id: "test".into(), client_generation: 1, owner_client_id: None, owner_generation: None, command, reply });
                        }
                    }
                    Ok(ipc::ServerIncoming::Connected { .. }) => {}
                    Ok(ipc::ServerIncoming::Disconnected { .. }) => {}
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            for item in held.drain(..) {
                if let ipc::ServerIncoming::Command { command, reply, .. } = item {
                    let _ = reply.send(accept(&command));
                }
            }
            server.stop();
        });
        let mut release_on_exit = Finish(Some(release_tx));
        let mut stop_owner = Finish(Some(done_tx));
        let viewer = attach(&pipe.home, pipe.epoch);
        let mut accepted = Vec::new();
        for index in 0..LANE_CAPACITY {
            let id = format!("read-{index}");
            viewer.send(envelope(&id, crate::protocol::OP_SESSION_INSPECT, viewer.host_epoch)).expect("reserved admit");
            accepted.push(id);
        }
        let denied_at = Instant::now();
        let denied = viewer.send(envelope("read-overflow", crate::protocol::OP_SESSION_INSPECT, viewer.host_epoch));
        let denied = denied.expect_err("full lane returns before admission");
        assert!(denied_at.elapsed() < Duration::from_millis(200));
        assert!(denied.contains("not admitted"));
        assert!(!denied.contains("reattach"));
        assert!(!viewer.is_closed());
        let stop_at = Instant::now();
        viewer.send(envelope("stop-1", OP_CHAT_STOP, viewer.host_epoch)).expect("control lane is independent");
        let seen = stop_rx.recv_timeout(Duration::from_secs(2)).expect("Stop reached the owner while reads were held");
        assert!(seen.saturating_duration_since(stop_at) < Duration::from_secs(2));
        release_on_exit.signal();
        let replies = wait_replies(
            &viewer,
            |got| {
                let have = |id: &str| got.iter().any(|reply| reply.command.request_id == id);
                accepted.iter().all(|id| have(id)) && have("stop-1")
            },
            Duration::from_secs(3),
        );
        let mut counts = std::collections::BTreeMap::<String, usize>::new();
        for reply in &replies {
            *counts.entry(reply.command.request_id.clone()).or_default() += 1;
            let text = match &reply.result {
                Ok(body) => {
                    assert_eq!(body.receipt.request_id, reply.command.request_id);
                    assert_eq!(body.receipt.outcome, "accepted");
                    String::new()
                }
                Err(error) => error.clone(),
            };
            assert!(!text.contains("not submitted"), "{text}");
            assert_eq!(reply.command.expected_epoch, Some(viewer.host_epoch));
        }
        for id in &accepted {
            assert_eq!(counts.get(id).copied(), Some(1), "missing or replaced {id}");
        }
        assert_eq!(counts.get("stop-1").copied(), Some(1));
        assert!(!counts.contains_key("read-overflow"));
        assert!(!viewer.is_closed());
        viewer.send(envelope("read-after", crate::protocol::OP_SESSION_INSPECT, viewer.host_epoch)).expect("drained reservations admit again");
        let after = wait_replies(&viewer, |got| got.iter().any(|reply| reply.command.request_id == "read-after"), Duration::from_secs(2));
        assert!(after.iter().any(|reply| reply.command.request_id == "read-after" && reply.result.is_ok()));
        drop(viewer);
        stop_owner.signal();
        owner.join().expect("owner");
        let overflow_seen = seen_rx.try_iter().any(|seen| matches!(seen, Seen::Command { id, .. } if id == "read-overflow"));
        assert!(!overflow_seen);
    }

    #[test]
    fn ordinary_lane_failure_drains_each_accepted_id_and_control_still_sends() {
        let mut pipe = start_pipe(11);
        let (fail_tx, fail_rx) = mpsc::channel::<()>();
        let (stop_tx, stop_rx) = mpsc::channel::<String>();
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let (seen_tx, seen_rx) = mpsc::channel::<Seen>();
        let epoch = pipe.epoch;
        let server = take_server(&mut pipe);
        let owner = std::thread::spawn(move || {
            let mut fail = false;
            let mut held: Option<mpsc::SyncSender<WireReply>> = None;
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if done_rx.try_recv().is_ok() {
                    break;
                }
                if fail_rx.try_recv().is_ok() {
                    fail = true;
                }
                if fail {
                    drop(held.take());
                }
                match server.incoming.recv_timeout(Duration::from_millis(20)) {
                    Ok(ipc::ServerIncoming::Command { command, reply, .. }) => {
                        let _ = seen_tx.send(Seen::Command { id: command.request_id.clone(), op: command.op.clone() });
                        if command.op == OP_SNAPSHOT {
                            let _ = reply.send(snapshot_reply(&command, epoch));
                        } else if command.op == OP_CHAT_STOP {
                            let _ = stop_tx.send(command.request_id.clone());
                            let _ = reply.send(accept(&command));
                        } else if fail {
                            drop(reply);
                        } else if held.is_none() {
                            held = Some(reply);
                        } else {
                            drop(reply);
                        }
                    }
                    Ok(ipc::ServerIncoming::Connected { .. }) => {}
                    Ok(ipc::ServerIncoming::Disconnected { .. }) => {
                        let _ = seen_tx.send(Seen::Disconnected);
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            drop(held.take());
            server.stop();
        });
        let mut stop_owner = Finish(Some(done_tx));
        let viewer = attach(&pipe.home, pipe.epoch);
        let mut accepted = Vec::new();
        for index in 0..LANE_CAPACITY {
            let id = format!("job-{index}");
            viewer.send(envelope(&id, crate::protocol::OP_SESSION_INSPECT, viewer.host_epoch)).expect("admit before failure");
            accepted.push(id);
        }
        let _ = fail_tx.send(());
        let replies = wait_replies(
            &viewer,
            |got| accepted.iter().all(|id| got.iter().any(|reply| reply.command.request_id.as_str() == id.as_str())),
            Duration::from_secs(3),
        );
        assert!(viewer.is_closed());
        let mut possibly = Vec::new();
        let mut queued = Vec::new();
        let mut counts = std::collections::BTreeMap::<String, usize>::new();
        for reply in &replies {
            if !accepted.contains(&reply.command.request_id) {
                continue;
            }
            *counts.entry(reply.command.request_id.clone()).or_default() += 1;
            let Err(error) = &reply.result else {
                panic!("accepted job {} survived a dead lane as success", reply.command.request_id);
            };
            assert_eq!(reply.command.expected_epoch, Some(viewer.host_epoch));
            assert!(error.contains("no retry"), "{error}");
            let in_flight = error.contains("possibly sent");
            let never_called = error.contains("not submitted");
            assert!(in_flight ^ never_called, "{error}");
            if in_flight {
                possibly.push(reply.command.request_id.clone());
            } else {
                queued.push(reply.command.request_id.clone());
            }
        }
        for id in &accepted {
            assert_eq!(counts.get(id).copied(), Some(1), "{id} in {}", ids_of(&replies).join(","));
        }
        assert_eq!(possibly.len(), 1);
        assert_eq!(queued.len(), LANE_CAPACITY - 1);
        let refused = viewer.send(envelope("job-later", crate::protocol::OP_SESSION_INSPECT, viewer.host_epoch)).expect_err("closed lane refuses");
        assert!(refused.contains("reattach"));
        assert!(refused_at_is_fast(&viewer));
        viewer.send(envelope("stop-1", OP_CHAT_STOP, viewer.host_epoch)).expect("healthy control lane still admits");
        let stop_id = stop_rx.recv_timeout(Duration::from_secs(2)).expect("owner received Stop");
        assert_eq!(stop_id, "stop-1");
        let stop_replies = wait_replies(&viewer, |got| got.iter().any(|reply| reply.command.request_id == "stop-1"), Duration::from_secs(2));
        assert!(stop_replies.iter().any(|reply| reply.command.request_id == "stop-1" && reply.result.is_ok()));
        drop(viewer);
        stop_owner.signal();
        owner.join().expect("owner");
        let mut ordinary_seen = std::collections::BTreeMap::<String, usize>::new();
        let mut stops = 0usize;
        while let Ok(seen) = seen_rx.try_recv() {
            if let Seen::Command { id, op } = seen {
                if op == OP_CHAT_STOP {
                    stops += 1;
                } else if op != OP_SNAPSHOT {
                    *ordinary_seen.entry(id).or_default() += 1;
                }
            }
        }
        assert_eq!(stops, 1);
        assert_eq!(ordinary_seen.get(&possibly[0]).copied(), Some(1));
        for id in &queued {
            assert_eq!(ordinary_seen.get(id).copied().unwrap_or(0), 0, "{id} was submitted after close");
        }
        assert!(!ordinary_seen.contains_key("job-later"));
    }

    fn refused_at_is_fast(viewer: &Viewer) -> bool {
        let started = Instant::now();
        let refused = viewer.send(envelope("job-fast", crate::protocol::OP_SESSION_INSPECT, viewer.host_epoch));
        refused.is_err() && started.elapsed() < Duration::from_millis(200)
    }

    #[test]
    fn stalled_ordinary_call_is_not_retried() {
        let _timeout = TimeoutOverride::ms(400);
        let mut pipe = start_pipe(13);
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let (seen_tx, seen_rx) = mpsc::channel::<Seen>();
        let epoch = pipe.epoch;
        let server = take_server(&mut pipe);
        let owner = std::thread::spawn(move || {
            let mut parked: Vec<mpsc::SyncSender<WireReply>> = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if done_rx.try_recv().is_ok() {
                    break;
                }
                match server.incoming.recv_timeout(Duration::from_millis(20)) {
                    Ok(ipc::ServerIncoming::Command { command, reply, .. }) => {
                        let _ = seen_tx.send(Seen::Command { id: command.request_id.clone(), op: command.op.clone() });
                        if command.op == OP_SNAPSHOT {
                            let _ = reply.send(snapshot_reply(&command, epoch));
                        } else {
                            // Keep the reply sender alive so the client reaches its
                            // own finite timeout instead of an immediate dropped reply.
                            parked.push(reply);
                        }
                    }
                    Ok(ipc::ServerIncoming::Connected { .. }) => {}
                    Ok(ipc::ServerIncoming::Disconnected { .. }) => {
                        let _ = seen_tx.send(Seen::Disconnected);
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            drop(parked);
            server.stop();
        });
        let mut stop_owner = Finish(Some(done_tx));
        let viewer = attach(&pipe.home, pipe.epoch);
        viewer.send(envelope("once-1", crate::protocol::OP_SESSION_INSPECT, viewer.host_epoch)).unwrap();
        let replies = wait_replies(&viewer, |got| got.iter().any(|reply| reply.command.request_id == "once-1"), Duration::from_secs(3));
        let reply = replies.iter().find(|reply| reply.command.request_id == "once-1").expect("timeout result");
        let Err(error) = &reply.result else { panic!("stalled call returned success"); };
        assert!(error.contains("possibly sent"), "{error}");
        assert!(error.contains("no retry"), "{error}");
        assert!(error.contains("host reply timed out"), "{error}");
        assert!(!error.contains("not submitted"), "{error}");
        assert_eq!(reply.command.expected_epoch, Some(viewer.host_epoch));
        assert!(viewer.is_closed());
        let refused = viewer.send(envelope("once-2", crate::protocol::OP_SESSION_INSPECT, viewer.host_epoch)).expect_err("later send");
        assert!(refused.contains("reattach"));
        let mut ordinary = Vec::new();
        let sample_until = Instant::now() + Duration::from_millis(200);
        while Instant::now() < sample_until {
            while let Ok(seen) = seen_rx.try_recv() {
                if let Seen::Command { id, op } = seen {
                    if op != OP_SNAPSHOT {
                        ordinary.push(id);
                    }
                }
            }
            if ordinary.iter().filter(|id| *id == "once-1").count() == 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(ordinary.iter().filter(|id| *id == "once-1").count(), 1, "stalled call was retried or never arrived");
        assert!(!ordinary.iter().any(|id| id == "once-2"));
        drop(viewer);
        stop_owner.signal();
        owner.join().expect("owner");
    }

    #[test]
    fn snapshot_fault_does_not_replace_an_accepted_reply() {
        let mut pipe = start_pipe(15);
        let fail = Arc::new(AtomicBool::new(false));
        let fail_worker = fail.clone();
        let (inspected_tx, inspected_rx) = mpsc::channel::<()>();
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let epoch = pipe.epoch;
        let server = take_server(&mut pipe);
        let owner = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if done_rx.try_recv().is_ok() {
                    break;
                }
                match server.incoming.recv_timeout(Duration::from_millis(20)) {
                    Ok(ipc::ServerIncoming::Command { command, reply, .. }) => {
                        if command.op == OP_SNAPSHOT {
                            if fail_worker.load(Ordering::SeqCst) {
                                let _ = reply.send(rejected_snapshot(&command));
                            } else {
                                let _ = reply.send(snapshot_reply(&command, epoch));
                            }
                        } else if command.op == OP_CHAT_STOP {
                            let _ = stop_tx.send(());
                            let _ = reply.send(accept(&command));
                        } else {
                            let _ = inspected_tx.send(());
                            let _ = reply.send(accept(&command));
                        }
                    }
                    Ok(ipc::ServerIncoming::Connected { .. }) => {}
                    Ok(ipc::ServerIncoming::Disconnected { .. }) => {}
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            server.stop();
        });
        let mut stop_owner = Finish(Some(done_tx));
        let viewer = attach(&pipe.home, pipe.epoch);
        viewer.send(envelope("keep-1", OP_SESSION_INSPECT, viewer.host_epoch)).unwrap();
        inspected_rx.recv_timeout(Duration::from_secs(2)).expect("owner answered the accepted read");
        fail.store(true, Ordering::SeqCst);
        let replies = wait_replies(
            &viewer,
            |got| {
                let kept = got.iter().any(|reply| reply.command.request_id == "keep-1" && reply.result.is_ok());
                let fault = got.iter().any(|reply| reply.command.op == OP_SNAPSHOT && reply.result.is_err());
                kept && fault
            },
            Duration::from_secs(3),
        );
        let kept: Vec<_> = replies.iter().filter(|reply| reply.command.request_id == "keep-1").collect();
        assert_eq!(kept.len(), 1);
        let Ok(body) = &kept[0].result else { panic!("accepted read was replaced"); };
        assert_eq!(body.receipt.request_id, "keep-1");
        assert_eq!(body.receipt.outcome, "accepted");
        assert_eq!(kept[0].command.expected_epoch, Some(viewer.host_epoch));
        let faults: Vec<_> = replies.iter().filter(|reply| reply.command.op == OP_SNAPSHOT).collect();
        assert_eq!(faults.len(), 1);
        assert_ne!(faults[0].command.request_id, "keep-1");
        assert_eq!(faults[0].command.expected_epoch, Some(viewer.host_epoch));
        let Err(error) = &faults[0].result else { panic!("snapshot fault was a success"); };
        assert!(error.contains("snapshot reset required"), "{error}");
        assert!(viewer.is_closed());
        let refused = viewer.send(envelope("keep-2", crate::protocol::OP_SESSION_INSPECT, viewer.host_epoch)).expect_err("ordinary lane closed");
        assert!(refused.contains("reattach"));
        viewer.send(envelope("stop-1", OP_CHAT_STOP, viewer.host_epoch)).expect("control lane remains usable");
        stop_rx.recv_timeout(Duration::from_secs(2)).expect("Stop after snapshot reset");
        drop(viewer);
        stop_owner.signal();
        owner.join().expect("owner");
    }
}
