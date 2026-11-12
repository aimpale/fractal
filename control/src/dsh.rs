//! Official dsh headless worker adapter.
//!
//! The native CLI owns its loop, tools and auth.  We give it one bounded task on
//! stdin with `--json`, discard `thinking` events, bound useful final text, and
//! never read its native profile/session store.  The installed profile has no
//! `read-only` permission preset; this candidate records that honestly and uses
//! `workspace-write` in an isolated synthetic project.

use crate::evidence::{bound_result, BoundedText};
use crate::process::{OwnedProcess, ProcessError, StderrDrain, StderrInfo};
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;

pub const ADAPTER: &str = "dsh-headless";
pub const ADAPTER_VERSION: &str = "0.2.2-rc.1";
pub const MAX_LINE_BYTES: usize = 4 * 1024 * 1024;
const STDERR_CAP: usize = 4096;

#[derive(Clone, Debug)]
pub struct DshConfig {
    pub cmd: PathBuf,
    pub home: PathBuf,
    pub cwd: PathBuf,
    pub native_patch: PathBuf,
    pub local_patch: PathBuf,
    pub permission_mode: String,
    pub approval_policy: String,
}

impl DshConfig {
    pub fn validate(&self) -> Result<(), String> {
        if !self.cmd.is_file() {
            return Err(format!("dsh CLI not found: {}", self.cmd.display()));
        }
        if !self.home.is_dir() {
            return Err(format!(
                "DSH_HOME is not an existing directory: {} (path only; contents are closed)",
                self.home.display()
            ));
        }
        if !self.cwd.is_dir() {
            return Err(format!("worker cwd is not a directory: {}", self.cwd.display()));
        }
        if !self.native_patch.is_file() {
            return Err(format!(
                "native profile overlay not found: {}",
                self.native_patch.display()
            ));
        }
        if !self.local_patch.is_file() {
            return Err(format!(
                "local native consumer overlay not found: {}",
                self.local_patch.display()
            ));
        }
        if self.permission_mode != "workspace-write" && self.permission_mode != "danger-full-access" {
            return Err(format!(
                "installed profile advertises only workspace-write/danger-full-access, not {:?}",
                self.permission_mode
            ));
        }
        Ok(())
    }

    pub fn route_json(&self) -> serde_json::Value {
        serde_json::json!({
            "adapter": ADAPTER,
            "adapter_version": ADAPTER_VERSION,
            "native_entry": self.cmd,
            "dsh_home": self.home,
            "cwd": self.cwd,
            "native_patch": "<native-profile-path-only>",
            "local_patch": self.local_patch,
            "json": true,
            "fresh_session": true,
            "permission_mode": self.permission_mode,
            "approval_policy": self.approval_policy,
            "requested_model_source": "native profile (deepseek-flash per prior evidence)",
            "requested_effort_source": "native profile (max per prior evidence)",
            "actual_model_reported": null,
            "actual_effort_reported": null,
        })
    }
}

#[derive(Clone, Debug)]
pub enum DshEvent {
    Session { session_id: String },
    Text { text: String },
    Status { phase: String },
    Final {
        session_id: Option<String>,
        reason: String,
        text: String,
    },
    Other { kind: String },
    Eof,
    Oversized(usize),
}

#[derive(Debug)]
enum Wire {
    Line(String),
    Oversized(usize),
    Eof,
}

pub struct DshWorker {
    process: OwnedProcess,
    stdin: Option<std::process::ChildStdin>,
    rx: Receiver<Wire>,
    stderr: StderrDrain,
    pub command_display: String,
}

