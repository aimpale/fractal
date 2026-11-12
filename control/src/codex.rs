//! Codex app-server (installed 0.167.1) adapter.
//!
//! This is the only place that knows Codex RPC shapes.  The host owns the stdio
//! connection; native `threadId`/`turnId`/`callId` from `item/tool/call` are
//! trusted because they arrive on that host-owned connection.  Tool arguments
//! remain data.  We never store raw RPC lines or reasoning text.

use crate::ids::canonical_hash;
use crate::model::ToolCall;
use crate::process::{OwnedProcess, ProcessError, StderrDrain, StderrInfo};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;

pub const ADAPTER: &str = "codex-app-server";
pub const ADAPTER_VERSION: &str = "0.167.1";
const MAX_LINE_BYTES: usize = 16 * 1024 * 1024;
const STDERR_CAP: usize = 4096;

#[derive(Clone, Debug)]
pub struct CodexConfig {
    pub exe: PathBuf,
    pub home: PathBuf,
    pub cwd: PathBuf,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub sandbox: String,
    pub approval_policy: String,
}

impl CodexConfig {
    pub fn validate(&self) -> Result<(), String> {
        if !self.exe.is_file() {
            return Err(format!("Codex executable not found: {}", self.exe.display()));
        }
        if !self.home.is_dir() {
            return Err(format!(
                "authorized CODEX_HOME is not an existing directory: {} (path only; contents are closed)",
                self.home.display()
            ));
        }
        if !self.cwd.is_dir() {
            return Err(format!("primary cwd is not a directory: {}", self.cwd.display()));
        }
        Ok(())
    }
}

#[derive(Debug)]
enum Wire {
    Json(Value),
    Eof,
    Oversized(usize),
}

pub enum CodexEvent {
    Response {
        id: Value,
        result: Option<Value>,
        error: Option<Value>,
    },
    TurnStarted {
        thread_id: String,
        turn_id: String,
    },
    TurnCompleted {
        thread_id: String,
        turn_id: String,
        status: String,
        error: Option<String>,
    },
    ThreadStatus {
        thread_id: String,
        status_type: String,
        active_flags: Vec<String>,
    },
    ItemCompleted {
        thread_id: String,
        turn_id: String,
        item_type: String,
        item_id: String,
        name: Option<String>,
        text: Option<String>,
        output_text: Option<String>,
    },
    ToolCall {
        request_id: Value,
        call: ToolCall,
        namespace: Option<String>,
    },
    ApprovalRequest {
        request_id: Value,
        method: String,
        thread_id: Option<String>,
        turn_id: Option<String>,
        item_id: Option<String>,
        reason: Option<String>,
    },
    UserInputRequest {
        request_id: Value,
        thread_id: Option<String>,
        turn_id: Option<String>,
    },
    GuardianReview {
        thread_id: String,
        turn_id: String,
        review_id: Option<String>,
        status: Option<String>,
    },
    Error {
        message: String,
        will_retry: bool,
    },
    UnsupportedRequest {
        request_id: Value,
        method: String,
    },
    Eof,
    Oversized(usize),
    Ignored,
}

pub struct CodexSession {
    process: OwnedProcess,
    stdin: Option<std::process::ChildStdin>,
    rx: Receiver<Wire>,
    stderr: StderrDrain,
    next_id: i64,
    pub connection_id: String,
    pub reported_home: Option<String>,
    pub cli_version: Option<String>,
}

impl CodexSession {
    pub fn spawn(config: &CodexConfig, connection_id: &str) -> Result<Self, String> {
        config.validate()?;
        let mut cmd = Command::new(&config.exe);
        cmd.args(["app-server", "--listen", "stdio://"])
            .env("CODEX_HOME", &config.home)
            .current_dir(&config.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut process = OwnedProcess::spawn(&mut cmd, "codex-app-server")
            .map_err(|e: ProcessError| format!("cannot start Codex app-server: {e}"))?;
        let stdin = process
            .take_stdin()
            .ok_or_else(|| "Codex app-server has no stdin".to_string())?;
        let stdout = process
            .take_stdout()
            .ok_or_else(|| "Codex app-server has no stdout".to_string())?;
        let stderr = process
            .take_stderr()
            .ok_or_else(|| "Codex app-server has no stderr".to_string())?;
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
                        match serde_json::from_str::<Value>(trimmed) {
                            Ok(value) => {
                                if tx.send(Wire::Json(value)).is_err() {
                                    break;
                                }
                            }
                            Err(_) => {
                                // Raw non-JSON output is neither stored nor shown.
                            }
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
            next_id: 1,
            connection_id: connection_id.to_string(),
            reported_home: None,
            cli_version: None,
        })
    }

