//! Windows-local named-pipe door for the demand host.
//!
//! Security is cooperating same-user scope, not a hostile-process sandbox:
//! - explicit current-user SID DACL, no anonymous/Everyone access;
//! - remote clients rejected; non-inheritable handles;
//! - first host instance protected by the state-home lock plus the Win32
//!   first-pipe-instance flag on the initial endpoint;
//! - peer process token SID checked before commands are accepted;
//! - versioned bounded JSON frames; oversize/non-UTF8 ends only that client.
//!
//! The pipe uses overlapped I/O with per-operation events. The host connection
//! thread reads one command, waits for the serial reactor's reply and writes it.
//! No blocking read is left pending while writing, and every wait is bounded,
//! so a slow/stalled viewer cannot block native execution or another viewer.
//! Viewers use request/response snapshots; the host never pushes unsolicited
//! frames.

use crate::protocol::{
    ClientHello, CommandEnvelope, ServerHello, WireReply, MAX_FRAME_BYTES, PROTOCOL,
};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA,
    ERROR_PIPE_CONNECTED, ERROR_IO_INCOMPLETE, FILETIME, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    EqualSid, GetLengthSid, GetTokenInformation, TokenUser, TokenStatistics, PSECURITY_DESCRIPTOR, PSID,
    SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TOKEN_STATISTICS,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_FIRST_PIPE_INSTANCE,
    FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Threading::GetProcessTimes;
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
    GetNamedPipeClientSessionId, GetNamedPipeServerSessionId, GetNamedPipeServerProcessId, WaitNamedPipeW, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW, WaitForSingleObject,
};

const PIPE_ACCESS_DUPLEX: u32 = 0x0000_0003;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const ERROR_PIPE_BUSY: u32 = 231;
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_PATH_NOT_FOUND: u32 = 3;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const READ_TIMEOUT: Duration = Duration::from_secs(60);
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_CONNECTIONS: usize = 32;
const MAX_IO_OPERATIONS: usize = 128;
const CANCEL_GRACE: Duration = Duration::from_millis(250);
const SHUTDOWN_ACK_GRACE: Duration = Duration::from_secs(2);
static IO_OPERATIONS: AtomicUsize = AtomicUsize::new(0);
static RETIRED_IO: OnceLock<Mutex<Vec<PendingIo>>> = OnceLock::new();

#[derive(Clone, Debug)]
struct OwnerBinding {
    client_id: String,
    generation: u64,
    pid: u32,
    created: u64,
}

struct CapabilityGuard {
    map: Arc<Mutex<HashMap<String, OwnerBinding>>>,
    key: String,
}

impl Drop for CapabilityGuard {
    fn drop(&mut self) {
        self.map
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&self.key);
    }
}

pub enum ServerIncoming {
    Connected {
        client_id: String,
        client_generation: u64,
        /// Effective ordinary GUI owner for a linked control lane.
        owner_client_id: Option<String>,
        owner_generation: Option<u64>,
    },
    Command {
        client_id: String,
        /// Host-issued generation from the accepted hello. It is not the native
        /// connection epoch; the two values stay separate.
        client_generation: u64,
        owner_client_id: Option<String>,
        owner_generation: Option<u64>,
        command: CommandEnvelope,
        reply: SyncSender<WireReply>,
    },
    Disconnected {
        client_id: String,
    },
}

pub struct ServerHandle {
    pub incoming: Receiver<ServerIncoming>,
    pub home: PathBuf,
    pub host_epoch: u64,
    stop: Arc<AtomicBool>,
    clients: Arc<AtomicUsize>,
    shutdown_replies: Arc<AtomicUsize>,
}

impl ServerHandle {
    pub fn client_count(&self) -> usize {
        self.clients.load(Ordering::SeqCst)
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    /// A queued reply is not delivery. Keep the process alive while the
    /// shutdown connection writes its receipt and the client acknowledges
    /// reading that exact receipt. A vanished/stalled client cannot hold the
    /// owner indefinitely; expiration does not manufacture an ACK or replay.
    pub fn drain_shutdown_replies(&self) -> bool {
        let deadline = Instant::now() + SHUTDOWN_ACK_GRACE;
        while self.shutdown_replies.load(Ordering::SeqCst) != 0 {
            if Instant::now() >= deadline { return false; }
            thread::sleep(Duration::from_millis(2));
        }
        true
    }
}

pub fn canonical_home(home: &Path) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(home)?;
    std::fs::canonicalize(home)
}

pub fn home_key(home: &Path) -> String {
    let text = home.to_string_lossy().to_ascii_lowercase();
    let digest = Sha256::digest(text.as_bytes());
    hex(&digest[..12])
}

