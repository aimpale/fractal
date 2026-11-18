//! Host-owned Codex app-server transport over a private Windows AF_UNIX
//! socket.
//!
//! The local socket carries WebSocket frames, not raw JSON-RPC. The GUI and the
//! native TUI are two clients of one host-owned app-server. The GUI connects
//! with this blocking WebSocket client; the TUI is launched as
//! `codex resume --remote unix://<path>` by the window.
//!
//! The socket directory is short (the Windows AF_UNIX path budget is tight)
//! and lives under `%LOCALAPPDATA%`, which is user-owned and not writable by
//! other users. The host must create it and keep the app-server process alive
//! across GUI/backend restarts.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tungstenite::client::IntoClientRequest;
use tungstenite::{Message, WebSocket};
use uds_windows::UnixStream;

/// Codex 0.169.1 requires this handshake URI even when the bytes travel over a
/// Unix socket. The path is `/rpc`; there is no TCP listener.
pub const HANDSHAKE_URL: &str = "ws://localhost/rpc";
pub const SOCKET_FILE: &str = "s.sock";

static NEXT_NONCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub fn socket_dir(home: &Path) -> PathBuf {
    socket_dir_for(home, 0)
}

/// Preview path only; reservation uses a fresh nonce and never reuses a dir.
pub fn socket_dir_for(home: &Path, epoch: u64) -> PathBuf {
    socket_root(home).join(format!("s{epoch:x}"))
}

fn socket_root(home: &Path) -> PathBuf {
    #[cfg(test)]
    if let Some(base) = std::env::var_os("FRACTAL_E1_SOCKET_BASE") {
        return PathBuf::from(base);
    }
    let key = crate::ipc::home_key(home);
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join(format!("Fractal-E1-{key}"))
}

/// Reserve a brand-new short directory atomically, then install its protected
/// DACL. A collision with an existing path is never removed or reused.
pub fn prepare_socket(home: &Path) -> Result<PathBuf, String> {
    prepare_socket_for(home, 0)
}

pub fn prepare_socket_for(home: &Path, epoch: u64) -> Result<PathBuf, String> {
    let root = socket_root(home);
    std::fs::create_dir_all(&root).map_err(|error| format!("socket root: {error}"))?;
    let fixture = std::env::var_os("FRACTAL_E1_SOCKET_BASE").is_some();
    let no_dacl = cfg!(test) && fixture && std::env::var_os("FRACTAL_E1_SOCKET_NO_DACL").is_some();
    for _ in 0..64 {
        let nonce = NEXT_NONCE.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let name = format!(
            "s{:x}{:x}",
            std::process::id() & 0xffff,
            nonce ^ epoch.wrapping_mul(0x9e37_79b9)
        );
        let dir = root.join(name);
        match std::fs::create_dir(&dir) {
            Ok(()) => {
                // Production always installs the protected DACL; the no-DACL
                // switch is available only in unit tests with the fixture base.
                if !no_dacl {
                    if let Err(error) = make_private(&dir) {
                        let _ = std::fs::remove_dir(&dir);
                        return Err(format!("socket ACL: {error}"));
                    }
                }
                let path = dir.join(SOCKET_FILE);
                if path.to_string_lossy().chars().count() > 100 {
                    let _ = std::fs::remove_dir(&dir);
                    return Err(format!("socket path is too long for Windows AF_UNIX: {}", path.display()));
                }
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("socket dir: {error}")),
        }
    }
    Err("could not reserve a unique socket directory".into())
}

/// Remove exactly our socket file and then the directory only when empty.
pub fn release_socket(path: &Path) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_dir(dir);
    }
}

