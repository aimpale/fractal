//! A viewer's bounded IPC worker. No pipe wait runs on the renderer thread.
use crate::ipc::Client;
use crate::protocol::{CommandEnvelope, Snapshot, WireReply};
use std::sync::{Arc, Mutex, mpsc};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub struct Reply {
    pub command: CommandEnvelope,
    pub result: Result<WireReply, String>,
}
pub struct Viewer {
    tx: mpsc::SyncSender<CommandEnvelope>,
    replies: mpsc::Receiver<Reply>,
    latest: Arc<Mutex<Option<Snapshot>>>,
    closed: Arc<AtomicBool>,
    pub host_epoch: u64,
}

impl Viewer {
    pub fn start(client: Client) -> Result<Self, String> {
        let (tx, rx) = mpsc::sync_channel::<CommandEnvelope>(32);
        let (reply_tx, replies) = mpsc::sync_channel(32);
        let latest = Arc::new(Mutex::new(None));
        let output = latest.clone();
        let closed = Arc::new(AtomicBool::new(false));
        let worker_closed = closed.clone();
        let host_epoch = client.host_epoch;
        std::thread::Builder::new().name("fractal-viewer-ipc".into()).spawn(move || {
            loop {
                match rx.recv_timeout(Duration::from_millis(250)) {
                    Ok(command) => {
                        let result = client.call(command.clone(), Duration::from_secs(10)).map_err(|e| e.to_string());
                        let failed = result.is_err();
                        if reply_tx.send(Reply { command, result }).is_err() { break; }
                        if failed { break; }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        match client.snapshot() {
                            Ok(reply) => {
                                if reply.receipt.outcome != "accepted" || reply.snapshot.is_none() {
                                    let command = CommandEnvelope { protocol:crate::protocol::PROTOCOL, kind:"command".into(),
                                        request_id:reply.receipt.request_id.clone(), op:crate::protocol::OP_SNAPSHOT.into(),
                                        target:serde_json::Value::Null, payload:serde_json::Value::Null, expected_seq:None, expected_epoch:Some(host_epoch) };
                                    let _ = reply_tx.send(Reply { command, result:Err(format!("snapshot reset required: {}", reply.receipt.message)) });
                                    break;
                                }
                                if let Some(snapshot) = reply.snapshot {
                                    *output.lock().unwrap_or_else(|e| e.into_inner()) = Some(snapshot);
                                }
                            }
                            Err(_) => break,
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            worker_closed.store(true, Ordering::SeqCst);
        }).map_err(|e| e.to_string())?;
        Ok(Self { tx, replies, latest, closed, host_epoch })
    }
    pub fn send(&self, command: CommandEnvelope) -> Result<(), String> {
        if self.is_closed() { return Err("viewer detached; request outcome unknown, reattach before a new intent".into()); }
        self.tx.try_send(command).map_err(|_| "viewer command queue full/disconnected; command was not admitted".into())
    }
    pub fn replies(&self) -> Vec<Reply> { self.replies.try_iter().take(32).collect() }
    pub fn snapshot(&self) -> Option<Snapshot> { self.latest.lock().unwrap_or_else(|e| e.into_inner()).take() }
    pub fn is_closed(&self) -> bool { self.closed.load(Ordering::SeqCst) }
}