impl DshWorker {
    pub fn spawn(config: &DshConfig) -> Result<Self, String> {
        config.validate()?;
        let mut cmd = build_worker_command(config);
        cmd.env("DSH_HOME", &config.home)
            .current_dir(&config.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let command_display = format!(
            "dsh --profile headless --patch <native> --patch {} --json --permission-mode {} --approval-policy {} -",
            config.local_patch.display(),
            config.permission_mode,
            config.approval_policy
        );
        let mut process = OwnedProcess::spawn(&mut cmd, "dsh-headless")
            .map_err(|e: ProcessError| format!("cannot start dsh worker: {e}"))?;
        let stdin = process
            .take_stdin()
            .ok_or_else(|| "dsh worker has no stdin".to_string())?;
        let stdout = process
            .take_stdout()
            .ok_or_else(|| "dsh worker has no stdout".to_string())?;
        let stderr = process
            .take_stderr()
            .ok_or_else(|| "dsh worker has no stderr".to_string())?;
        let (tx, rx): (Sender<Wire>, Receiver<Wire>) = channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) => {
                        let _ = tx.send(Wire::Eof);
                        break;
                    }
                    Ok(_) => {
                        if line.len() > MAX_LINE_BYTES {
                            let _ = tx.send(Wire::Oversized(line.len()));
                            continue;
                        }
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        if tx.send(Wire::Line(trimmed.to_string())).is_err() {
                            break;
                        }
                    }
                    Err(_) => {
                        let _ = tx.send(Wire::Eof);
                        break;
                    }
                }
            }
        });
        Ok(Self {
            process,
            stdin: Some(stdin),
            rx,
            stderr: crate::process::drain_stderr(stderr, STDERR_CAP),
            command_display,
        })
    }

    pub fn pid(&self) -> u32 {
        self.process.pid
    }

    pub fn write_prompt(&mut self, prompt: &str) -> Result<(), String> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Err("dsh stdin is closed".into());
        };
        stdin
            .write_all(prompt.as_bytes())
            .and_then(|_| stdin.flush())
            .map_err(|e| format!("dsh stdin write failed: {e}"))?;
        self.stdin.take();
        Ok(())
    }

    pub fn next_event(&mut self, timeout: Duration) -> Option<DshEvent> {
        match self.rx.recv_timeout(timeout) {
            Ok(Wire::Line(line)) => Some(parse_line(&line)),
            Ok(Wire::Oversized(size)) => Some(DshEvent::Oversized(size)),
            Ok(Wire::Eof) => Some(DshEvent::Eof),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => Some(DshEvent::Eof),
        }
    }

    pub fn try_wait(&mut self) -> Option<std::process::ExitStatus> {
        self.process.try_wait().ok().flatten()
    }

    pub fn kill(&mut self) {
        let _ = self.process.kill_tree();
    }

    pub fn finish_stderr(self) -> StderrInfo {
        self.stderr.join()
    }
}

/// Build the `.cmd` launch through one explicit command line.  Passing a batch
/// path as separate `cmd.exe /c` arguments is not the same quoting contract as
/// `CreateProcess`; a later quoted patch path can make `cmd` strip the wrong
/// quotes.  The whole line is passed as one `/S /C` argument instead.
fn build_worker_command(config: &DshConfig) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut cmd = Command::new("cmd.exe");
        cmd.arg("/S")
            .arg("/C")
            .raw_arg(format!("\"{}\"", worker_command_line(config)));
        cmd
    }
    #[cfg(not(windows))]
    {
        let mut cmd = Command::new(&config.cmd);
        cmd.args(worker_args(config));
        cmd
    }
}

fn worker_args(config: &DshConfig) -> Vec<String> {
    vec![
        "--profile".into(),
        "headless".into(),
        "--patch".into(),
        config.native_patch.display().to_string(),
        "--patch".into(),
        config.local_patch.display().to_string(),
        "--json".into(),
        "--permission-mode".into(),
        config.permission_mode.clone(),
        "--approval-policy".into(),
        config.approval_policy.clone(),
        "-".into(),
    ]
}

fn worker_command_line(config: &DshConfig) -> String {
    let mut parts = Vec::new();
    parts.push(cmd_quote(&config.cmd.display().to_string()));
    for arg in worker_args(config) {
        parts.push(cmd_quote(&arg));
    }
    parts.join(" ")
}