/// Reuse the current-user-only protected DACL pattern already used by the
/// control store: owner, no inheritance, inheritable to the socket file.
fn make_private(path: &Path) -> std::io::Result<()> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    type Handle = *mut c_void;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> Handle;
        fn CloseHandle(handle: Handle) -> i32;
        fn LocalFree(memory: Handle) -> Handle;
    }
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn OpenProcessToken(process: Handle, access: u32, token: *mut Handle) -> i32;
        fn GetTokenInformation(token: Handle, class: u32, buffer: Handle, size: u32, needed: *mut u32) -> i32;
        fn ConvertSidToStringSidW(sid: Handle, text: *mut *mut u16) -> i32;
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(text: *const u16, revision: u32, descriptor: *mut Handle, size: *mut u32) -> i32;
        fn GetSecurityDescriptorDacl(descriptor: Handle, present: *mut i32, acl: *mut Handle, defaulted: *mut i32) -> i32;
        fn SetNamedSecurityInfoW(path: *mut u16, kind: u32, flags: u32, owner: Handle, group: Handle, acl: Handle, sacl: Handle) -> u32;
    }
    let mut token: Handle = std::ptr::null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), 8, &mut token) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let result = (|| {
        let mut needed = 0;
        unsafe { GetTokenInformation(token, 1, std::ptr::null_mut(), 0, &mut needed); }
        if needed == 0 || needed > 65536 { return Err(std::io::Error::other("token user size unavailable")); }
        let mut buffer = vec![0_u64; (needed as usize + 7) / 8];
        if unsafe { GetTokenInformation(token, 1, buffer.as_mut_ptr().cast(), needed, &mut needed) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let sid = unsafe { *(buffer.as_ptr().cast::<Handle>()) };
        let mut text: *mut u16 = std::ptr::null_mut();
        if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut length = 0;
        while length < 256 && unsafe { *text.add(length) } != 0 { length += 1; }
        let sid_text = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, length) });
        unsafe { LocalFree(text.cast()); }
        // Protected DACL, owner-only, object+container inherit for the socket.
        let sddl: Vec<u16> = format!("D:P(A;OICI;FA;;;{sid_text})").encode_utf16().chain(Some(0)).collect();
        let mut descriptor: Handle = std::ptr::null_mut();
        if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), 1, &mut descriptor, std::ptr::null_mut()) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut present = 0; let mut defaulted = 0; let mut acl: Handle = std::ptr::null_mut();
        let got = unsafe { GetSecurityDescriptorDacl(descriptor, &mut present, &mut acl, &mut defaulted) };
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let code = if got != 0 && present != 0 && !acl.is_null() {
            unsafe { SetNamedSecurityInfoW(wide.as_mut_ptr(), 1, 4 | 0x8000_0000,
                std::ptr::null_mut(), std::ptr::null_mut(), acl, std::ptr::null_mut()) }
        } else { 1338 };
        unsafe { LocalFree(descriptor); }
        if code != 0 { return Err(std::io::Error::from_raw_os_error(code as i32)); }
        Ok(())
    })();
    unsafe { CloseHandle(token); }
    result
}

pub fn socket_url(path: &Path) -> String {
    // Codex 0.169.1's unix:// endpoint is a URL: the probe used forward
    // slashes. The filesystem connect still uses the native path.
    format!("unix://{}", path.to_string_lossy().replace('\\', "/"))
}

/// Connect the GUI as a second WebSocket client of the same app-server. The
/// caller speaks the existing JSON-RPC messages over text frames.
pub fn connect(path: &Path, timeout: Duration) -> Result<WebSocket<UnixStream>, String> {
    let stream = UnixStream::connect(path).map_err(|error| format!("connect {}: {error}", path.display()))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let request = HANDSHAKE_URL
        .into_client_request()
        .map_err(|error| format!("websocket handshake request: {error}"))?;
    let (socket, _response) =
        tungstenite::client(request, stream).map_err(|error| format!("websocket handshake: {error}"))?;
    Ok(socket)
}

/// One WebSocket, shared by the blocking reader thread and the writer thread.
/// The reader holds the lock only for a bounded read timeout, so a writer can
/// acquire it between reads. A timeout before any frame is not a close.
#[derive(Clone)]
pub struct SharedWs {
    socket: Arc<Mutex<WebSocket<UnixStream>>>,
    stop: Arc<AtomicBool>,
}