pub fn pipe_name(home: &Path) -> String {
    format!(r"\\.\pipe\fractal-execution-v1-{}", home_key(home))
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

pub fn start_server(home: &Path, host_epoch: u64) -> std::io::Result<ServerHandle> {
    let home = canonical_home(home)?;
    let name = pipe_name(&home);
    let (tx, rx) = mpsc::sync_channel(128);
    let stop = Arc::new(AtomicBool::new(false));
    let clients = Arc::new(AtomicUsize::new(0));
    let shutdown_replies = Arc::new(AtomicUsize::new(0));
    let generations = Arc::new(AtomicU64::new(0));
    let capabilities = Arc::new(Mutex::new(HashMap::<String, OwnerBinding>::new()));
    let thread_capabilities = capabilities.clone();
    let thread_stop = stop.clone();
    let thread_clients = clients.clone();
    let thread_home = home.clone();
    let thread_shutdown_replies = shutdown_replies.clone();
    thread::Builder::new()
        .name("fractal-ipc-listener".into())
        .spawn(move || listener_loop(thread_home, name, host_epoch, tx, thread_stop, thread_clients, thread_shutdown_replies, generations, thread_capabilities))?;
    Ok(ServerHandle {
        incoming: rx,
        home,
        host_epoch,
        stop,
        clients,
        shutdown_replies,
    })
}

fn listener_loop(
    home: PathBuf,
    name: String,
    host_epoch: u64,
    incoming: SyncSender<ServerIncoming>,
    stop: Arc<AtomicBool>,
    clients: Arc<AtomicUsize>,
    shutdown_replies: Arc<AtomicUsize>,
    generations: Arc<AtomicU64>,
    capabilities: Arc<Mutex<HashMap<String, OwnerBinding>>>,
) {
    let mut next_client = 1u64;
    let mut first_instance = true;
    while !stop.load(Ordering::SeqCst) {
        let pipe = match create_pipe(&name, first_instance) {
            Ok(pipe) => {
                first_instance = false;
                pipe
            }
            Err(e) => {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                eprintln!("fractal host: named pipe create failed: {e}");
                thread::sleep(Duration::from_millis(250));
                continue;
            }
        };
        if !connect_pipe_stoppable(&pipe, CONNECT_TIMEOUT, Some(&stop)) {
            drop(pipe);
            continue;
        }
        if stop.load(Ordering::SeqCst) { break; }
        if clients.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
            drop(pipe);
            continue;
        }
        clients.fetch_add(1, Ordering::SeqCst);
        let client_id = format!("client-{next_client}");
        next_client += 1;
        let home = home.clone();
        let incoming = incoming.clone();
        let clients = clients.clone();
        let stop = stop.clone();
        let shutdown_replies = shutdown_replies.clone();
        let generations = generations.clone();
        let capabilities = capabilities.clone();
        let count_on_failure = clients.clone();
        if thread::Builder::new()
            .name(format!("fractal-ipc-{client_id}"))
            .spawn(move || connection_loop(pipe, home, host_epoch, client_id, incoming, clients, stop, shutdown_replies, generations, capabilities)).is_err() {
            count_on_failure.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

struct Pipe {
    owner: Arc<PipeOwner>,
}

struct PipeOwner {
    handle: HANDLE,
    poisoned: AtomicBool,
}

// Win32 permits concurrent handle operations; each I/O has its own stable
// OVERLAPPED/event/buffer. The handle closes only after its last I/O owner.
unsafe impl Send for PipeOwner {}
unsafe impl Sync for PipeOwner {}

impl Pipe {
    fn new(handle: HANDLE) -> Self {
        Self { owner: Arc::new(PipeOwner { handle, poisoned: AtomicBool::new(false) }) }
    }
    fn handle(&self) -> HANDLE { self.owner.handle }
}

impl Drop for PipeOwner {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.handle);
        }
    }
}

fn to_wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn create_pipe(name: &str, first_instance: bool) -> std::io::Result<Pipe> {
    let sid = current_user_sid_string()?;
    let sddl = format!("D:P(A;;GA;;;{sid})");
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    let sddl_w = to_wide(&sddl);
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl_w.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    let open_mode = PIPE_ACCESS_DUPLEX
        | FILE_FLAG_OVERLAPPED
        | if first_instance { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 };
    let pipe_mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
    let name_w = to_wide(name);
    let handle = unsafe {
        CreateNamedPipeW(
            name_w.as_ptr(),
            open_mode,
            pipe_mode,
            PIPE_UNLIMITED_INSTANCES,
            MAX_FRAME_BYTES as u32,
            MAX_FRAME_BYTES as u32,
            1000,
            &sa,
        )
    };
    unsafe {
        if !descriptor.is_null() {
            LocalFree(descriptor as *mut core::ffi::c_void);
        }
    }
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    Ok(Pipe::new(handle))
}

fn connect_pipe(pipe: &Pipe, timeout: Duration) -> bool {
    connect_pipe_stoppable(pipe, timeout, None)
}

fn connect_pipe_stoppable(pipe: &Pipe, timeout: Duration, stop: Option<&AtomicBool>) -> bool {
    let mut op = match PendingIo::new(pipe, Vec::new()) {
        Ok(op) => op,
        Err(_) => return false,
    };
    let ok = unsafe { ConnectNamedPipe(pipe.handle(), &mut *op.overlapped) };
    if ok == 0 {
        let code = unsafe { GetLastError() };
        if code == ERROR_IO_PENDING {
            return finish_io_stoppable(op, timeout, stop).is_ok();
        } else if code != ERROR_PIPE_CONNECTED {
            return false;
        }
    }
    true
}

/// Kernel-visible addresses must remain stable until completion, including
/// after CancelIoEx. A timed-out operation owns its buffer, event and pipe.
/// At most MAX_IO_OPERATIONS can exist, including retained cancellations.
struct PendingIo {
    pipe: Arc<PipeOwner>,
    overlapped: Box<OVERLAPPED>,
    buffer: Vec<u8>,
}

// Only the owning thread (or the retained-operation mutex) examines completion;
// the buffer/OVERLAPPED allocations do not move when this owner moves.
unsafe impl Send for PendingIo {}

impl PendingIo {
    fn new(pipe: &Pipe, buffer: Vec<u8>) -> std::io::Result<Self> {
        reap_io();
        if pipe.owner.poisoned.load(Ordering::SeqCst) {
            return Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "pipe has an incomplete cancelled operation"));
        }
        IO_OPERATIONS.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n|
            (n < MAX_IO_OPERATIONS).then_some(n + 1))
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::WouldBlock, "IPC I/O capacity exhausted by active or retained operations"))?;
        let event = match create_event() {
            Ok(event) => event,
            Err(error) => {
                IO_OPERATIONS.fetch_sub(1, Ordering::SeqCst);
                return Err(error);
            }
        };
        Ok(Self {
            pipe: pipe.owner.clone(),
            overlapped: Box::new(OVERLAPPED { hEvent: event, ..Default::default() }),
            buffer,
        })
    }

    fn completion(&self) -> Option<std::io::Result<usize>> {
        let mut bytes = 0;
        if unsafe { GetOverlappedResult(self.pipe.handle, &*self.overlapped, &mut bytes, 0) } != 0 {
            return Some(Ok(bytes as usize));
        }
        let code = unsafe { GetLastError() };
        if code == ERROR_IO_INCOMPLETE { None }
        else { Some(Err(std::io::Error::from_raw_os_error(code as i32))) }
    }
}

