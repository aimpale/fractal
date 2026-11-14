//! A viewer's bounded IPC workers. No pipe wait runs on the renderer thread.
//!
//! Reads and Stop do not share a connection or a reply wait. A slow query
//! call, or a consumer that does not drain query replies, cannot hold the
//! control lane. Cancelled or timed-out reads are not retried.

use crate::ipc::Client;
use crate::protocol::{CommandEnvelope, Snapshot, WireReply, OP_CHAT_PERMISSION, OP_CHAT_STOP, OP_SHUTDOWN, OP_WORK_REVOKE, OP_WORK_STOP};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

pub struct Reply {
    pub command: CommandEnvelope,
    pub result: Result<WireReply, String>,
}

pub struct Viewer {
    tx: mpsc::SyncSender<CommandEnvelope>,
    control_replies: mpsc::Receiver<Reply>,
    query_replies: mpsc::Receiver<Reply>,
    overflow: Arc<Mutex<Option<Reply>>>,
    latest: Arc<Mutex<Option<Snapshot>>>,
    closed: Arc<AtomicBool>,
    pub host_epoch: u64,
}

fn is_control(op: &str) -> bool {
    matches!(op, OP_CHAT_STOP | OP_CHAT_PERMISSION | OP_WORK_STOP | OP_WORK_REVOKE | OP_SHUTDOWN)
}