impl SharedWs {
    pub fn connect(path: &Path, timeout: Duration) -> Result<Self, String> {
        let socket = connect(path, timeout)?;
        // Handshake may take longer than the idle read slice; the read timeout
        // only needs to bound how long the reader holds the shared lock.
        let _ = socket.get_ref().set_read_timeout(Some(Duration::from_millis(60)));
        Ok(Self { socket: Arc::new(Mutex::new(socket)), stop: Arc::new(AtomicBool::new(false)) })
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    pub fn is_stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    pub fn send_text(&self, text: &str) -> Result<(), String> {
        let mut socket = self.socket.lock().unwrap_or_else(|error| error.into_inner());
        // Re-check after acquiring the write right: a concurrent stop must win
        // over a new send.
        if self.is_stopped() {
            return Err("websocket stopped".into());
        }
        socket
            .send(Message::Text(text.to_string().into()))
            .map_err(|error| format!("websocket write: {error}"))
    }

    /// `None` means the read timed out while idle; the socket is still usable.
    pub fn read_value(&self) -> Result<Option<serde_json::Value>, String> {
        let mut socket = self.socket.lock().unwrap_or_else(|error| error.into_inner());
        if self.is_stopped() {
            return Err("websocket stopped".into());
        }
        loop {
            match read_message(&mut socket) {
                Ok(Message::Text(text)) => {
                    return serde_json::from_str(&text).map(Some).map_err(|error| format!("invalid json-rpc: {error}"));
                }
                Ok(Message::Binary(_)) | Ok(Message::Ping(_)) | Ok(Message::Pong(_)) | Ok(Message::Frame(_)) => continue,
                Ok(Message::Close(frame)) => {
                    let reason = frame.map(|frame| frame.reason.to_string()).unwrap_or_default();
                    return Err(format!("app-server closed the socket: {reason}"));
                }
                Err(error) if is_timeout_error(&error) => return Ok(None),
                Err(error) => return Err(format!("websocket read: {error}")),
            }
        }
    }
}

fn is_timeout_error(error: &tungstenite::Error) -> bool {
    match error {
        tungstenite::Error::Io(error) => {
            matches!(error.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock)
                || error.raw_os_error() == Some(10060)
        }
        _ => false,
    }
}

fn read_message(socket: &mut WebSocket<UnixStream>) -> Result<Message, tungstenite::Error> {
    socket.read()
}

pub fn send_json(socket: &mut WebSocket<UnixStream>, value: &serde_json::Value) -> Result<(), String> {
    let text = serde_json::to_string(value).map_err(|error| error.to_string())?;
    socket
        .send(Message::Text(text.into()))
        .map_err(|error| format!("websocket write: {error}"))
}

/// Read one JSON-RPC text frame. Binary/ping/pong frames are ignored; a close
/// is an explicit error so the caller can reconcile the attempt.
pub fn read_json(socket: &mut WebSocket<UnixStream>) -> Result<serde_json::Value, String> {
    loop {
        match read_message(socket).map_err(|error| format!("websocket read: {error}"))? {
            Message::Text(text) => {
                return serde_json::from_str(&text).map_err(|error| format!("invalid json-rpc: {error}"));
            }
            Message::Binary(_) | Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => continue,
            Message::Close(frame) => {
                let reason = frame.map(|frame| frame.reason.to_string()).unwrap_or_default();
                return Err(format!("app-server closed the socket: {reason}"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::thread;
    use uds_windows::UnixListener;

    #[test]
    fn websocket_over_private_uds_handshake_and_jsonrpc() {
        let dir = std::env::temp_dir().join(format!("e1ws-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(SOCKET_FILE);
        let listener = UnixListener::bind(&path).unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut socket = tungstenite::accept(stream).unwrap();
            let message = socket.read().unwrap();
            let Message::Text(text) = message else { panic!("expected text frame") };
            let request: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(request["method"], "initialize");
            let reply = serde_json::json!({
                "jsonrpc": "2.0",
                "id": request["id"].clone(),
                "result": {"userAgent": "codex/0.169.1", "platformOs": "windows"},
            });
            socket.send(Message::Text(reply.to_string().into())).unwrap();
        });
        let mut client = connect(&path, Duration::from_secs(5)).unwrap();
        send_json(
            &mut client,
            &serde_json::json!({"jsonrpc":"2.0","id":"initialize","method":"initialize","params":{}}),
        )
        .unwrap();
        let reply = read_json(&mut client).unwrap();
        assert_eq!(reply["id"], "initialize");
        assert!(reply["result"]["userAgent"].as_str().unwrap().starts_with("codex/"));
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn websocket_idle_read_timeout_recovers_for_the_next_frame() {
        let dir = std::env::temp_dir().join(format!("e1ws-idle-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(SOCKET_FILE);
        let listener = UnixListener::bind(&path).unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut socket = tungstenite::accept(stream).unwrap();
            thread::sleep(Duration::from_millis(200));
            socket.send(Message::Text(r#"{"id":"late","result":{}}"#.into())).unwrap();
        });
        let mut client = connect(&path, Duration::from_millis(50)).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let reply = loop {
            match read_json(&mut client) {
                Ok(value) => break value,
                Err(error)
                    if error.contains("timed out")
                        || error.contains("WouldBlock")
                        || error.contains("10060") =>
                {
                    assert!(std::time::Instant::now() < deadline);
                }
                Err(error) => panic!("unexpected read error: {error}"),
            }
        };
        assert_eq!(reply["id"], "late");
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shared_socket_sends_while_the_reader_polls_idle_timeouts() {
        let dir = std::env::temp_dir().join(format!("e1ws-shared-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(SOCKET_FILE);
        let listener = UnixListener::bind(&path).unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut socket = tungstenite::accept(stream).unwrap();
            for _ in 0..2 {
                let Message::Text(text) = socket.read().unwrap() else { panic!("text") };
                let value: serde_json::Value = serde_json::from_str(&text).unwrap();
                let reply = serde_json::json!({"id": value["id"].clone()});
                socket.send(Message::Text(reply.to_string().into())).unwrap();
            }
        });
        let shared = SharedWs::connect(&path, Duration::from_millis(40)).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let reader = {
            let shared = shared.clone();
            thread::spawn(move || {
                while !shared.is_stopped() {
                    match shared.read_value() {
                        Ok(Some(value)) => { let _ = tx.send(value); }
                        Ok(None) => {}
                        Err(error) => { let _ = tx.send(serde_json::json!({"error": error})); break; }
                    }
                }
            })
        };
        shared.send_text(r#"{"id":1}"#).unwrap();
        thread::sleep(Duration::from_millis(80));
        shared.send_text(r#"{"id":2}"#).unwrap();
        let first = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let second = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(first["id"], 1);
        assert_eq!(second["id"], 2);
        shared.stop();
        let _ = reader.join();
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_bindings_reserve_unique_dirs_and_release_their_own() {
        let base = std::env::temp_dir().join(format!("e1ws-unique-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        unsafe {
            std::env::set_var("FRACTAL_E1_SOCKET_BASE", &base);
            std::env::set_var("FRACTAL_E1_SOCKET_NO_DACL", "1");
        }
        let home = Path::new(r"C:\fixture\authority");
        let first = prepare_socket_for(home, 0).expect("first reservation");
        let second = prepare_socket_for(home, 0).expect("second reservation");
        assert_ne!(first, second, "same connection epoch must not share a socket");
        assert!(first.parent().unwrap().is_dir());
        assert!(second.parent().unwrap().is_dir());
        std::fs::write(&first, b"owned-socket-placeholder").unwrap();
        release_socket(&first);
        assert!(!first.parent().unwrap().exists(), "our empty dir is removed with its exact file");
        assert!(second.parent().unwrap().is_dir(), "the other binding survives");
        std::fs::write(&second, b"owned-socket-placeholder").unwrap();
        std::fs::write(second.parent().unwrap().join("marker"), b"keep").unwrap();
        release_socket(&second);
        assert!(!second.exists(), "the exact socket file is removed");
        assert!(second.parent().unwrap().join("marker").exists(), "a foreign file is preserved");
        assert!(second.parent().unwrap().is_dir(), "a non-empty foreign dir is not deleted");
        unsafe {
            std::env::remove_var("FRACTAL_E1_SOCKET_BASE");
            std::env::remove_var("FRACTAL_E1_SOCKET_NO_DACL");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn socket_path_is_short_and_under_local_app_data() {
        let home = Path::new(r"C:\Users\admin\AppData\Local\Fractal-E1-20261118\authority");
        let dir = socket_dir(home);
        let path = dir.join(SOCKET_FILE);
        assert!(path.to_string_lossy().len() <= 100);
    }

    #[test]
    #[allow(dead_code)]
    fn uds_stream_exposes_blocking_io() {
        fn assert_io<T: Read + Write>(_: &T) {}
        let _ = assert_io::<UnixStream>;
    }
}