impl Drop for PendingIo {
    fn drop(&mut self) {
        close_event(self.overlapped.hEvent);
        IO_OPERATIONS.fetch_sub(1, Ordering::SeqCst);
    }
}

fn reap_io() {
    if let Some(retired) = RETIRED_IO.get() {
        retired.lock().unwrap_or_else(|e| e.into_inner())
            .retain(|op| op.completion().is_none());
    }
}

fn finish_io(op: PendingIo, timeout: Duration) -> std::io::Result<(PendingIo, usize)> {
    finish_io_stoppable(op, timeout, None)
}

fn finish_io_stoppable(op: PendingIo, timeout: Duration, stop: Option<&AtomicBool>) -> std::io::Result<(PendingIo, usize)> {
    let wait_deadline = Instant::now() + timeout;
    loop {
        if stop.is_some_and(|flag| flag.load(Ordering::SeqCst)) { break; }
        let remaining = wait_deadline.saturating_duration_since(Instant::now());
        let wait = if stop.is_some() { remaining.min(Duration::from_millis(10)) } else { remaining };
        if wait_event(op.overlapped.hEvent, wait) {
            if let Some(result) = op.completion() {
                return result.map(|bytes| (op, bytes));
            }
        }
        if Instant::now() >= wait_deadline { break; }
    }
    unsafe { CancelIoEx(op.pipe.handle, &*op.overlapped) };
    // Cancellation is only a request. Poll completion for a finite grace, then
    // quarantine the entire owned operation. Never wait on the authority loop.
    let deadline = Instant::now() + CANCEL_GRACE;
    loop {
        if let Some(result) = op.completion() {
            return match result {
                Ok(bytes) => Ok((op, bytes)),
                Err(_) => Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "pipe I/O deadline; cancellation completed")),
            };
        }
        if Instant::now() >= deadline { break; }
        wait_event(op.overlapped.hEvent, Duration::from_millis(5));
    }
    op.pipe.poisoned.store(true, Ordering::SeqCst);
    RETIRED_IO.get_or_init(|| Mutex::new(Vec::new()))
        .lock().unwrap_or_else(|e| e.into_inner()).push(op);
    Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "pipe I/O deadline; incomplete cancellation retained and connection closed"))
}

fn create_event() -> std::io::Result<HANDLE> {
    let handle = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
    if handle.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    Ok(handle)
}

fn close_event(handle: HANDLE) {
    if !handle.is_null() {
        unsafe { CloseHandle(handle) };
    }
}

fn wait_event(event: HANDLE, timeout: Duration) -> bool {
    let ms = timeout.as_millis().min(u32::MAX as u128) as u32;
    unsafe { WaitForSingleObject(event, ms) == WAIT_OBJECT_0 }
}

fn pipe_read(pipe: &Pipe, buffer: &mut [u8], timeout: Duration) -> std::io::Result<usize> {
    let len = buffer.len().min(MAX_FRAME_BYTES);
    let mut op = PendingIo::new(pipe, vec![0; len])?;
    let ok = unsafe { ReadFile(pipe.handle(), op.buffer.as_mut_ptr(), len as u32, std::ptr::null_mut(), &mut *op.overlapped) };
    if ok == 0 {
        let code = unsafe { GetLastError() };
        if code == ERROR_BROKEN_PIPE || code == ERROR_NO_DATA { return Ok(0); }
        if code != ERROR_IO_PENDING { return Err(std::io::Error::from_raw_os_error(code as i32)); }
    }
    let (op, transferred) = finish_io(op, timeout)?;
    buffer[..transferred].copy_from_slice(&op.buffer[..transferred]);
    Ok(transferred)
}

fn pipe_write_all(pipe: &Pipe, bytes: &[u8], timeout: Duration) -> std::io::Result<()> {
    let deadline = Instant::now() + timeout;
    let mut offset = 0usize;
    while offset < bytes.len() {
        let end = (offset + MAX_FRAME_BYTES + 1).min(bytes.len());
        let mut op = PendingIo::new(pipe, bytes[offset..end].to_vec())?;
        let ok = unsafe { WriteFile(pipe.handle(), op.buffer.as_ptr(), op.buffer.len() as u32, std::ptr::null_mut(), &mut *op.overlapped) };
        if ok == 0 {
            let code = unsafe { GetLastError() };
            if code != ERROR_IO_PENDING { return Err(std::io::Error::from_raw_os_error(code as i32)); }
        }
        let (_, transferred) = finish_io(op, deadline.saturating_duration_since(Instant::now()))?;
        if transferred == 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::WriteZero, "pipe wrote zero bytes"));
        }
        offset += transferred;
    }
    Ok(())
}

fn write_json<T: serde::Serialize>(pipe: &Pipe, value: &T) -> std::io::Result<()> {
    let mut bytes = serde_json::to_vec(value)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    if bytes.len() > MAX_FRAME_BYTES {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "outbound frame too large"));
    }
    bytes.push(b'\n');
    pipe_write_all(pipe, &bytes, WRITE_TIMEOUT)
}

struct FrameReader {
    buffer: Vec<u8>,
}

impl FrameReader {
    fn new() -> Self {
        Self { buffer: Vec::new() }
    }