fn cmd_quote(value: &str) -> String {
    if value.is_empty()
        || value
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '"' | '&' | '|' | '<' | '>'))
    {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

fn parse_line(line: &str) -> DshEvent {
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return DshEvent::Other {
            kind: "malformed".into(),
        };
    };
    let kind = value.get("type").and_then(Value::as_str).unwrap_or("");
    match kind {
        "session" => DshEvent::Session {
            session_id: value
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        },
        "text" => DshEvent::Text {
            text: value
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        },
        "status" => DshEvent::Status {
            phase: value
                .get("phase")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        },
        "final" => DshEvent::Final {
            session_id: value
                .get("sessionId")
                .and_then(Value::as_str)
                .map(str::to_string),
            reason: value
                .get("reason")
                .and_then(|r| r.get("kind"))
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string(),
            text: value
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        },
        // Thinking is chain-of-thought; it is counted but never retained.
        "thinking" => DshEvent::Other {
            kind: "thinking".into(),
        },
        other => DshEvent::Other {
            kind: other.to_string(),
        },
    }
}

#[derive(Clone, Debug, Default)]
pub struct DshCollected {
    pub session_id: Option<String>,
    pub text: String,
    pub final_text: Option<String>,
    pub final_reason: Option<String>,
    pub thinking_events: usize,
    pub malformed_lines: usize,
    pub oversized_lines: usize,
    pub events: usize,
    pub last_phase: Option<String>,
}

impl DshCollected {
    pub fn observe(&mut self, event: DshEvent) {
        self.events += 1;
        match event {
            DshEvent::Session { session_id } => {
                if !session_id.is_empty() {
                    self.session_id = Some(session_id);
                }
            }
            DshEvent::Text { text } => {
                if self.text.len() < 64 * 1024 {
                    self.text.push_str(&text);
                    if self.text.len() >= 64 * 1024 {
                        self.text = crate::evidence::truncate_utf8(&self.text, 64 * 1024);
                    }
                }
            }
            DshEvent::Status { phase } => {
                self.last_phase = Some(phase);
            }
            DshEvent::Final {
                session_id,
                reason,
                text,
            } => {
                if let Some(session_id) = session_id {
                    if !session_id.is_empty() {
                        self.session_id = Some(session_id);
                    }
                }
                self.final_reason = Some(reason);
                self.final_text = Some(text);
            }
            DshEvent::Other { kind } => {
                if kind == "thinking" {
                    self.thinking_events += 1;
                } else if kind == "malformed" {
                    self.malformed_lines += 1;
                }
            }
            DshEvent::Eof => {}
            DshEvent::Oversized(_) => self.oversized_lines += 1,
        }
    }

    pub fn useful_text(&self) -> String {
        if let Some(final_text) = &self.final_text {
            if !final_text.trim().is_empty() {
                return final_text.clone();
            }
        }
        self.text.clone()
    }

    pub fn bounded(&self) -> BoundedText {
        bound_result(&self.useful_text())
    }

    /// Native completion + nonempty final text is a delivered worker result;
    /// exit0 alone is not useful.
    pub fn classify(&self, exit_code: Option<i32>) -> (&'static str, String) {
        let text = self.useful_text();
        if text.trim().is_empty() {
            return (
                crate::model::result_state::FAILED,
                "no useful final text from worker".to_string(),
            );
        }
        let completed = self.final_reason.as_deref() == Some("completed");
        match (completed, exit_code) {
            (true, Some(0)) => (
                crate::model::result_state::USEFUL,
                "native final completed with useful text".to_string(),
            ),
            (true, None) => (
                crate::model::result_state::PARTIAL,
                "native final completed but process exit not observed".to_string(),
            ),
            _ => (
                crate::model::result_state::PARTIAL,
                format!(
                    "partial useful text (final_reason={:?}, exit={:?})",
                    self.final_reason, exit_code
                ),
            ),
        }
    }
}

pub fn worker_prompt(task: &str) -> String {
    format!(
        "You are an independent synthetic calculation checker. This is a text-only task. \
         Do not use tools, do not read or write files, and do not search the web. \
         Compute from the data below and return one JSON object only, with keys \
         mismatch_field, stated_total, corrected_total, calculation. No markdown fences.\n\n{task}\n"
    )
}