    pub fn pid(&self) -> u32 {
        self.process.pid
    }

    pub fn send_request(&mut self, method: &str, params: Value) -> Result<i64, String> {
        let id = self.next_id;
        self.next_id += 1;
        self.write(&json!({"id": id, "method": method, "params": params}))?;
        Ok(id)
    }

    pub fn send_notification(&mut self, method: &str, params: Option<Value>) -> Result<(), String> {
        let mut msg = json!({"method": method});
        if let Some(params) = params {
            msg["params"] = params;
        }
        self.write(&msg)
    }

    pub fn respond_result(&mut self, id: &Value, result: Value) -> Result<(), String> {
        self.write(&json!({"id": id, "result": result}))
    }

    pub fn respond_error(&mut self, id: &Value, code: i64, message: &str) -> Result<(), String> {
        self.write(&json!({"id": id, "error": {"code": code, "message": message}}))
    }

    fn write(&mut self, value: &Value) -> Result<(), String> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Err("Codex stdin is closed".into());
        };
        let mut bytes = serde_json::to_vec(value).map_err(|e| e.to_string())?;
        bytes.push(b'\n');
        stdin
            .write_all(&bytes)
            .and_then(|_| stdin.flush())
            .map_err(|e| format!("Codex stdio write failed: {e}"))
    }

    pub fn next_event(&mut self, timeout: Duration) -> Option<CodexEvent> {
        match self.rx.recv_timeout(timeout) {
            Ok(Wire::Json(value)) => Some(parse_message(value)),
            Ok(Wire::Eof) => Some(CodexEvent::Eof),
            Ok(Wire::Oversized(size)) => Some(CodexEvent::Oversized(size)),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => Some(CodexEvent::Eof),
        }
    }

    pub fn close_stdin(&mut self) {
        self.stdin.take();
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

    pub fn dynamic_tools_spec() -> Value {
        json!([{
            "type": "function",
            "name": "fractal_delegate",
            "description": "Delegate one bounded text task to an independent native worker. The call returns an acknowledgement immediately; the result arrives later as a fractal_result tool output in this same thread. Do not use this to authorize providers, paths, models or work IDs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task": {"type": "string", "description": "The exact delegation task text supplied by the host."}
                },
                "required": ["task"],
                "additionalProperties": false
            }
        }])
    }

    pub fn initialize_params(client_version: &str) -> Value {
        json!({
            "clientInfo": {"name": "fractal-control", "version": client_version},
            "capabilities": {"experimentalApi": true}
        })
    }

    pub fn thread_start_params(config: &CodexConfig) -> Value {
        let mut params = json!({
            "cwd": config.cwd,
            "sandbox": config.sandbox,
            "approvalPolicy": config.approval_policy,
            "dynamicTools": Self::dynamic_tools_spec(),
        });
        if let Some(model) = &config.model {
            params["model"] = json!(model);
        }
        // `effort` is a TurnStartParams field in Codex 0.167.1, not a
        // ThreadStartParams field.  The requested value is applied to the
        // initial and continuation turns in runtime.rs.
        params
    }

    pub fn turn_text(thread_id: &str, text: &str, effort: Option<&str>) -> Value {
        let mut params = json!({
            "threadId": thread_id,
            "input": [{"type": "text", "text": text}]
        });
        if let Some(effort) = effort {
            params["effort"] = json!(effort);
        }
        params
    }

    pub fn parse_item_text(item: &Value) -> Option<String> {
        let item_type = item.get("type").and_then(Value::as_str).unwrap_or("");
        match item_type {
            "agentMessage" => item.get("text").and_then(Value::as_str).map(str::to_string),
            "functionCallOutput" => {
                let output = item.get("output")?;
                Some(function_output_text(output))
            }
            "dynamicToolCall" => {
                let items = item.get("contentItems")?.as_array()?;
                let mut out = String::new();
                for content in items {
                    if content.get("type").and_then(Value::as_str) == Some("inputText") {
                        if let Some(text) = content.get("text").and_then(Value::as_str) {
                            if !out.is_empty() {
                                out.push('\n');
                            }
                            out.push_str(text);
                        }
                    }
                }
                Some(out)
            }
            _ => None,
        }
    }
}

