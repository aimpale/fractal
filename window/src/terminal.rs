//! Remote hosted-terminal facade.
//!
//! The managed PTY/VT lives in the existing host. The window is only a renderer
//! and input client over the existing private IPC; it must not create a local
//! ConPTY or open a third unconfirmed pipe. The standalone emergency CLI stays a
//! separate local process owned by the user.

use serde::Deserialize;

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct RemoteSnapshot {
    pub terminal_id: String,
    pub text: String,
    pub cursor_visible: bool,
    pub finished: bool,
    pub pid: Option<u32>,
    pub revision: u64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct RemoteOpen {
    pub terminal_id: String,
    pub renderer_token: String,
    pub snapshot: Option<RemoteSnapshot>,
}

pub fn parse_snapshot(value: &serde_json::Value) -> Result<RemoteSnapshot, String> {
    serde_json::from_value(value.clone()).map_err(|error| format!("terminal.snapshot: {error}"))
}

pub fn parse_open(value: &serde_json::Value) -> Result<RemoteOpen, String> {
    serde_json::from_value(value.clone()).map_err(|error| format!("terminal.open/attach: {error}"))
}

/// Emergency only: a separate native console process. It is not the managed
/// hosted terminal and is never stopped by a hosted lease/close.
pub fn spawn_codex_console(
    endpoint: &str,
    thread: Option<&str>,
    cwd: &str,
    profile: Option<&str>,
) -> Result<std::process::Child, String> {
    let exe = std::env::var("FRACTAL_CODEX_EXE").unwrap_or_else(|_| {
        r"C:\Users\admin\AppData\Roaming\npm\node_modules\@openai\codex\node_modules\@openai\codex-win32-x64\vendor\x86_64-pc-windows-msvc\bin\codex.exe".into()
    });
    let mut cmd = std::process::Command::new(&exe);
    match thread.filter(|thread| !thread.is_empty()) {
        Some(thread) => { cmd.args(["resume", "--remote", endpoint, "--cd", cwd, thread]); }
        None => { cmd.args(["--remote", endpoint, "--cd", cwd]); }
    }
    if !cwd.is_empty() { cmd.current_dir(cwd); }
    if let Some(profile) = profile.filter(|profile| !profile.is_empty()) { cmd.env("CODEX_HOME", profile); }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
        cmd.creation_flags(CREATE_NEW_CONSOLE);
    }
    cmd.spawn().map_err(|error| format!("{exe}: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_exact_snapshot_and_open_shapes() {
        let snapshot = parse_snapshot(&serde_json::json!({
            "terminal_id": "terminal-a",
            "text": "native output",
            "cursor_visible": true,
            "finished": false,
            "pid": 42,
            "revision": 7
        })).expect("snapshot");
        assert_eq!(snapshot.terminal_id, "terminal-a");
        assert!(snapshot.cursor_visible);
        assert_eq!(snapshot.pid, Some(42));
        assert_eq!(snapshot.revision, 7);

        let unknown_pid = parse_snapshot(&serde_json::json!({
            "terminal_id": "terminal-a", "text": "", "cursor_visible": false,
            "finished": false, "pid": null, "revision": 1
        })).expect("unknown pid");
        assert_eq!(unknown_pid.pid, None);

        let open = parse_open(&serde_json::json!({
            "terminal_id": "terminal-a",
            "renderer_token": "renderer-a",
            "snapshot": {"text": "ready", "cursor_visible": true, "finished": false, "revision": 2}
        })).expect("open");
        assert_eq!(open.terminal_id, "terminal-a");
        assert_eq!(open.renderer_token, "renderer-a");
        assert_eq!(open.snapshot.expect("snapshot").revision, 2);
    }

    #[test]
    fn absent_optional_fields_are_honest_defaults() {
        let open = parse_open(&serde_json::json!({"terminal_id": "terminal-a"}))
            .expect("minimal open");
        assert!(open.renderer_token.is_empty());
        assert!(open.snapshot.is_none());
    }
}