pub fn file_is_empty_dir(path: &Path) -> Result<bool, String> {
    let mut entries = std::fs::read_dir(path).map_err(|e| e.to_string())?;
    Ok(entries.next().is_none())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_useful_final_and_drops_thinking() {
        let lines = [
            r#"{"type":"session","sessionId":"session-x"}"#,
            r#"{"type":"thinking","text":"private chain of thought"}"#,
            r#"{"type":"text","text":"{\"mismatch_field\":\"total\"}"}"#,
            r#"{"type":"final","sessionId":"session-x","reason":{"kind":"completed"},"text":"{\"mismatch_field\":\"total\",\"corrected_total\":\"304.30\"}"}"#,
            r#"{"type":"status","phase":"turn_end","reason":{"kind":"completed"}}"#,
        ];
        let mut c = DshCollected::default();
        for line in lines {
            c.observe(parse_line(line));
        }
        assert_eq!(c.session_id.as_deref(), Some("session-x"));
        assert_eq!(c.thinking_events, 1);
        assert!(c.useful_text().contains("304.30"));
        assert!(!c.useful_text().contains("private chain"));
        assert_eq!(c.classify(Some(0)).0, crate::model::result_state::USEFUL);
    }

    #[test]
    fn exit0_without_useful_text_is_not_useful() {
        let mut c = DshCollected::default();
        c.observe(parse_line(r#"{"type":"final","reason":{"kind":"completed"},"text":"  "}"#));
        let (state, reason) = c.classify(Some(0));
        assert_eq!(state, crate::model::result_state::FAILED);
        assert!(reason.contains("no useful"));
    }

    #[test]
    fn nonzero_with_text_is_partial() {
        let mut c = DshCollected::default();
        c.observe(parse_line(r#"{"type":"text","text":"partial value"}"#));
        c.observe(parse_line(r#"{"type":"final","reason":{"kind":"error"},"text":"partial value"}"#));
        let (state, _) = c.classify(Some(7));
        assert_eq!(state, crate::model::result_state::PARTIAL);
    }

    #[cfg(windows)]
    #[test]
    fn spaced_batch_path_is_launched_as_one_cmd_line() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("with space");
        std::fs::create_dir_all(&dir).unwrap();
        let cmd_path = dir.join("dsh fake.cmd");
        let native = dir.join("native patch.yml");
        let local = dir.join("local patch.yml");
        std::fs::write(&cmd_path, "@echo off\r\necho ARGS:%*\r\n").unwrap();
        std::fs::write(&native, "x").unwrap();
        std::fs::write(&local, "x").unwrap();
        let config = DshConfig {
            cmd: cmd_path,
            home: dir.clone(),
            cwd: dir,
            native_patch: native,
            local_patch: local,
            permission_mode: "workspace-write".into(),
            approval_policy: "never".into(),
        };
        let output = build_worker_command(&config)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .expect("cmd launch");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("ARGS:--profile headless --patch"),
            "status={:?} stdout={stdout:?} stderr={:?}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn installed_profile_preset_is_checked_honestly() {
        let dir = tempfile::tempdir().unwrap();
        let cmd = dir.path().join("dsh.cmd");
        let native = dir.path().join("native.yml");
        let local = dir.path().join("local.yml");
        std::fs::write(&cmd, "x").unwrap();
        std::fs::write(&native, "x").unwrap();
        std::fs::write(&local, "x").unwrap();
        let mut cfg = DshConfig {
            cmd,
            home: dir.path().to_path_buf(),
            cwd: dir.path().to_path_buf(),
            native_patch: native,
            local_patch: local,
            permission_mode: "read-only".into(),
            approval_policy: "never".into(),
        };
        assert!(cfg.validate().is_err(), "read-only is not an installed preset");
        cfg.permission_mode = "workspace-write".into();
        assert!(cfg.validate().is_ok());
    }
}
