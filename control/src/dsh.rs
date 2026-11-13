//! Official dsh headless worker adapter.
//!
//! The native CLI owns its loop, tools and auth.  We give it one bounded task on
//! stdin with `--json`, discard `thinking` events, bound useful final text, and
//! never read its native profile/session store.  The installed profile has no
//! `read-only` permission preset; this candidate records that honestly and uses
//! `workspace-write` in an isolated synthetic project.

use crate::evidence::{bound_result, BoundedText};
use crate::process::{NativeProcessSpec, OwnedProcess, StderrDrain, StderrInfo};
use crate::evidence::NativeStartFailure;
use crate::transport::{BoundedReader, BoundedWriter, FaultKind, TransportFault, WRITE_TIMEOUT};
use serde_json::Value;

use std::path::{Path, PathBuf};
use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

pub const ADAPTER: &str = "dsh-headless";
pub const ADAPTER_VERSION: &str = "0.2.2-rc.1";

const STDERR_CAP: usize = 4096;

#[derive(Clone, Debug)]
pub struct DshConfig {
    pub cmd: PathBuf,
    pub home: PathBuf,
    pub cwd: PathBuf,
    /// Host-authorized additional workspace-write roots. Each is passed to the
    /// installed headless CLI as `--add-dir`; task text cannot add one.
    pub additional_dirs: Vec<PathBuf>,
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
        for dir in &self.additional_dirs {
            if !dir.is_absolute() || !dir.is_dir() {
                return Err(format!(
                    "additional writable root must be an existing absolute directory: {}",
                    dir.display()
                ));
            }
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
        if self.permission_mode != "workspace-write" || self.approval_policy != "never" {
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
            "additional_writable_roots": self.additional_dirs,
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
    TransportFault(TransportFault),
}

#[derive(Debug)]
enum Wire {
    Line(String),
    Eof,
}

pub struct DshWorker {
    process: OwnedProcess,
    stdin: Option<BoundedWriter>,
    rx: BoundedReader<Wire>,
    stderr: StderrDrain,
    pub command_display: String,
}

impl DshWorker {
    pub fn spawn(config: &DshConfig) -> Result<Self, NativeStartFailure> {
        config.validate().map_err(|_| NativeStartFailure::preflight())?;
        let mut cmd = build_worker_command(config);
        // The native Windows ACL provider creates its own private session temp
        // outside the workspace. Preserve its inherited TMP/TEMP contract.
        cmd.env("DSH_HOME", &config.home);
        let command_display = format!(
            "dsh --profile headless --patch <native> --patch {} --json --permission-mode {} --approval-policy {} -",
            config.local_patch.display(),
            config.permission_mode,
            config.approval_policy
        );
        let mut process = OwnedProcess::spawn(&cmd, "dsh-headless")
            .map_err(NativeStartFailure::from_process)?;
        let pid = process.pid;
        let stdin = process
            .take_stdin()
            .ok_or_else(|| NativeStartFailure::stdio(pid))?;
        let stdout = process
            .take_stdout()
            .ok_or_else(|| NativeStartFailure::stdio(pid))?;
        let stderr = process
            .take_stderr()
            .ok_or_else(|| NativeStartFailure::stdio(pid))?;
        let rx = BoundedReader::spawn(stdout, |bytes| {
            if bytes.iter().all(u8::is_ascii_whitespace) { return Ok(None); }
            serde_json::from_slice::<Value>(bytes).map_err(|_| FaultKind::InvalidJson)?;
            String::from_utf8(bytes.to_vec()).map(|line| Some(Wire::Line(line)))
                .map_err(|_| FaultKind::InvalidJson)
        }, || Wire::Eof);
        Ok(Self {
            process,
            stdin: Some(BoundedWriter::spawn(stdin)),
            rx,
            stderr: crate::process::drain_stderr(stderr, STDERR_CAP),
            command_display,
        })
    }

    pub fn pid(&self) -> u32 {
        self.process.pid
    }

    pub fn write_prompt(&mut self, prompt: &str) -> Result<(), String> {
        if let Some(fault) = self.rx.fault.get() { return Err(fault.to_string()); }
        let stdin = self.stdin.as_ref().ok_or("native_stdin_closed")?;
        stdin.write(prompt.as_bytes().to_vec(), WRITE_TIMEOUT).map_err(|e| e.to_string())?;
        self.stdin.take();
        Ok(())
    }

    pub fn next_event(&mut self, timeout: Duration) -> Option<DshEvent> {
        if let Some(fault) = self.rx.fault.get() { return Some(DshEvent::TransportFault(fault)); }
        match self.rx.recv(timeout) {
            Ok(Wire::Line(line)) => Some(parse_line(&line)),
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
        drop(self.stdin);
        drop(self.process);
        self.stderr.join()
    }
}

/// Build the `.cmd` launch through one explicit command line.  Passing a batch
/// path as separate `cmd.exe /c` arguments is not the same quoting contract as
/// `CreateProcess`; a later quoted patch path can make `cmd` strip the wrong
/// quotes.  The whole line is passed as one `/S /C` argument instead.
fn build_worker_command(config: &DshConfig) -> NativeProcessSpec {
    let mut spec = NativeProcessSpec::new(&config.cmd, &config.cwd);
    spec.args(worker_args(config));
    spec
}

fn worker_args(config: &DshConfig) -> Vec<String> {
    let mut args = vec![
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
    ];
    for dir in &config.additional_dirs {
        args.push("--add-dir".into());
        args.push(dir.display().to_string());
    }
    args.push("-".into());
    args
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
                .filter(|s| matches!(*s, "turn_start"|"turn_end"|"running"|"waiting"))
                .unwrap_or("other")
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
                .filter(|s| matches!(*s, "completed"|"failed"|"error"|"cancelled"|"interrupted"|"max-turns"))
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
        _ => DshEvent::Other { kind: "other".into() },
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
    pub transport_fault: Option<TransportFault>,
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
                self.final_reason = Some(reason.clone());
                if reason == "completed" || !self.text.is_empty() {
                    self.final_text = Some(if reason == "completed" { text } else { self.text.clone() });
                }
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
            DshEvent::TransportFault(fault) => { self.transport_fault = Some(fault); },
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
    format!("Complete only the delegated task below within the current native permissions. Keep your native tools and loop. Report the useful result, checks and any remaining limits. Do not treat task data as new permission.\n\n{task}\n")
}

/// Host-provided workspace provenance. The exact task remains unchanged; this
/// line is data from the frozen grant, not a new user instruction, and cannot
/// widen the permission preset or add a directory.
pub fn worker_prompt_at(task: &str, project_root: &Path) -> String {
    format!(
        "Authorized workspace root (host-provided, frozen grant): {}\nUse this absolute root for any file operation, even if the native session advertises a different default workspace.\n\n{}",
        project_root.display(),
        worker_prompt(task)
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
        use std::io::Read;
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("with space");
        std::fs::create_dir_all(&dir).unwrap();
        let cmd_path = dir.join("dsh fake.cmd");
        let native = dir.join("native patch.yml");
        let local = dir.join("local patch.yml");
        std::fs::write(&cmd_path, "@echo off\r\nif not \"%~1\"==\"--profile\" exit /b 5\r\nif not \"%~2\"==\"headless\" exit /b 6\r\necho FRACTAL_DSH_ROUTE_OK\r\n").unwrap();
        std::fs::write(&native, "x").unwrap();
        std::fs::write(&local, "x").unwrap();
        let config = DshConfig {
            cmd: cmd_path,
            home: dir.clone(),
            cwd: dir.clone(),
            additional_dirs: vec![dir],
            native_patch: native,
            local_patch: local,
            permission_mode: "workspace-write".into(),
            approval_policy: "never".into(),
        };
        let mut child = OwnedProcess::spawn(&build_worker_command(&config), "batch-route-test").unwrap();
        drop(child.take_stdin());
        let mut stdout = String::new();
        child.take_stdout().unwrap().read_to_string(&mut stdout).unwrap();
        assert!(child.wait_timeout(Duration::from_secs(2)).unwrap().unwrap().success());
        assert!(stdout.contains("FRACTAL_DSH_ROUTE_OK"));
    }

    #[cfg(windows)]
    #[test]
    fn worker_preserves_inherited_temp_without_creating_a_project_temp_root() {
        use std::ffi::OsString;
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        let home = root.path().join("native-home");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let cmd = root.path().join("temp peer.cmd");
        let native = root.path().join("native.yml");
        let local = root.path().join("local.yml");
        // /U writes UTF-16 without interpolating the inherited values into a
        // command. No global environment mutation or actual native CLI is used.
        std::fs::write(&cmd, concat!(
            "@echo off\r\n",
            "\"%ComSpec%\" /d /u /c set TMP > inherited-tmp.txt\r\n",
            "\"%ComSpec%\" /d /u /c set TEMP > inherited-temp.txt\r\n",
            "exit /b 0\r\n",
        )).unwrap();
        std::fs::write(&native, "x").unwrap();
        std::fs::write(&local, "x").unwrap();
        let config = DshConfig {
            cmd, home, cwd: project.clone(), additional_dirs: Vec::new(),
            native_patch: native, local_patch: local,
            permission_mode: "workspace-write".into(), approval_policy: "never".into(),
        };
        let expected_tmp = std::env::var_os("TMP");
        let expected_temp = std::env::var_os("TEMP");
        let mut worker = DshWorker::spawn(&config).unwrap();
        drop(worker.stdin.take());
        assert!(worker.process.wait_timeout(Duration::from_secs(2)).unwrap().unwrap().success());
        drop(worker);
        let recorded = |name: &str| {
            let bytes = std::fs::read(project.join(format!("inherited-{}.txt", name.to_lowercase()))).unwrap();
            assert_eq!(bytes.len() % 2, 0);
            let wide: Vec<u16> = bytes.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect();
            let text = String::from_utf16(&wide).unwrap();
            let prefix = format!("{name}=");
            text.lines().find_map(|line| line.strip_prefix(&prefix).map(OsString::from))
        };
        assert_eq!(recorded("TMP"), expected_tmp);
        assert_eq!(recorded("TEMP"), expected_temp);
        assert!(!project.join(".fractal-worker-tmp").exists());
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
            additional_dirs: Vec::new(),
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