    fn next(&mut self, pipe: &Pipe, timeout: Duration) -> std::io::Result<Option<Vec<u8>>> {
        loop {
            if let Some(pos) = self.buffer.iter().position(|b| *b == b'\n') {
                if pos > MAX_FRAME_BYTES {
                    self.buffer.clear();
                    return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "frame too large"));
                }
                let frame = self.buffer[..pos].to_vec();
                self.buffer.drain(..=pos);
                if frame.iter().all(u8::is_ascii_whitespace) {
                    continue;
                }
                return Ok(Some(frame));
            }
            if self.buffer.len() > MAX_FRAME_BYTES {
                self.buffer.clear();
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "frame too large"));
            }
            let mut chunk = [0u8; 8192];
            let n = pipe_read(pipe, &mut chunk, timeout)?;
            if n == 0 {
                if self.buffer.is_empty() {
                    return Ok(None);
                }
                return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "partial frame"));
            }
            self.buffer.extend_from_slice(&chunk[..n]);
            if self.buffer.len() > MAX_FRAME_BYTES && !self.buffer.contains(&b'\n') {
                self.buffer.clear();
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "frame too large"));
            }
        }
    }
}

fn write_hello(
    pipe: &Pipe,
    home: &Path,
    epoch: u64,
    client_generation: u64,
    seq: u64,
    ok: bool,
    error: &str,
) -> std::io::Result<()> {
    write_json(
        pipe,
        &ServerHello {
            protocol: PROTOCOL,
            kind: "hello".into(),
            home: home.display().to_string(),
            host_epoch: epoch,
            host_executable: None,
            client_id: String::new(),
            owner_capability: String::new(),
            client_generation,
            seq,
            ok,
            error: error.into(),
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn write_hello_owner(
    pipe: &Pipe,
    home: &Path,
    epoch: u64,
    client_generation: u64,
    client_id: &str,
    owner_capability: &str,
    seq: u64,
    ok: bool,
    error: &str,
) -> std::io::Result<()> {
    write_json(
        pipe,
        &ServerHello {
            protocol: PROTOCOL,
            kind: "hello".into(),
            home: home.display().to_string(),
            host_epoch: epoch,
            host_executable: std::env::current_exe().ok().filter(|p| p.to_str().is_some()),
            client_id: client_id.into(),
            owner_capability: owner_capability.into(),
            client_generation,
            seq,
            ok,
            error: error.into(),
        },
    )
}

fn connection_loop(
    pipe: Pipe,
    home: PathBuf,
    host_epoch: u64,
    client_id: String,
    incoming: SyncSender<ServerIncoming>,
    clients: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    shutdown_replies: Arc<AtomicUsize>,
    generations: Arc<AtomicU64>,
    capabilities: Arc<Mutex<HashMap<String, OwnerBinding>>>,
) {
    struct ClientCount(Arc<AtomicUsize>);
    impl Drop for ClientCount {
        fn drop(&mut self) { self.0.fetch_sub(1, Ordering::SeqCst); }
    }
    let _count = ClientCount(clients);
    let mut frames = FrameReader::new();
    let hello_bytes = match frames.next(&pipe, READ_TIMEOUT) {
        Ok(Some(bytes)) => bytes,
        _ => return,
    };
    let hello: ClientHello = match serde_json::from_slice(&hello_bytes) {
        Ok(hello) => hello,
        Err(e) => {
            let _ = write_hello(&pipe, &home, host_epoch, 0, 0, false, &format!("invalid hello: {e}"));
            return;
        }
    };
    if hello.protocol != PROTOCOL || hello.kind != "hello" {
        let _ = write_hello(&pipe, &home, host_epoch, 0, 0, false, "protocol/hello mismatch");
        return;
    }
    let requested = match std::fs::canonicalize(&hello.home) {
        Ok(path) => path,
        Err(_) => {
            let _ = write_hello(&pipe, &home, host_epoch, 0, 0, false, "hello home unavailable");
            return;
        }
    };
    if requested != home {
        let _ = write_hello(&pipe, &home, host_epoch, 0, 0, false, "hello home mismatch");
        return;
    }
    let Some((peer_pid, peer_created)) = peer_process_identity(pipe.handle()) else {
        let _ = write_hello(&pipe, &home, host_epoch, 0, 0, false, "peer process identity unavailable");
        return;
    };
    if !process_is_current_user(peer_pid)
        || !pipe_sessions(pipe.handle()).is_some_and(|(client, server)| client == server)
    {
        let _ = write_hello(&pipe, &home, host_epoch, 0, 0, false, "peer SID does not match host user");
        return;
    }
    if hello.role.is_empty() {
        let _ = write_hello(&pipe, &home, host_epoch, 0, 0, false, "client role missing");
        return;
    }
    let linked = if hello.owner_capability.is_empty() {
        None
    } else {
        let binding = capabilities
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(&hello.owner_capability)
            .cloned();
        let Some(binding) = binding else {
            let _ = write_hello(&pipe, &home, host_epoch, 0, 0, false, "owner capability is not current");
            return;
        };
        if binding.pid != peer_pid || binding.created != peer_created {
            let _ = write_hello(&pipe, &home, host_epoch, 0, 0, false, "owner capability belongs to another process incarnation");
            return;
        }
        Some(binding)
    };
    let client_generation = generations.fetch_add(1, Ordering::SeqCst).saturating_add(1);
    let (owner_capability, capability_key) = if linked.is_none() {
        let capability = uuid::Uuid::new_v4().to_string();
        capabilities
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(capability.clone(), OwnerBinding {
                client_id: client_id.clone(),
                generation: client_generation,
                pid: peer_pid,
                created: peer_created,
            });
        (capability.clone(), Some(capability))
    } else {
        (hello.owner_capability.clone(), None)
    };
    let _capability_guard = capability_key.map(|key| CapabilityGuard {
        map: capabilities.clone(),
        key,
    });
    let owner_client_id = linked.as_ref().map(|binding| binding.client_id.clone());
    let owner_generation = linked.as_ref().map(|binding| binding.generation);
    if incoming
        .try_send(ServerIncoming::Connected {
            client_id: client_id.clone(),
            client_generation,
            owner_client_id: owner_client_id.clone(),
            owner_generation,
        })
        .is_err()
    {
        let _ = write_hello(&pipe, &home, host_epoch, 0, 0, false, "host is not accepting connections");
        return;
    }
    if write_hello_owner(
        &pipe,
        &home,
        host_epoch,
        client_generation,
        &client_id,
        &owner_capability,
        0,
        true,
        "",
    )
    .is_err()
    {
        return;
    }
    loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let frame = loop {
            match frames.next(&pipe, Duration::from_secs(2)) {
                Ok(Some(frame)) => break Some(frame),
                Ok(None) => break None,
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
                    if stop.load(Ordering::SeqCst) {
                        break None;
                    }
                    continue;
                }
                Err(_) => break None,
            }
        };
        let Some(frame) = frame else { break };
        let command: CommandEnvelope = match serde_json::from_slice(&frame) {
            Ok(c) => c,
            Err(e) => {
                let _ = write_hello(&pipe, &home, host_epoch, 0, 0, false, &format!("invalid command JSON: {e}"));
                break;
            }
        };
        if command.protocol != PROTOCOL || command.kind != "command" {
            let _ = write_hello(&pipe, &home, host_epoch, 0, 0, false, "command protocol mismatch");
            break;
        }
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        // Registered before reactor admission, so shutdown cannot miss its
        // delivery barrier. The guard also releases it on any I/O failure.
        struct ShutdownReply(Option<Arc<AtomicUsize>>);
        impl Drop for ShutdownReply {
            fn drop(&mut self) {
                if let Some(count) = &self.0 { count.fetch_sub(1, Ordering::SeqCst); }
            }
        }
        let shutdown_request = command.op == crate::protocol::OP_SHUTDOWN;
        let _shutdown_reply = ShutdownReply(if shutdown_request {
            shutdown_replies.fetch_add(1, Ordering::SeqCst);
            Some(shutdown_replies.clone())
        } else { None });
        if incoming.try_send(ServerIncoming::Command {
            client_id: client_id.clone(),
            client_generation,
            owner_client_id: owner_client_id.clone(),
            owner_generation,
            command,
            reply: reply_tx,
        }).is_err() {
            break;
        }
        match reply_rx.recv_timeout(Duration::from_secs(70)) {
            Ok(reply) => {
                if write_json(&pipe, &reply).is_err() {
                    break;
                }
                if shutdown_request && reply.receipt.outcome == "accepted" {
                    // DisconnectNamedPipe discards unread buffered data. Wait
                    // for the client to read the receipt before disconnecting.
                    let deadline = Instant::now() + SHUTDOWN_ACK_GRACE;
                    loop {
                        let remaining = deadline.saturating_duration_since(Instant::now());
                        if remaining.is_zero() { break; }
                        match frames.next(&pipe, remaining) {
                            Ok(Some(bytes)) => {
                                if serde_json::from_slice::<serde_json::Value>(&bytes).ok()
                                    .is_some_and(|ack| shutdown_ack_matches(&ack, host_epoch, &reply.receipt.request_id)) { break; }
                                // Unrelated frames neither execute a second
                                // command nor acknowledge this receipt.
                            }
                            _ => break,
                        }
                    }
                    break;
                }
            }
            Err(_) => {
                let _ = write_hello(&pipe, &home, host_epoch, 0, 0, false, "host reply deadline");
                break;
            }
        }
    }
    unsafe { DisconnectNamedPipe(pipe.handle()) };
    let _ = incoming.try_send(ServerIncoming::Disconnected { client_id });
}

fn shutdown_ack_matches(ack: &serde_json::Value, host_epoch: u64, request_id: &str) -> bool {
    ack.get("protocol").and_then(|v| v.as_u64()) == Some(PROTOCOL as u64)
        && ack.get("kind").and_then(|v| v.as_str()) == Some("shutdown_receipt_ack")
        && ack.get("host_epoch").and_then(|v| v.as_u64()) == Some(host_epoch)
        && ack.get("request_id").and_then(|v| v.as_str()) == Some(request_id)
}

fn open_pipe(name: &str) -> std::io::Result<Pipe> {
    let wide = to_wide(name);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OVERLAPPED,
                std::ptr::null_mut(),
            )
        };
        if handle != INVALID_HANDLE_VALUE && !handle.is_null() {
            return Ok(Pipe::new(handle));
        }
        let code = unsafe { GetLastError() };
        if code == ERROR_FILE_NOT_FOUND || code == ERROR_PATH_NOT_FOUND {
            return Err(std::io::Error::from_raw_os_error(code as i32));
        }
        if code == ERROR_PIPE_BUSY {
            unsafe { WaitNamedPipeW(wide.as_ptr(), 500) };
        } else if code == ERROR_ACCESS_DENIED {
            return Err(std::io::Error::from_raw_os_error(code as i32));
        }
        if Instant::now() >= deadline {
            return Err(std::io::Error::from_raw_os_error(code as i32));
        }
        thread::sleep(Duration::from_millis(100));
    }
}