fn lane(
    client: Client,
    jobs: mpsc::Receiver<CommandEnvelope>,
    replies: mpsc::SyncSender<Reply>,
    overflow: Arc<Mutex<Option<Reply>>>,
    closed: Arc<AtomicBool>,
    snapshot: Option<Arc<Mutex<Option<Snapshot>>>>,
) {
    let host_epoch = client.host_epoch;
    loop {
        let command = match jobs.recv_timeout(Duration::from_millis(250)) {
            Ok(command) => command,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(output) = &snapshot {
                    match client.snapshot() {
                        Ok(reply) => {
                            if reply.receipt.outcome != "accepted" || reply.snapshot.is_none() {
                                let command = CommandEnvelope {
                                    protocol: crate::protocol::PROTOCOL,
                                    kind: "command".into(),
                                    request_id: reply.receipt.request_id.clone(),
                                    op: crate::protocol::OP_SNAPSHOT.into(),
                                    target: serde_json::Value::Null,
                                    payload: serde_json::Value::Null,
                                    expected_seq: None,
                                    expected_epoch: Some(host_epoch),
                                };
                                let _ = replies.try_send(Reply {
                                    command,
                                    result: Err(format!("snapshot reset required: {}", reply.receipt.message)),
                                });
                                closed.store(true, Ordering::SeqCst);
                                break;
                            }
                            if let Some(snapshot) = reply.snapshot {
                                *output.lock().unwrap_or_else(|error| error.into_inner()) = Some(snapshot);
                            }
                        }
                        Err(_) => {
                            closed.store(true, Ordering::SeqCst);
                            break;
                        }
                    }
                }
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        let result = client.call(command.clone(), Duration::from_secs(10)).map_err(|error| error.to_string());
        let failed = result.is_err();
        let reply = Reply { command, result };
        if let Err(mpsc::TrySendError::Full(reply)) = replies.try_send(reply) {
            // The consumer is behind. Keep the newest reply and do not retry
            // the call. A full queue must not stall this lane or the other one.
            *overflow.lock().unwrap_or_else(|error| error.into_inner()) = Some(reply);
        }
        if failed {
            // This lane's pipe is no longer usable. Do not open another
            // connection and do not send the command again.
            if snapshot.is_none() {
                closed.store(true, Ordering::SeqCst);
            }
            break;
        }
    }
}

impl Viewer {
    pub fn start(client: Client) -> Result<Self, String> {
        let control = Client::attach(&client.home, "viewer-control").map_err(|error| format!("control lane: {error}"))?;
        let (tx, rx) = mpsc::sync_channel::<CommandEnvelope>(32);
        let (query_tx, query_rx) = mpsc::sync_channel::<CommandEnvelope>(8);
        let (control_tx, control_rx) = mpsc::sync_channel::<CommandEnvelope>(8);
        let (control_reply_tx, control_replies) = mpsc::sync_channel(8);
        let (query_reply_tx, query_replies) = mpsc::sync_channel(8);
        let latest = Arc::new(Mutex::new(None));
        let overflow = Arc::new(Mutex::new(None));
        let closed = Arc::new(AtomicBool::new(false));
        let host_epoch = client.host_epoch;
        let query_closed = closed.clone();
        let query_snapshot = latest.clone();
        let query_overflow = overflow.clone();
        std::thread::Builder::new().name("fractal-viewer-query".into()).spawn(move || {
            lane(client, query_rx, query_reply_tx, query_overflow, query_closed, Some(query_snapshot));
        }).map_err(|error| error.to_string())?;
        let control_closed = closed.clone();
        let control_overflow = overflow.clone();
        std::thread::Builder::new().name("fractal-viewer-control".into()).spawn(move || {
            lane(control, control_rx, control_reply_tx, control_overflow, control_closed, None);
        }).map_err(|error| error.to_string())?;
        let intake_closed = closed.clone();
        std::thread::Builder::new().name("fractal-viewer-ipc".into()).spawn(move || {
            while !intake_closed.load(Ordering::SeqCst) {
                match rx.recv_timeout(Duration::from_millis(250)) {
                    Ok(command) => {
                        let dest = if is_control(&command.op) { &control_tx } else { &query_tx };
                        if dest.try_send(command).is_err() {
                            // Finite queue. The command was not sent. Do not block
                            // the intake thread, or a full read queue would hold Stop.
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        }).map_err(|error| error.to_string())?;
        Ok(Self { tx, control_replies, query_replies, overflow, latest, closed, host_epoch })
    }

    pub fn send(&self, command: CommandEnvelope) -> Result<(), String> {
        if self.is_closed() && is_control(&command.op) {
            return Err("viewer control lane detached; request outcome unknown, reattach before a new intent".into());
        }
        if self.is_closed() {
            return Err("viewer detached; request outcome unknown, reattach before a new intent".into());
        }
        self.tx.try_send(command).map_err(|_| "viewer command queue full/disconnected; command was not admitted".into())
    }

    pub fn replies(&self) -> Vec<Reply> {
        let mut out = Vec::new();
        if let Some(reply) = self.overflow.lock().unwrap_or_else(|error| error.into_inner()).take() {
            out.push(reply);
        }
        out.extend(self.control_replies.try_iter().take(8));
        out.extend(self.query_replies.try_iter().take(8));
        out
    }

    pub fn snapshot(&self) -> Option<Snapshot> {
        self.latest.lock().unwrap_or_else(|error| error.into_inner()).take()
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc;
    use crate::model::CommandReceipt;
    use crate::protocol::{CommandEnvelope, WireReply, PROTOCOL};
    use std::time::Instant;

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

    #[test]
    fn delayed_read_does_not_hold_stop_on_the_production_viewer() {
        let dir = tempfile::tempdir().unwrap();
        let home = ipc::canonical_home(&dir.path().join("authority")).unwrap();
        let server = ipc::start_server(&home, 4).unwrap();
        let (held_tx, held_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let (stop_tx, stop_rx) = mpsc::channel::<Instant>();
        let owner = std::thread::spawn(move || {
            let mut held: Option<crate::ipc::ServerIncoming> = None;
            let deadline = Instant::now() + Duration::from_secs(8);
            while Instant::now() < deadline {
                if release_rx.try_recv().is_ok() {
                    if let Some(ipc::ServerIncoming::Command { command, reply }) = held.take() {
                        let _ = reply.send(accept(&command));
                    }
                }
                match server.incoming.recv_timeout(Duration::from_millis(50)) {
                    Ok(ipc::ServerIncoming::Command { command, reply }) => {
                        if command.op == crate::protocol::OP_SESSION_INSPECT {
                            let _ = held_tx.send(());
                            held = Some(ipc::ServerIncoming::Command { command, reply });
                        } else if command.op == OP_CHAT_STOP {
                            let _ = stop_tx.send(Instant::now());
                            let _ = reply.send(accept(&command));
                        } else {
                            let _ = reply.send(accept(&command));
                        }
                    }
                    Ok(ipc::ServerIncoming::Disconnected { .. }) => {}
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            server.stop();
        });
        let client = ipc::Client::attach(&home, "viewer").expect("query attach");
        let viewer = Viewer::start(client).expect("production viewer");
        viewer.send(envelope("read-1", crate::protocol::OP_SESSION_INSPECT, viewer.host_epoch)).unwrap();
        held_rx.recv_timeout(Duration::from_secs(2)).expect("owner is holding the read");
        let started = Instant::now();
        viewer.send(envelope("stop-1", OP_CHAT_STOP, viewer.host_epoch)).unwrap();
        let seen = stop_rx.recv_timeout(Duration::from_secs(2)).expect("owner observed Stop while the read was held");
        assert!(seen.saturating_duration_since(started) < Duration::from_secs(2));
        let _ = release_tx.send(());
        let _ = owner.join();
    }
}