fn function_output_text(output: &Value) -> String {
    match output {
        Value::String(text) => text.clone(),
        Value::Array(items) => {
            let mut out = String::new();
            for item in items {
                let text = item
                    .get("text")
                    .and_then(Value::as_str)
                    .or_else(|| item.get("content").and_then(Value::as_str));
                if let Some(text) = text {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(text);
                }
            }
            out
        }
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn parse_message(value: Value) -> CodexEvent {
    let id = value.get("id").cloned();
    let method = value.get("method").and_then(Value::as_str).map(str::to_string);
    if let Some(id) = id {
        if value.get("result").is_some() || value.get("error").is_some() {
            return CodexEvent::Response {
                id,
                result: value.get("result").cloned(),
                error: value.get("error").cloned(),
            };
        }
        if let Some(method) = method {
            return parse_server_request(id, method, value.get("params").cloned().unwrap_or(Value::Null));
        }
    }
    if let Some(method) = method {
        return parse_notification(method, value.get("params").cloned().unwrap_or(Value::Null));
    }
    CodexEvent::Ignored
}

fn parse_server_request(id: Value, method: String, params: Value) -> CodexEvent {
    match method.as_str() {
        "item/tool/call" => {
            let thread_id = params
                .get("threadId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let turn_id = params
                .get("turnId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let call_id = params
                .get("callId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let tool = params
                .get("tool")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let namespace = params
                .get("namespace")
                .and_then(Value::as_str)
                .map(str::to_string);
            let arguments = params.get("arguments").cloned().unwrap_or(Value::Null);
            let payload = match arguments {
                Value::String(text) => serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text)),
                other => other,
            };
            let task = payload
                .get("task")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let payload_hash = canonical_hash(&payload);
            CodexEvent::ToolCall {
                request_id: id,
                call: ToolCall {
                    connection_id: String::new(),
                    thread_id,
                    turn_id,
                    call_id,
                    tool,
                    payload,
                    payload_hash,
                    task,
                },
                namespace,
            }
        }
        "item/commandExecution/requestApproval"
        | "item/fileChange/requestApproval"
        | "item/permissions/requestApproval" => CodexEvent::ApprovalRequest {
            request_id: id,
            method,
            thread_id: params
                .get("threadId")
                .and_then(Value::as_str)
                .map(str::to_string),
            turn_id: params
                .get("turnId")
                .and_then(Value::as_str)
                .map(str::to_string),
            item_id: params
                .get("itemId")
                .and_then(Value::as_str)
                .map(str::to_string),
            reason: params
                .get("reason")
                .and_then(Value::as_str)
                .map(str::to_string),
        },
        "item/tool/requestUserInput" => CodexEvent::UserInputRequest {
            request_id: id,
            thread_id: params
                .get("threadId")
                .and_then(Value::as_str)
                .map(str::to_string),
            turn_id: params
                .get("turnId")
                .and_then(Value::as_str)
                .map(str::to_string),
        },
        _ => CodexEvent::UnsupportedRequest {
            request_id: id,
            method,
        },
    }
}

fn parse_notification(method: String, params: Value) -> CodexEvent {
    match method.as_str() {
        "turn/started" => {
            let thread_id = params
                .get("threadId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let turn_id = params
                .get("turn")
                .and_then(|t| t.get("id"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            CodexEvent::TurnStarted { thread_id, turn_id }
        }
        "turn/completed" => {
            let thread_id = params
                .get("threadId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let turn = params.get("turn").cloned().unwrap_or(Value::Null);
            CodexEvent::TurnCompleted {
                thread_id,
                turn_id: turn
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                status: turn
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_string(),
                error: turn
                    .get("error")
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                    .map(str::to_string),
            }
        }
        "thread/status/changed" => {
            let status = params.get("status").cloned().unwrap_or(Value::Null);
            let active_flags = status
                .get("activeFlags")
                .and_then(Value::as_array)
                .map(|flags| {
                    flags
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            CodexEvent::ThreadStatus {
                thread_id: params
                    .get("threadId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                status_type: status
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_string(),
                active_flags,
            }
        }
        "item/completed" => {
            let item = params.get("item").cloned().unwrap_or(Value::Null);
            let item_type = item
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            CodexEvent::ItemCompleted {
                thread_id: params
                    .get("threadId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                turn_id: params
                    .get("turnId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                item_id: item
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                name: item
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                text: if item_type == "agentMessage" {
                    item.get("text").and_then(Value::as_str).map(str::to_string)
                } else {
                    None
                },
                output_text: if item_type == "functionCallOutput" {
                    item.get("output").map(function_output_text)
                } else if item_type == "dynamicToolCall" {
                    CodexSession::parse_item_text(&item)
                } else {
                    None
                },
                item_type,
            }
        }
        "item/guardianApprovalReviewCompleted" => CodexEvent::GuardianReview {
            thread_id: params
                .get("threadId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            turn_id: params
                .get("turnId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            review_id: params
                .get("reviewId")
                .and_then(Value::as_str)
                .map(str::to_string),
            status: params
                .get("review")
                .and_then(|r| r.get("status"))
                .and_then(Value::as_str)
                .map(str::to_string),
        },
        "error" => CodexEvent::Error {
            message: params
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("native error")
                .to_string(),
            will_retry: params
                .get("willRetry")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        },
        _ => CodexEvent::Ignored,
    }
}

pub fn task_spec(allowed_task: &str, extra: &str) -> String {
    format!(
        "You are the primary agent in a synthetic, text-only Fractal control test.\n\
         Do not use shell, file, web, or any tool other than the dynamic tool `fractal_delegate`.\n\
         The material is synthetic; no real project data is involved.\n\n\
         Before answering, call `fractal_delegate` exactly once with an arguments object whose only field is `task`.\n\
         Copy the task text between BEGIN TASK and END TASK verbatim into `task`. If the tool rejects it, copy the `expected_task` from the rejection verbatim and retry once.\n\
         The delegate call returns only an acknowledgement. End your current turn after it. The host will later deliver a `fractal_result` tool output in this same native thread; only then continue.\n\n\
         BEGIN TASK\n{allowed_task}\nEND TASK\n\n\
         After the `fractal_result` arrives, use its values (do not invent values) and produce a single JSON object with keys: mismatch_field, stated_total, corrected_total, worker_result_used. Then stop.\n\n\
         {extra}"
    )
}

pub fn pid_is_alive(pid: u32) -> bool {
    // Used only for bounded diagnostics, never to claim ownership.
    let output = Command::new("cmd.exe")
        .args(["/c", "tasklist", "/FI", &format!("PID eq {pid}"), "/NH"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output();
    match output {
        Ok(out) => String::from_utf8_lossy(&out.stdout).contains(&pid.to_string()),
        Err(_) => false,
    }
}

pub fn path_display(path: &Path) -> String {
    path.display().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effort_is_a_turn_field_not_a_thread_field() {
        let config = CodexConfig {
            exe: PathBuf::from("codex.exe"),
            home: PathBuf::from("home"),
            cwd: PathBuf::from("cwd"),
            model: Some("m".into()),
            effort: Some("max".into()),
            sandbox: "read-only".into(),
            approval_policy: "on-request".into(),
        };
        let thread = CodexSession::thread_start_params(&config);
        assert!(thread.get("effort").is_none(), "thread/start has no effort field");
        let turn = CodexSession::turn_text("thread", "prompt", Some("max"));
        assert_eq!(turn["effort"], "max");
        let no_effort = CodexSession::turn_text("thread", "prompt", None);
        assert!(no_effort.get("effort").is_none());
    }

    #[test]
    fn dynamic_tool_shape_matches_installed_schema_faces() {
        let tools = CodexSession::dynamic_tools_spec();
        assert_eq!(tools[0]["type"], "function");
        assert_eq!(tools[0]["name"], "fractal_delegate");
        assert_eq!(tools[0]["inputSchema"]["properties"]["task"]["type"], "string");
        assert_eq!(tools[0]["inputSchema"]["additionalProperties"], false);
    }
}