pub struct Client {
    io: Mutex<(Pipe, FrameReader)>,
    pub home: PathBuf,
    pub host_epoch: u64,
    pub host_executable: Option<PathBuf>,
    pub initial_seq: u64,
    pub server_client_id: String,
    pub owner_capability: String,
    closed: AtomicBool,
}

impl Client {
    pub fn attach(home: &Path, role: &str) -> std::io::Result<Self> {
        Self::attach_with_owner(home, role, "")
    }

    pub fn attach_control(home: &Path, role: &str, owner_capability: &str) -> std::io::Result<Self> {
        if owner_capability.is_empty() {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "owner capability missing"));
        }
        Self::attach_with_owner(home, role, owner_capability)
    }

    fn attach_with_owner(home: &Path, role: &str, owner_capability: &str) -> std::io::Result<Self> {
        // Attaching is observational. Demand-start callers create/claim a home
        // separately; status/inspect must not create a missing directory.
        let home = std::fs::canonicalize(home)?;
        let name = pipe_name(&home);
        let pipe = open_pipe(&name)?;
        let mut server_pid = 0;
        if unsafe { GetNamedPipeServerProcessId(pipe.handle(), &mut server_pid) } == 0
            || !process_is_current_user(server_pid) {
            return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "host peer user/logon identity mismatch"));
        }
        let hello = ClientHello {
            protocol: PROTOCOL,
            kind: "hello".into(),
            home: home.display().to_string(),
            role: role.into(),
            client_id: format!("{}-{}", role, std::process::id()),
            owner_capability: owner_capability.into(),
        };
        write_json(&pipe, &hello)?;
        let mut frames = FrameReader::new();
        let bytes = frames
            .next(&pipe, READ_TIMEOUT)?
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "host closed before hello"))?;
        let server: ServerHello = serde_json::from_slice(&bytes)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        if server.protocol != PROTOCOL || server.kind != "hello" || !server.ok {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("host refused attach: {}", server.error),
            ));
        }
        if server.host_epoch == 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "host epoch missing"));
        }
        let returned_home = std::fs::canonicalize(&server.home)?;
        if !returned_home.as_os_str().to_string_lossy().eq_ignore_ascii_case(&home.as_os_str().to_string_lossy()) {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "host home mismatch; attach refused"));
        }
        Ok(Self {
            io: Mutex::new((pipe, frames)),
            home,
            host_epoch: server.host_epoch,
            // Older hosts omit their image path. In that case the window can
            // still observe the process serving this same connected pipe.
            host_executable: server.host_executable.filter(|p| p.is_absolute()).or_else(|| {
                if role == "window" { process_image_path(server_pid) } else { None }
            }),
            initial_seq: server.seq,
            server_client_id: server.client_id,
            owner_capability: server.owner_capability,
            closed: AtomicBool::new(false),
        })
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    pub fn call(&self, mut command: CommandEnvelope, timeout: Duration) -> std::io::Result<WireReply> {
        if self.is_closed() { return Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "client is detached; reattach before issuing a new command")); }
        if command.expected_epoch.is_none() { command.expected_epoch = Some(self.host_epoch); }
        let mut io = self.io.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(e) = write_json(&io.0, &command) {
            self.closed.store(true, Ordering::SeqCst);
            return Err(e);
        }
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                self.closed.store(true, Ordering::SeqCst);
                return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "host reply timed out"));
            }
            let (pipe, frames) = &mut *io;
            let bytes = match frames.next(pipe, remaining.min(READ_TIMEOUT)) {
                Ok(Some(bytes)) => bytes,
                Ok(None) => {
                    self.closed.store(true, Ordering::SeqCst);
                    return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "host closed"));
                }
                Err(e) => {
                    self.closed.store(true, Ordering::SeqCst);
                    return Err(e);
                }
            };
            let value: serde_json::Value = match serde_json::from_slice(&bytes) {
                Ok(value) => value,
                Err(e) => return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
            };
            match value.get("kind").and_then(|v| v.as_str()) {
                Some("reply") => {
                    let reply: WireReply = serde_json::from_slice(&bytes)
                        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
                    if reply.receipt.request_id == command.request_id {
                        if reply.snapshot.as_ref().is_some_and(|s| s.host_epoch != self.host_epoch) {
                            self.closed.store(true, Ordering::SeqCst);
                            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "host epoch changed; reset required"));
                        }
                        if command.op == crate::protocol::OP_SHUTDOWN && reply.receipt.outcome == "accepted" {
                            // We already possess the receipt: failure to ACK
                            // cannot turn admission into rejection or trigger a
                            // resend. The owner still has a finite exit grace.
                            let _ = write_json(pipe, &serde_json::json!({
                                "protocol": PROTOCOL, "kind": "shutdown_receipt_ack",
                                "host_epoch": self.host_epoch, "request_id": command.request_id,
                            }));
                            self.closed.store(true, Ordering::SeqCst);
                        }
                        return Ok(reply);
                    }
                    // A late reply for another request is not applied as this
                    // request's receipt; keep waiting within the same deadline.
                }
                Some("hello") => {
                    if value.get("ok").and_then(|v| v.as_bool()) == Some(false) {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::PermissionDenied,
                            value.get("error").and_then(|v| v.as_str()).unwrap_or("host refused").to_string(),
                        ));
                    }
                }
                _ => {}
            }
        }
    }

    pub fn snapshot(&self) -> std::io::Result<WireReply> {
        let request_id = crate::model::new_id("rpc");
        self.call(
            CommandEnvelope {
                protocol: PROTOCOL,
                kind: "command".into(),
                request_id,
                op: crate::protocol::OP_SNAPSHOT.into(),
                target: serde_json::Value::Null,
                payload: serde_json::Value::Null,
                expected_seq: None,
                expected_epoch: Some(self.host_epoch),
            },
            Duration::from_secs(10),
        )
    }
}

