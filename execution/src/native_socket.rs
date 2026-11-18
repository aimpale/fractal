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

use std::path::{Path, PathBuf};
use std::time::Duration;
use tungstenite::client::IntoClientRequest;
use tungstenite::{Message, WebSocket};
use uds_windows::UnixStream;

/// Codex 0.169.1 requires this handshake URI even when the bytes travel over a
/// Unix socket. The path is `/rpc`; there is no TCP listener.
pub const HANDSHAKE_URL: &str = "ws://localhost/rpc";
pub const SOCKET_FILE: &str = "s.sock";

pub fn socket_dir(home: &Path) -> PathBuf {
    let key = crate::ipc::home_key(home);
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join(format!("Fractal-E1-{key}")).join("s")
}

/// Create the short private directory and return the socket path. It refuses a
/// path that would exceed the AF_UNIX Windows budget instead of failing later
/// inside the app-server.
pub fn prepare_socket(home: &Path) -> Result<PathBuf, String> {
    let dir = socket_dir(home);
    std::fs::create_dir_all(&dir).map_err(|error| format!("socket dir: {error}"))?;
    let path = dir.join(SOCKET_FILE);
    let text = path.to_string_lossy();
    if text.chars().count() > 100 {
        return Err(format!("socket path is too long for Windows AF_UNIX: {text}"));
    }
    Ok(path)
}

pub fn socket_url(path: &Path) -> String {
    format!("unix://{}", path.display())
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
        match socket.read().map_err(|error| format!("websocket read: {error}"))? {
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
    fn socket_path_is_short_and_under_local_app_data() {
        let home = Path::new(r"C:\Users\admin\AppData\Local\Fractal-E1-20261118\authority");
        let dir = socket_dir(home);
        assert!(dir.to_string_lossy().contains("Fractal-E1-"));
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