fn owned_token_sid() -> std::io::Result<Vec<u8>> {
    let mut token: HANDLE = std::ptr::null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let result = token_sid(token);
    unsafe { CloseHandle(token) };
    result
}

fn token_sid(token: HANDLE) -> std::io::Result<Vec<u8>> {
    let mut needed = 0u32;
    unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed) };
    if needed == 0 || needed > 64 * 1024 {
        return Err(std::io::Error::last_os_error());
    }
    let mut buffer = vec![0u8; needed as usize];
    if unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            needed,
            &mut needed,
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error());
    }
    let user = unsafe { &*(buffer.as_ptr() as *const TOKEN_USER) };
    let sid = user.User.Sid;
    if sid.is_null() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "token has no user SID"));
    }
    let len = unsafe { GetLengthSid(sid) } as usize;
    if len == 0 || len > 1024 {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid SID length"));
    }
    let mut copy = vec![0u8; len];
    unsafe { std::ptr::copy_nonoverlapping(sid as *const u8, copy.as_mut_ptr(), len) };
    Ok(copy)
}

fn current_user_sid_string() -> std::io::Result<String> {
    let sid_bytes = owned_token_sid()?;
    let sid = sid_bytes.as_ptr() as PSID;
    let mut text: *mut u16 = std::ptr::null_mut();
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let mut len = 0usize;
    while unsafe { *text.add(len) } != 0 {
        len += 1;
        if len > 256 {
            break;
        }
    }
    let string = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) });
    unsafe { LocalFree(text as *mut core::ffi::c_void) };
    Ok(string)
}

fn peer_process_identity(pipe: HANDLE) -> Option<(u32, u64)> {
    let mut pid = 0u32;
    if unsafe { GetNamedPipeClientProcessId(pipe, &mut pid) } == 0 || pid == 0 {
        return None;
    }
    let created = process_created(pid)?;
    Some((pid, created))
}

fn process_created(pid: u32) -> Option<u64> {
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return None;
    }
    let mut creation = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let mut exit = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let mut kernel = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let mut user = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let ok = unsafe { GetProcessTimes(process, &mut creation, &mut exit, &mut kernel, &mut user) } != 0;
    unsafe { CloseHandle(process) };
    ok.then(|| ((creation.dwHighDateTime as u64) << 32) | creation.dwLowDateTime as u64)
}

fn token_logon(token: HANDLE) -> std::io::Result<(u32, i32)> {
    let mut statistics = TOKEN_STATISTICS::default();
    let mut needed = 0;
    if unsafe { GetTokenInformation(token, TokenStatistics, (&mut statistics as *mut TOKEN_STATISTICS).cast(), std::mem::size_of::<TOKEN_STATISTICS>() as u32, &mut needed) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok((statistics.AuthenticationId.LowPart, statistics.AuthenticationId.HighPart))
}

fn own_logon() -> std::io::Result<(u32, i32)> {
    let mut token = std::ptr::null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 { return Err(std::io::Error::last_os_error()); }
    let result = token_logon(token);
    unsafe { CloseHandle(token) };
    result
}

fn process_image_path(pid: u32) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;

    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return None;
    }
    let mut buffer = vec![0_u16; 32_768];
    let mut length = buffer.len() as u32;
    let read = unsafe { QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut length) };
    unsafe { CloseHandle(process); }
    if read == 0 {
        return None;
    }
    Some(std::ffi::OsString::from_wide(&buffer[..length as usize]).into())
}

fn process_is_current_user(pid: u32) -> bool {
    if pid == 0 { return false; }
    let own = match owned_token_sid() {
        Ok(s) => s,
        Err(_) => return false,
    };
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return false;
    }
    let mut token: HANDLE = std::ptr::null_mut();
    let opened = unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) };
    unsafe { CloseHandle(process) };
    if opened == 0 {
        return false;
    }
    let peer = token_sid(token);
    let same_logon = token_logon(token).ok().zip(own_logon().ok()).is_some_and(|(peer, own)| peer == own);
    unsafe { CloseHandle(token) };
    let Ok(peer) = peer else { return false };
    if !same_logon || peer.len() != own.len() {
        return false;
    }
    unsafe { EqualSid(peer.as_ptr() as PSID, own.as_ptr() as PSID) != 0 }
}

/// Optional safe metadata for diagnostics/tests: the server-side session SID
/// must match the client session. Both IDs are integers, no auth bytes.
pub fn pipe_sessions(pipe: HANDLE) -> Option<(u32, u32)> {
    let mut client = 0u32;
    let mut server = 0u32;
    if unsafe { GetNamedPipeClientSessionId(pipe, &mut client) } == 0
        || unsafe { GetNamedPipeServerSessionId(pipe, &mut server) } == 0
    {
        return None;
    }
    Some((client, server))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopping_a_listener_cancels_its_owned_pending_connect_promptly() {
        let name = format!(r"\\.\pipe\fractal-io-test-{}", crate::model::new_id("stopped-connect"));
        let pipe = create_pipe(&name, true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let signal = stop.clone();
        let cancel = thread::spawn(move || { thread::sleep(Duration::from_millis(20)); signal.store(true, Ordering::SeqCst); });
        let started = Instant::now();
        assert!(!connect_pipe_stoppable(&pipe, Duration::from_secs(30), Some(&stop)));
        assert!(started.elapsed() < Duration::from_secs(1), "a stopped listener must not retain its 30s pending connect");
        cancel.join().unwrap();
    }

    #[test]
    #[ignore = "worker IPC environment denies local pipe; Root runs this on normal Windows"]
    fn control_lane_is_linked_to_the_ordinary_peer_incarnation() {
        let dir = tempfile::tempdir().unwrap();
        let server = start_server(dir.path(), 51).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut last = String::new();
        let ordinary = loop {
            match Client::attach(dir.path(), "window") {
                Ok(client) => break client,
                Err(error) => last = error.to_string(),
            }
            assert!(Instant::now() < deadline, "ordinary attach failed: {last}");
            thread::sleep(Duration::from_millis(5));
        };
        let Ok(ServerIncoming::Connected { client_id: ordinary_id, client_generation: ordinary_generation, owner_client_id: None, .. }) =
            server.incoming.recv_timeout(Duration::from_secs(2)) else { panic!("ordinary handshake missing"); };
        assert!(!ordinary.owner_capability.is_empty());
        let control = Client::attach_control(dir.path(), "viewer-control", &ordinary.owner_capability).unwrap();
        let Ok(ServerIncoming::Connected { client_id: control_id, owner_client_id, owner_generation, .. }) =
            server.incoming.recv_timeout(Duration::from_secs(2)) else { panic!("control handshake missing"); };
        assert_ne!(control_id, ordinary_id);
        assert_eq!(owner_client_id.as_deref(), Some(ordinary_id.as_str()));
        assert_eq!(owner_generation, Some(ordinary_generation));
        let outsider = Client::attach(dir.path(), "window").unwrap();
        let Ok(ServerIncoming::Connected { owner_client_id: outsider_owner, .. }) =
            server.incoming.recv_timeout(Duration::from_secs(2)) else { panic!("outsider handshake missing"); };
        assert!(outsider_owner.is_none());
        assert_ne!(outsider.owner_capability, ordinary.owner_capability);
        drop(control);
        drop(ordinary);
        drop(outsider);
        server.stop();
    }

    #[test]
    fn shutdown_delivery_barrier_waits_for_the_exact_receipt_read_ack() {
        let dir = tempfile::tempdir().unwrap();
        let server = start_server(dir.path(), 41).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        let client = loop {
            if let Ok(client) = Client::attach(dir.path(), "owned-shutdown-regression") { break client; }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        };
        let command = CommandEnvelope { protocol: PROTOCOL, kind: "command".into(), request_id: "shutdown-one".into(),
            op: crate::protocol::OP_SHUTDOWN.into(), target: serde_json::Value::Null, payload: serde_json::Value::Null,
            expected_seq: None, expected_epoch: Some(41) };
        let mut io = client.io.lock().unwrap();
        write_json(&io.0, &command).unwrap();
        // A confirmed attach now publishes Connected before any addressed
        // command. Consume that exact handshake, then wait for this command.
        let connected = server.incoming.recv_timeout(Duration::from_secs(2)).unwrap();
        let ServerIncoming::Connected { .. } = connected else { panic!("missing confirmed handshake"); };
        let ServerIncoming::Command { reply, .. } = server.incoming.recv_timeout(Duration::from_secs(2)).unwrap() else { panic!("missing command"); };
        reply.send(WireReply { protocol: PROTOCOL, kind: "reply".into(),
            receipt: crate::model::CommandReceipt::accepted("shutdown-one", crate::protocol::OP_SHUTDOWN, 1, "admitted"),
            snapshot_seq: 1, snapshot: None }).unwrap();
        server.stop();
        let (done_tx, done_rx) = mpsc::channel();
        let owner = thread::spawn(move || { done_tx.send(server.drain_shutdown_replies()).unwrap(); });
        assert!(done_rx.recv_timeout(Duration::from_millis(50)).is_err(), "queue/write is not a client read ACK");
        let (pipe, frames) = &mut *io;
        let bytes = frames.next(pipe, Duration::from_secs(1)).unwrap().unwrap();
        let received: WireReply = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(received.receipt.request_id, "shutdown-one");
        assert!(!shutdown_ack_matches(&serde_json::json!({"protocol": PROTOCOL, "kind":"shutdown_receipt_ack", "host_epoch":40,"request_id":"shutdown-one"}),41,"shutdown-one"));
        assert!(!shutdown_ack_matches(&serde_json::json!({"protocol": PROTOCOL, "kind":"shutdown_receipt_ack", "host_epoch":41,"request_id":"another"}),41,"shutdown-one"));
        write_json(pipe, &serde_json::json!({"protocol": PROTOCOL, "kind":"shutdown_receipt_ack", "host_epoch":41,"request_id":"another"})).unwrap();
        assert!(done_rx.recv_timeout(Duration::from_millis(50)).is_err(), "another request's ACK must not release this delivery barrier");
        write_json(pipe, &serde_json::json!({"protocol": PROTOCOL, "kind":"shutdown_receipt_ack", "host_epoch":41,"request_id":"shutdown-one"})).unwrap();
        assert!(done_rx.recv_timeout(Duration::from_secs(1)).unwrap());
        owner.join().unwrap();
    }

    fn pair() -> (Pipe, Pipe) {
        let name = format!(r"\\.\pipe\fractal-io-test-{}", crate::model::new_id("pipe"));
        let server = create_pipe(&name, true).unwrap();
        let join = thread::spawn(move || {
            assert!(connect_pipe(&server, Duration::from_secs(2)));
            server
        });
        let client = open_pipe(&name).unwrap();
        (join.join().unwrap(), client)
    }

    #[test]
    fn cancelling_pending_connect_and_read_preserves_owned_lifetimes() {
        for _ in 0..12 {
            let name = format!(r"\\.\pipe\fractal-io-test-{}", crate::model::new_id("connect"));
            let pipe = create_pipe(&name, true).unwrap();
            assert!(!connect_pipe(&pipe, Duration::from_millis(1)));
        }
        let (server, client) = pair();
        for _ in 0..12 {
            let mut borrowed = [0u8; 8];
            assert_eq!(pipe_read(&server, &mut borrowed, Duration::from_millis(1)).unwrap_err().kind(), std::io::ErrorKind::TimedOut);
            assert_eq!(borrowed, [0; 8]);
        }
        pipe_write_all(&client, b"after-cancel", Duration::from_secs(1)).unwrap();
        let mut buffer = [0u8; 32];
        let n = pipe_read(&server, &mut buffer, Duration::from_secs(1)).unwrap();
        assert_eq!(&buffer[..n], b"after-cancel");
    }

    #[test]
    fn stalled_reader_has_a_finite_write_deadline_and_safe_disconnect() {
        let (server, client) = pair();
        let started = Instant::now();
        let error = pipe_write_all(&server, &vec![42; 4 * MAX_FRAME_BYTES], Duration::from_millis(5)).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(2));
        drop(client);
        drop(server);
        reap_io();
    }
}
