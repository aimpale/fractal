//! One-process-per-provider adapters for Codex app-server and ACP (Grok/dsh).
//!
//! Verified against the installed CLIs on this Windows host on 2026-11-12:
//! Codex CLI 0.167.1 app-server, Grok Build 1.0.77 `agent stdio`, and
//! DeepSeek Harness 0.2.2-rc.1 `--profile acp`. The adapters only speak each
//! CLI's own protocol; they do not create a second model loop or read auth.
//!
//! The backend owns its child processes and stdin. A reader thread per child
//! forwards newline-delimited JSON to the owner thread; the UI only sees typed
//! events and never blocks on a child.

use crate::model::{defaults_for, choose_effort, Choice, ModelChoice};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command as ProcessCommand, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Mutex;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Debug, serde::Serialize)]
pub struct ToolEvidence {
    pub command: String,
    pub success: bool,
    pub exit_code: Option<i32>,
    pub output: String,
    pub source: String,
}

#[derive(Clone, Debug)]
pub struct PermissionOption {
    pub id: String,
    pub label: String,
    pub kind: String,
}

#[derive(Clone, Debug)]
pub struct PermissionRequest {
    pub id: String,
    pub title: String,
    pub detail: String,
    pub options: Vec<PermissionOption>,
}

#[derive(Clone, Debug)]
pub enum Event {
    ConnectionEpoch(u64),
    Status(String),
    Catalog {
        provider: String,
        models: Vec<ModelChoice>,
        efforts: Vec<Choice>,
        current_model: String,
        current_effort: String,
    },
    Efforts {
        model: String,
        efforts: Vec<Choice>,
        default_effort: String,
    },
    SessionReady {
        native_id: String,
    },
    AssistantStart {
        id: String,
    },
    AssistantDelta {
        id: String,
        delta: String,
    },
    AssistantDone {
        id: String,
        text: String,
    },
    Tool {
        evidence: Option<ToolEvidence>,
        id: String,
        title: String,
        detail: String,
        status: String,
    },
    Notice(String),
    Error(String),
    TurnStarted {
        turn_id: String,
        attempt_id: String,
    },
    TurnDone {
        attempt_id: String,
        status: String,
        detail: String,
    },
    StopPending {
        attempt_id: String,
    },
    StopUnknown {
        attempt_id: String,
    },
    Permission(PermissionRequest),
    PermissionResolved {
        id: String,
    },
    Context {
        used: u64,
        size: u64,
    },
    Capabilities {
        provider: String,
        capabilities: Value,
    },
    Disconnected(String),
}

#[derive(Clone, Debug)]
pub enum Command {
    Connect {
        provider: String,
        cwd: String,
        model: String,
        effort: String,
        resume: Option<String>,
    },
    Prompt {
        attempt_id: String,
        text: String,
        model: String,
        effort: String,
    },
    Cancel {
        attempt_id: String,
    },
    SetConfig {
        model: String,
        effort: String,
    },
    ModelSelected {
        model: String,
    },
    Permission {
        id: String,
        option: String,
    },
    Disconnect,
}

pub struct Backend {
    tx: Sender<Command>,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl Backend {
    #[cfg(test)]
    pub fn test_channel() -> (Self, Receiver<Command>) {
        let (tx, rx) = mpsc::channel();
        (Self { tx, join: Mutex::new(None) }, rx)
    }
    pub fn spawn(home: PathBuf, event_tx: Sender<Event>) -> Self {
        let (tx, rx) = mpsc::channel();
        let join = thread::spawn(move || run(home, event_tx, rx));
        Self {
            tx,
            join: Mutex::new(Some(join)),
        }
    }

    pub fn send(&self, cmd: Command) -> bool {
        self.tx.send(cmd).is_ok()
    }

    pub fn shutdown(&self) {
        let _ = self.tx.send(Command::Disconnect);
        let join = self.join.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(join) = join { let _ = join.join(); }
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        self.shutdown();
    }
}

enum Wire {
    Json(u64, Value),
    Closed(u64),
}

struct Proc {
    epoch: u64,
    child: Child,
    stdin: ChildStdin,
    pid: u32,
    closed: bool,
}

impl Proc {
    fn write(&mut self, msg: &Value) -> Result<(), String> {
        let mut text = serde_json::to_string(msg).map_err(|e| e.to_string())?;
        text.push('\n');
        self.stdin
            .write_all(text.as_bytes())
            .and_then(|_| self.stdin.flush())
            .map_err(|e| format!("stdin: {e}"))
    }

    fn kill(&mut self) {
        if self.closed { return; }
        self.closed = true;
        let running = matches!(self.child.try_wait(), Ok(None));
        #[cfg(windows)]
        {
            if running && self.pid != 0 && self.child.id() == self.pid {
                let taskkill = r"C:\Windows\System32\taskkill.exe";
                let mut c = ProcessCommand::new(taskkill);
                c.args(["/PID", &self.pid.to_string(), "/T", "/F"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                c.creation_flags(CREATE_NO_WINDOW);
                let _ = c.status();
            }
        }
        if running { let _ = self.child.kill(); }
        let _ = self.child.wait();
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        self.kill();
    }
}

enum Live {
    Codex(Codex),
    Acp(Acp),
}

impl Live {
    fn epoch(&self) -> u64 {
        match self {
            Live::Codex(c) => c.proc.epoch,
            Live::Acp(a) => a.proc.epoch,
        }
    }

    fn kill(&mut self) {
        match self {
            Live::Codex(c) => c.proc.kill(),
            Live::Acp(a) => a.proc.kill(),
        }
    }
}

enum Pending {
    CodexInit,
    CodexModels,
    CodexThread,
    CodexTurn,
    CodexInterrupt,
    AcpInit,
    AcpNew,
    AcpResume,
    AcpPrompt,
    AcpSetConfig,
}

enum PermissionKind {
    CodexCommand,
    CodexPermission { params: Value },
    Acp,
}

struct PermissionEntry {
    id: Value,
    kind: PermissionKind,
    method: String,
}

struct Codex {
    proc: Proc,
    cwd: String,
    next_id: i64,
    pending: HashMap<i64, Pending>,
    thread_id: Option<String>,
    turn_id: Option<String>,
    current_attempt: Option<String>,
    busy: bool,
    cancel_pending: bool,
    cancel_deadline: Option<Instant>,
    selected_model: String,
    selected_effort: String,
    resume: Option<String>,
    resume_attempted: bool,
    resume_fallback_done: bool,
    models: Vec<ModelChoice>,
    model_efforts: HashMap<String, Vec<Choice>>,
    permissions: HashMap<String, PermissionEntry>,
}

struct Acp {
    proc: Proc,
    provider: String,
    cwd: String,
    next_id: i64,
    pending: HashMap<i64, Pending>,
    session_id: Option<String>,
    current_attempt: Option<String>,
    busy: bool,
    cancel_pending: bool,
    cancel_deadline: Option<Instant>,
    selected_model: String,
    selected_effort: String,
    actual_model: String,
    actual_effort: String,
    resume: Option<String>,
    resume_id: Option<String>,
    models: Vec<ModelChoice>,
    efforts: Vec<Choice>,
    model_config_id: String,
    effort_config_id: String,
    pending_prompt: Option<String>,
    pending_configs: VecDeque<(String, String)>,
    permissions: HashMap<String, PermissionEntry>,
    assistant_counter: u64,
    current_assistant: Option<String>,
    thought_counter: u64,
    current_thought: Option<String>,
    current_thought_text: String,
    tool_titles: HashMap<String, String>,
}

fn close_live(l: &mut Live) {
    if let Live::Acp(a) = l {
        if let Some(session_id) = a.session_id.clone() {
            let id = a.next_id;
            a.next_id += 1;
            let _ = a.proc.write(&acp_message(json!({
                "id": id,
                "method": "session/close",
                "params": {"sessionId": session_id}
            })));
            // dsh flushes persistence during session/close; give it a bounded
            // moment before the process tree is terminated.
            thread::sleep(Duration::from_millis(750));
        }
    }
}

fn run(home: PathBuf, event_tx: Sender<Event>, rx: Receiver<Command>) {
    let (wire_tx, wire_rx) = mpsc::channel::<Wire>();
    let mut live: Option<Live> = None;
    let mut generation = 0u64;
    loop {
        while let Ok(wire) = wire_rx.try_recv() {
            match wire {
                Wire::Json(epoch, value) => {
                    if let Some(l) = live.as_mut() {
                        if l.epoch() == epoch {
                            handle_json(l, value, &event_tx);
                        }
                    }
                }
                Wire::Closed(epoch) => {
                    if let Some(l) = live.as_ref() {
                        if l.epoch() == epoch {
                            let _ = event_tx.send(Event::Disconnected(
                                "процесс подключения завершился".into(),
                            ));
                            live = None;
                        }
                    }
                }
            }
        }

        if let Some(l) = live.as_mut() {
            let deadline = match l {
                Live::Codex(c) => c.cancel_deadline,
                Live::Acp(a) => a.cancel_deadline,
            };
            if let Some(d) = deadline {
                if Instant::now() >= d {
                    let attempt_id = match l {
                        Live::Codex(c) => {
                            c.cancel_deadline = None;
                            c.current_attempt.clone().unwrap_or_default()
                        }
                        Live::Acp(a) => {
                            a.cancel_deadline = None;
                            a.current_attempt.clone().unwrap_or_default()
                        }
                    };
                    let _ = event_tx.send(Event::StopUnknown { attempt_id });
                }
            }
        }

        match rx.recv_timeout(Duration::from_millis(25)) {
            Ok(Command::Disconnect) => {
                if let Some(mut l) = live.take() {
                    close_live(&mut l);
                    l.kill();
                }
                return;
            }
            Ok(cmd) => {
                if let Command::Connect {
                    provider,
                    cwd,
                    model,
                    effort,
                    resume,
                } = cmd
                {
                    if let Some(mut old) = live.take() {
                        close_live(&mut old);
                        old.kill();
                    }
                    generation = generation.wrapping_add(1);
                    let _ = event_tx.send(Event::ConnectionEpoch(generation));
                    match start_live(
                        &provider,
                        &cwd,
                        &model,
                        &effort,
                        resume,
                        generation,
                        &home,
                        &wire_tx,
                        &event_tx,
                    ) {
                        Ok(l) => live = Some(l),
                        Err(e) => {
                            let _ = event_tx.send(Event::Error(e));
                        }
                    }
                } else if let Some(l) = live.as_mut() {
                    handle_command(l, cmd, &event_tx);
                } else {
                    match cmd {
                        Command::Prompt { attempt_id, .. } => {
                            let _ = event_tx.send(Event::Error(
                                "подключение не установлено; ход не отправлен".into(),
                            ));
                            let _ = event_tx.send(Event::TurnDone {
                                attempt_id,
                                status: "failed".into(),
                                detail: "нет подключения".into(),
                            });
                        }
                        Command::Cancel { .. } => {
                            let _ = event_tx.send(Event::Notice("нет активного хода".into()));
                        }
                        _ => {}
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                if let Some(mut l) = live.take() {
                    close_live(&mut l);
                    l.kill();
                }
                return;
            }
        }
    }
}

fn start_live(
    provider: &str,
    cwd: &str,
    model: &str,
    effort: &str,
    resume: Option<String>,
    epoch: u64,
    home: &Path,
    wire_tx: &Sender<Wire>,
    event_tx: &Sender<Event>,
) -> Result<Live, String> {
    let p = provider.to_ascii_lowercase();
    let _ = event_tx.send(Event::Status(format!("Запуск {p}…")));
    let proc = spawn_proc(&p, cwd, epoch, home, wire_tx)?;
    match p.as_str() {
        "codex" => {
            let mut c = Codex {
                proc,
                cwd: cwd.to_string(),
                next_id: 1,
                pending: HashMap::new(),
                thread_id: None,
                turn_id: None,
                current_attempt: None,
                busy: false,
                cancel_pending: false,
                cancel_deadline: None,
                selected_model: if model.is_empty() {
                    defaults_for("codex").0
                } else {
                    model.to_string()
                },
                selected_effort: if effort.is_empty() {
                    defaults_for("codex").1
                } else {
                    effort.to_string()
                },
                resume,
                resume_attempted: false,
                resume_fallback_done: false,
                models: Vec::new(),
                model_efforts: HashMap::new(),
                permissions: HashMap::new(),
            };
            let params = json!({
                "clientInfo": {
                    "name": "fractal-window-prototype",
                    "title": null,
                    "version": env!("CARGO_PKG_VERSION")
                },
                "capabilities": null
            });
            send_codex_request(&mut c, "initialize", params, Pending::CodexInit)?;
            Ok(Live::Codex(c))
        }
        "grok" | "dsh" => {
            let mut a = Acp {
                proc,
                provider: p.clone(),
                cwd: cwd.to_string(),
                next_id: 1,
                pending: HashMap::new(),
                session_id: None,
                current_attempt: None,
                busy: false,
                cancel_pending: false,
                cancel_deadline: None,
                selected_model: if model.is_empty() {
                    defaults_for(&p).0
                } else {
                    model.to_string()
                },
                selected_effort: if effort.is_empty() {
                    defaults_for(&p).1
                } else {
                    effort.to_string()
                },
                actual_model: String::new(),
                actual_effort: String::new(),
                resume_id: resume.clone(),
                resume,
                models: Vec::new(),
                efforts: Vec::new(),
                model_config_id: "model".into(),
                effort_config_id: "reasoning_effort".into(),
                pending_prompt: None,
                pending_configs: VecDeque::new(),
                permissions: HashMap::new(),
                assistant_counter: 0,
                current_assistant: None,
                thought_counter: 0,
                current_thought: None,
                current_thought_text: String::new(),
                tool_titles: HashMap::new(),
            };
            let params = json!({
                "protocolVersion": 1,
                "clientCapabilities": {
                    "fs": {"readTextFile": false, "writeTextFile": false},
                    "terminal": false
                },
                "clientInfo": {
                    "name": "fractal-window-prototype",
                    "version": env!("CARGO_PKG_VERSION")
                }
            });
            send_acp_request(&mut a, "initialize", params, Pending::AcpInit)?;
            Ok(Live::Acp(a))
        }
        _ => Err(format!("неизвестный провайдер: {provider}")),
    }
}

// Select the native profile only for the Codex child. Never inspect or copy
// profile/auth contents and never change the parent or other providers' env.
fn configure_codex_home(
    cmd: &mut ProcessCommand, provider: &str, args: &[String], configured: Option<OsString>,
) {
    if provider != "codex" { return; }
    let home = crate::parse_arg(args, "--codex-home").map(OsString::from).or(configured);
    if let Some(home) = home.filter(|home| !home.is_empty()) {
        cmd.env("CODEX_HOME", home);
    }
}

fn spawn_proc(
    provider: &str,
    cwd: &str,
    epoch: u64,
    home: &Path,
    wire_tx: &Sender<Wire>,
) -> Result<Proc, String> {
    let mut cmd = match provider {
        "codex" => {
            let exe = std::env::var("FRACTAL_CODEX_EXE").unwrap_or_else(|_| {
                r"C:\Users\admin\AppData\Roaming\npm\node_modules\@openai\codex\node_modules\@openai\codex-win32-x64\vendor\x86_64-pc-windows-msvc\bin\codex.exe".into()
            });
            if Path::new(&exe).is_file() {
                let mut c = ProcessCommand::new(exe);
                c.args(["app-server", "--listen", "stdio://"]);
                c
            } else {
                let fallback = std::env::var("FRACTAL_CODEX_CMD")
                    .unwrap_or_else(|_| r"C:\Users\admin\AppData\Roaming\npm\codex.cmd".into());
                if !Path::new(&fallback).is_file() {
                    return Err(format!("Codex CLI не найден: {exe} / {fallback}"));
                }
                let mut c = ProcessCommand::new("cmd.exe");
                c.arg("/c")
                    .arg(&fallback)
                    .args(["app-server", "--listen", "stdio://"]);
                c
            }
        }
        "grok" => {
            let exe = std::env::var("FRACTAL_GROK_EXE")
                .unwrap_or_else(|_| r"C:\Users\admin\.grok\bin\grok.exe".into());
            if !Path::new(&exe).is_file() {
                return Err(format!("Grok CLI не найден: {exe}"));
            }
            let mut c = ProcessCommand::new(exe);
            c.args(["agent", "--no-leader", "stdio"]);
            c
        }
        "dsh" => {
            let script = std::env::var("FRACTAL_DSH_CMD").unwrap_or_else(|_| {
                r"C:\Users\admin\AppData\Local\Programs\DeepSeek Harness\resources\runtime\cli\bin\dsh.cmd".into()
            });
            if !Path::new(&script).is_file() {
                return Err(format!("dsh CLI не найден: {script}"));
            }
            let mut c = ProcessCommand::new("cmd.exe");
            c.arg("/c").arg(&script).args(["--profile", "acp"]);
            if std::env::var_os("DSH_HOME").is_none() && Path::new(r"C:\dsdev").is_dir() {
                c.env("DSH_HOME", r"C:\dsdev");
            }
            c
        }
        _ => return Err(format!("неизвестный провайдер: {provider}")),
    };

    configure_codex_home(&mut cmd, provider, &std::env::args().collect::<Vec<_>>(),
        std::env::var_os("FRACTAL_CODEX_HOME"));
    cmd.current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("не удалось запустить {provider}: {e}"))?;
    let pid = child.id();
    let stdout = child.stdout.take().ok_or("no stdout")?;
    let stderr = child.stderr.take().ok_or("no stderr")?;
    let stdin = child.stdin.take().ok_or("no stdin")?;

    let tx = wire_tx.clone();
    let provider_for_reader = provider.to_string();
    let home_for_reader = home.to_path_buf();
    thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    let text = line.trim();
                    if text.is_empty() {
                        continue;
                    }
                    match serde_json::from_str::<Value>(text) {
                        Ok(v) => {
                            if tx.send(Wire::Json(epoch, v)).is_err() {
                                break;
                            }
                        }
                        Err(_) => {
                            // Keep unsupported output visible in the log, not the chat.
                            log_line(&home_for_reader, &format!("[{provider_for_reader}] non-json: {text}"));
                        }
                    }
                }
                Err(_) => break,
            }
        }
        let _ = tx.send(Wire::Closed(epoch));
    });

    let log_path = home.join("logs").join(format!("{provider}.log"));
    if let Some(parent) = log_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut log = if std::env::var("FRACTAL_WINDOW_DEBUG_LOG").as_deref() == Ok("1") { OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .ok() } else { None };
    if let Some(f) = log.as_mut() {
        let _ = writeln!(
            f,
            "\n===== {} {} cwd={} pid={} =====",
            provider,
            crate::model::now_ms(),
            cwd,
            pid
        );
    }
    thread::spawn(move || {
        let mut reader = BufReader::new(stderr);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    if let Some(f) = log.as_mut() {
                        let _ = f.write_all(line.as_bytes());
                        let _ = f.flush();
                    }
                }
                Err(_) => break,
            }
        }
    });

    Ok(Proc {
        epoch,
        child,
        stdin,
        pid,
        closed: false,
    })
}

fn log_line(home: &Path, text: &str) {
    if std::env::var("FRACTAL_WINDOW_DEBUG_LOG").as_deref() != Ok("1") { return; }
    let path = home.join("logs").join("window.log");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{text}");
    }
}

fn codex_message(msg: Value) -> Value {
    // Codex 0.167.1 uses a JSON-RPC-shaped envelope without the jsonrpc key.
    msg
}

fn acp_message(msg: Value) -> Value {
    let mut msg = msg;
    if let Value::Object(ref mut map) = msg {
        map.insert("jsonrpc".into(), json!("2.0"));
    }
    msg
}

fn send_codex_request(
    c: &mut Codex,
    method: &str,
    params: Value,
    pending: Pending,
) -> Result<(), String> {
    let id = c.next_id;
    c.next_id += 1;
    c.pending.insert(id, pending);
    c.proc
        .write(&codex_message(json!({"id": id, "method": method, "params": params})))
}

fn send_codex_notification(c: &mut Codex, method: &str, params: Option<Value>) -> Result<(), String> {
    let mut msg = json!({"method": method});
    if let Some(p) = params {
        msg["params"] = p;
    }
    c.proc.write(&codex_message(msg))
}

fn send_acp_request(
    a: &mut Acp,
    method: &str,
    params: Value,
    pending: Pending,
) -> Result<(), String> {
    let id = a.next_id;
    a.next_id += 1;
    a.pending.insert(id, pending);
    a.proc
        .write(&acp_message(json!({"id": id, "method": method, "params": params})))
}

fn send_acp_notification(a: &mut Acp, method: &str, params: Value) -> Result<(), String> {
    a.proc
        .write(&acp_message(json!({"method": method, "params": params})))
}

fn turn_failed(tx: &Sender<Event>, attempt_id: &str, detail: impl Into<String>) {
    let _ = tx.send(Event::TurnDone {
        attempt_id: attempt_id.to_string(),
        status: "failed".into(),
        detail: detail.into(),
    });
}

fn handle_command(l: &mut Live, cmd: Command, tx: &Sender<Event>) {
    match (l, cmd) {
        (
            Live::Codex(c),
            Command::Prompt {
                attempt_id,
                text,
                model,
                effort,
            },
        ) => {
            if c.busy {
                let _ = tx.send(Event::Error(
                    "ход уже идёт; ввод сохранён, дождитесь завершения или нажмите Stop".into(),
                ));
                return;
            }
            let Some(thread_id) = c.thread_id.clone() else {
                turn_failed(tx, &attempt_id, "сессия Codex не готова");
                return;
            };
            let effort = c
                .models
                .iter()
                .find(|m| m.id == model)
                .map(|m| choose_effort(&m.efforts, &effort))
                .unwrap_or(effort);
            c.selected_model = model.clone();
            c.selected_effort = effort.clone();
            c.current_attempt = Some(attempt_id.clone());
            c.cancel_pending = false;
            let params = json!({
                "threadId": thread_id,
                "input": [{"type": "text", "text": text, "text_elements": []}],
                "model": model,
                "effort": effort
            });
            if let Err(e) = send_codex_request(c, "turn/start", params, Pending::CodexTurn) {
                c.current_attempt = None;
                turn_failed(tx, &attempt_id, format!("turn/start: {e}"));
            } else {
                let _ = tx.send(Event::Status("Ход отправлен".into()));
            }
        }
        (Live::Codex(c), Command::Cancel { attempt_id }) => {
            if c.current_attempt.as_deref() != Some(attempt_id.as_str()) {
                let _ = tx.send(Event::Notice(
                    "остановка относится к другому ходу; ничего не отправлено".into(),
                ));
                return;
            }
            if !c.busy || c.turn_id.is_none() {
                c.cancel_pending = true;
                let _ = tx.send(Event::StopPending { attempt_id });
                let _ = tx.send(Event::Notice(
                    "Остановка будет запрошена сразу после подтверждения хода".into(),
                ));
                return;
            }
            let (Some(thread_id), Some(turn_id)) = (c.thread_id.clone(), c.turn_id.clone()) else {
                let _ = tx.send(Event::Error("не найден активный turn для остановки".into()));
                return;
            };
            let params = json!({"threadId": thread_id, "turnId": turn_id});
            if let Err(e) = send_codex_request(c, "turn/interrupt", params, Pending::CodexInterrupt) {
                let _ = tx.send(Event::Error(format!("turn/interrupt: {e}")));
            } else {
                c.cancel_deadline = Some(Instant::now() + Duration::from_secs(10));
                let _ = tx.send(Event::StopPending { attempt_id });
            }
        }
        (Live::Codex(c), Command::SetConfig { model, effort }) => {
            c.selected_model = model;
            c.selected_effort = effort;
        }
        (Live::Codex(c), Command::ModelSelected { model }) => {
            if let Some(m) = c.models.iter().find(|m| m.id == model) {
                c.selected_model = model.clone();
                let default = if c
                    .model_efforts
                    .get(&model)
                    .map(|e| e.iter().any(|x| x.id == c.selected_effort))
                    .unwrap_or(false)
                {
                    c.selected_effort.clone()
                } else {
                    m.default_effort.clone()
                };
                c.selected_effort = default.clone();
                let _ = tx.send(Event::Efforts {
                    model: model.clone(),
                    efforts: m.efforts.clone(),
                    default_effort: default,
                });
            }
        }
        (Live::Codex(c), Command::Permission { id, option }) => {
            respond_codex_permission(c, &id, &option, tx);
        }
        (
            Live::Acp(a),
            Command::Prompt {
                attempt_id,
                text,
                model,
                effort,
            },
        ) => {
            if a.busy {
                let _ = tx.send(Event::Error(
                    "ход уже идёт; ввод сохранён, дождитесь завершения или нажмите Stop".into(),
                ));
                return;
            }
            if a.session_id.is_none() {
                turn_failed(tx, &attempt_id, "ACP-сессия не готова");
                return;
            }
            a.selected_model = model.clone();
            a.selected_effort = effort.clone();
            a.pending_prompt = Some(text);
            a.pending_configs.clear();
            a.current_attempt = Some(attempt_id.clone());
            a.cancel_pending = false;
            if model != a.current_model_value() {
                a.pending_configs
                    .push_back((a.model_config_id.clone(), model));
            }
            if effort != a.current_effort_value() {
                a.pending_configs
                    .push_back((a.effort_config_id.clone(), effort));
            }
            acp_send_next(a, tx);
        }
        (Live::Acp(a), Command::Cancel { attempt_id }) => {
            if a.current_attempt.as_deref() != Some(attempt_id.as_str()) {
                let _ = tx.send(Event::Notice(
                    "остановка относится к другому ходу; ничего не отправлено".into(),
                ));
                return;
            }
            let permission_ids: Vec<_> = a.permissions.keys().cloned().collect();
            for id in permission_ids {
                respond_acp_permission(a, &id, "cancelled", tx);
            }
            if a.pending_prompt.is_some() && !a.busy {
                a.pending_prompt = None;
                a.pending_configs.clear();
                a.current_attempt = None;
                a.cancel_pending = false;
                let _ = tx.send(Event::TurnDone {
                    attempt_id,
                    status: "cancelled".into(),
                    detail: "Отменено до отправки prompt".into(),
                });
                return;
            }
            if !a.busy || a.session_id.is_none() {
                a.cancel_pending = true;
                let _ = tx.send(Event::StopPending { attempt_id });
                let _ = tx.send(Event::Notice(
                    "Остановка будет запрошена сразу после подтверждения хода".into(),
                ));
                return;
            }
            let Some(session_id) = a.session_id.clone() else {
                let _ = tx.send(Event::Error("не найдена ACP-сессия".into()));
                return;
            };
            if let Err(e) = send_acp_notification(
                a,
                "session/cancel",
                json!({"sessionId": session_id}),
            ) {
                let _ = tx.send(Event::Error(format!("session/cancel: {e}")));
            } else {
                a.cancel_deadline = Some(Instant::now() + Duration::from_secs(10));
                let _ = tx.send(Event::StopPending { attempt_id });
            }
        }
        (Live::Acp(a), Command::SetConfig { model, effort }) => {
            a.selected_model = model;
            a.selected_effort = effort;
        }
        (Live::Acp(a), Command::ModelSelected { model }) => {
            if let Some(m) = a.models.iter().find(|m| m.id == model) {
                a.selected_model = model.clone();
                if !m.efforts.iter().any(|e| e.id == a.selected_effort) {
                    a.selected_effort = m.default_effort.clone();
                }
                let _ = tx.send(Event::Efforts {
                    model,
                    efforts: m.efforts.clone(),
                    default_effort: a.selected_effort.clone(),
                });
            }
        }
        (Live::Acp(a), Command::Permission { id, option }) => {
            respond_acp_permission(a, &id, &option, tx);
        }
        _ => {}
    }
}

impl Acp {
    fn current_model_value(&self) -> String {
        self.actual_model.clone()
    }
    fn current_effort_value(&self) -> String {
        self.actual_effort.clone()
    }
}

fn confirm_acp_prompt(a: &mut Acp, tx: &Sender<Event>) {
    let Some(attempt_id) = a.current_attempt.clone() else { return };
    let _ = tx.send(Event::TurnStarted { turn_id: attempt_id.clone(), attempt_id });
}

fn codex_command_evidence(item: &Value) -> Option<ToolEvidence> {
    if item.get("type")?.as_str()? != "commandExecution" { return None; }
    let code = i32::try_from(item.get("exitCode")?.as_i64()?).ok()?;
    let command = item.get("command")?.as_str()?.to_string();
    if command.trim().is_empty() { return None; }
    Some(ToolEvidence {
        command,
        success: code == 0,
        exit_code: Some(code),
        output: truncate(item.get("aggregatedOutput").and_then(Value::as_str).unwrap_or(""), 8000),
        source: "codex/commandExecution/exitCode".into(),
    })
}

fn acp_send_next(a: &mut Acp, tx: &Sender<Event>) {    if let Some((config_id, value)) = a.pending_configs.pop_front() {
        let Some(session_id) = a.session_id.clone() else {
            let attempt = a.current_attempt.take().unwrap_or_default();
            a.pending_prompt = None;
            turn_failed(tx, &attempt, "ACP-сессия не готова");
            return;
        };
        let params = json!({
            "sessionId": session_id,
            "configId": config_id,
            "value": value
        });
        if let Err(e) = send_acp_request(a, "session/set_config_option", params, Pending::AcpSetConfig)
        {
            let attempt = a.current_attempt.take().unwrap_or_default();
            a.pending_prompt = None;
            a.pending_configs.clear();
            turn_failed(tx, &attempt, format!("set_config_option: {e}"));
        }
        return;
    }
    let Some(text) = a.pending_prompt.take() else {
        return;
    };
    let Some(session_id) = a.session_id.clone() else {
        let attempt = a.current_attempt.take().unwrap_or_default();
        turn_failed(tx, &attempt, "ACP-сессия не готова");
        return;
    };
    let params = json!({
        "sessionId": session_id,
        "prompt": [{"type": "text", "text": text}]
    });
    match send_acp_request(a, "session/prompt", params, Pending::AcpPrompt) {
        Ok(()) => {
            a.busy = true;
            a.current_assistant = None;
            a.current_thought = None;
            a.current_thought_text.clear();
            // A successful pipe write is dispatch, not a remote receipt. The
            // matching successful v1 prompt response confirms delivery below.
            if a.cancel_pending {
                a.cancel_pending = false;
                if let Some(session_id) = a.session_id.clone() {
                    if let Err(e) = send_acp_notification(
                        a,
                        "session/cancel",
                        json!({"sessionId": session_id}),
                    ) {
                        let _ = tx.send(Event::Error(format!("session/cancel: {e}")));
                    } else {
                        a.cancel_deadline = Some(Instant::now() + Duration::from_secs(10));
                    }
                }
            }
            let _ = tx.send(Event::Status("Ход отправлен".into()));
        }
        Err(e) => {
            let attempt = a.current_attempt.take().unwrap_or_default();
            turn_failed(tx, &attempt, format!("session/prompt: {e}"));
        }
    }
}

fn handle_json(l: &mut Live, v: Value, tx: &Sender<Event>) {
    let id = v.get("id").and_then(|id| id.as_i64());
    if let Some(id) = id {
        if v.get("result").is_some() || v.get("error").is_some() {
            handle_response(l, id, v, tx);
            return;
        }
        if v.get("method").is_some() {
            handle_server_request(l, v, tx);
            return;
        }
    }
    if v.get("method").is_some() && v.get("id").is_none() {
        handle_notification(l, v, tx);
    }
}

fn pending_label(p: &Pending) -> String {
    match p {
        Pending::CodexInit => "initialize",
        Pending::CodexModels => "model/list",
        Pending::CodexThread => "thread/start|resume",
        Pending::CodexTurn => "turn/start",
        Pending::CodexInterrupt => "turn/interrupt",
        Pending::AcpInit => "initialize",
        Pending::AcpNew => "session/new",
        Pending::AcpResume => "session/load|resume",
        Pending::AcpPrompt => "session/prompt",
        Pending::AcpSetConfig => "session/set_config_option",
    }
    .into()
}

fn handle_response(l: &mut Live, id: i64, v: Value, tx: &Sender<Event>) {
    let (pending, error) = match l {
        Live::Codex(c) => (c.pending.remove(&id), v.get("error").cloned()),
        Live::Acp(a) => (a.pending.remove(&id), v.get("error").cloned()),
    };
    let Some(pending) = pending else {
        return;
    };
    if let Some(err) = error {
        let message = err
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("неизвестная ошибка");
        match pending {
            Pending::CodexInit | Pending::AcpInit => {
                let _ = tx.send(Event::Error(format!(
                    "{}: {}",
                    pending_label(&pending),
                    message
                )));
                let _ = tx.send(Event::Disconnected("инициализация не удалась".into()));
                l.kill();
            }
            Pending::CodexTurn => {
                if let Live::Codex(c) = l {
                    let attempt = c.current_attempt.take().unwrap_or_default();
                    c.busy = false;
                    c.turn_id = None;
                    c.cancel_deadline = None;
                    turn_failed(tx, &attempt, format!("turn/start: {message}"));
                }
            }
            Pending::AcpPrompt => {
                if let Live::Acp(a) = l {
                    let attempt = a.current_attempt.take().unwrap_or_default();
                    a.busy = false;
                    a.pending_prompt = None;
                    a.cancel_deadline = None;
                    turn_failed(tx, &attempt, format!("session/prompt: {message}"));
                }
            }
            Pending::AcpSetConfig => {
                if let Live::Acp(a) = l {
                    let attempt = a.current_attempt.take().unwrap_or_default();
                    a.pending_prompt = None;
                    a.pending_configs.clear();
                    turn_failed(tx, &attempt, format!("set_config_option: {message}"));
                }
            }
            Pending::CodexThread => {
                if let Live::Codex(c) = l {
                    if c.resume_attempted && !c.resume_fallback_done {
                        c.resume_fallback_done = true;
                        c.resume_attempted = false;
                        c.thread_id = None;
                        let _ = tx.send(Event::Notice(
                            "native Codex thread не найден; создаю новую сессию".into(),
                        ));
                        let mut params = json!({
                            "cwd": c.proc_cwd(),
                            "sandbox": "workspace-write",
                            "approvalPolicy": "on-request"
                        });
                        if !c.selected_model.is_empty() {
                            params["model"] = json!(c.selected_model);
                        }
                        if let Err(e) =
                            send_codex_request(c, "thread/start", params, Pending::CodexThread)
                        {
                            let _ = tx.send(Event::Error(format!("thread/start: {e}")));
                        }
                        return;
                    }
                    let _ = tx.send(Event::Error(format!(
                        "thread/start|resume: {message}"
                    )));
                }
            }
            _ => {
                let _ = tx.send(Event::Error(format!(
                    "{}: {}",
                    pending_label(&pending),
                    message
                )));
            }
        }
        return;
    }
    let result = v.get("result").cloned().unwrap_or(Value::Null);
    match (l, pending) {
        (Live::Codex(c), Pending::CodexInit) => {
            let _ = send_codex_notification(c, "initialized", None);
            let _ = tx.send(Event::Capabilities {
                provider: "codex".into(),
                capabilities: json!({
                    "protocol": "codex-app-server/stdio",
                    "initialize": result,
                    "adapter": {
                        "model_catalog": "model/list + supportedReasoningEfforts",
                        "streaming": ["item/agentMessage/delta"],
                        "tool_lifecycle": true,
                        "permissions": ["commandExecution", "fileChange", "permissions"],
                        "resume": "thread/resume",
                        "stop": "turn/interrupt",
                        "usage": "thread/tokenUsage/updated"
                    }
                }),
            });
            let params = json!({"includeHidden": true, "limit": 100});
            if let Err(e) = send_codex_request(c, "model/list", params, Pending::CodexModels) {
                let _ = tx.send(Event::Error(e));
            }
        }
        (Live::Codex(c), Pending::CodexModels) => {
            parse_codex_models_page(c, &result);
            let cursor = result.get("nextCursor").and_then(|v| v.as_str());
            if let Some(cursor) = cursor {
                let params = json!({"includeHidden": true, "limit": 100, "cursor": cursor});
                if let Err(e) = send_codex_request(c, "model/list", params, Pending::CodexModels) {
                    let _ = tx.send(Event::Error(e));
                }
            } else {
                if !c.models.iter().any(|m| m.id == c.selected_model) {
                    if let Some(first) = c.models.first() {
                        c.selected_model = first.id.clone();
                    }
                }
                let efforts = c
                    .models
                    .iter()
                    .find(|m| m.id == c.selected_model)
                    .map(|m| m.efforts.clone())
                    .unwrap_or_default();
                c.selected_effort = choose_effort(&efforts, &c.selected_effort);
                emit_codex_catalog(c, tx);
                let resume = c.resume.take();
                let mut params = json!({
                    "cwd": c.proc_cwd(),
                    "sandbox": "workspace-write",
                    "approvalPolicy": "on-request"
                });
                if !c.selected_model.is_empty() {
                    params["model"] = json!(c.selected_model);
                }
                let method = if let Some(thread_id) = resume {
                    params["threadId"] = json!(thread_id);
                    params["excludeTurns"] = json!(true);
                    c.resume_attempted = true;
                    "thread/resume"
                } else {
                    "thread/start"
                };
                if let Err(e) = send_codex_request(c, method, params, Pending::CodexThread) {
                    let _ = tx.send(Event::Error(e));
                }
            }
        }
        (Live::Codex(c), Pending::CodexThread) => {
            let thread = result.get("thread").cloned().unwrap_or(Value::Null);
            let id = thread.get("id").and_then(|v| v.as_str()).unwrap_or("");
            if id.is_empty() {
                let _ = tx.send(Event::Error("Codex не вернул thread id".into()));
                return;
            }
            c.thread_id = Some(id.to_string());
            if let Some(m) = result.get("model").and_then(|v| v.as_str()) {
                c.selected_model = m.to_string();
            }
            if let Some(e) = result.get("reasoningEffort").and_then(|v| v.as_str()) {
                c.selected_effort = e.to_string();
            }
            let _ = tx.send(Event::SessionReady {
                native_id: id.to_string(),
            });
            emit_codex_catalog(c, tx);
            let _ = tx.send(Event::Status("Codex готов".into()));
        }
        (Live::Codex(c), Pending::CodexTurn) => {
            let turn = result.get("turn").cloned().unwrap_or(Value::Null);
            let id = turn.get("id").and_then(|v| v.as_str()).unwrap_or("");
            if id.is_empty() {
                let attempt = c.current_attempt.take().unwrap_or_default();
                c.busy = false;
                turn_failed(tx, &attempt, "Codex не вернул turn id");
                return;
            }
            c.turn_id = Some(id.to_string());
            c.busy = true;
            c.cancel_deadline = None;
            let attempt_id = c.current_attempt.clone().unwrap_or_default();
            let _ = tx.send(Event::TurnStarted {
                turn_id: id.to_string(),
                attempt_id,
            });
            if c.cancel_pending {
                c.cancel_pending = false;
                let params = json!({"threadId": c.thread_id.clone(), "turnId": id});
                if let Err(e) =
                    send_codex_request(c, "turn/interrupt", params, Pending::CodexInterrupt)
                {
                    let _ = tx.send(Event::Error(format!("turn/interrupt: {e}")));
                } else {
                    c.cancel_deadline = Some(Instant::now() + Duration::from_secs(10));
                }
            }
        }
        (Live::Codex(c), Pending::CodexInterrupt) => {
            let _ = tx.send(Event::Status(
                "Остановка запрошена; жду подтверждения".into(),
            ));
            c.cancel_deadline = Some(Instant::now() + Duration::from_secs(10));
        }
        (Live::Acp(a), Pending::AcpInit) => {
            let capabilities = result.get("agentCapabilities").cloned().unwrap_or(Value::Null);
            let _ = tx.send(Event::Capabilities {
                provider: a.provider.clone(),
                capabilities: json!({
                    "protocol": "acp-v1/stdio",
                    "agentInfo": result.get("agentInfo").cloned().unwrap_or(Value::Null),
                    "agentCapabilities": capabilities,
                    "adapter": {
                        "model_catalog": "session configOptions",
                        "streaming": "session/update agent_message_chunk",
                        "tool_lifecycle": "session/update tool_call/tool_call_update",
                        "permissions": "session/request_permission",
                        "resume": "session/resume",
                        "stop": "session/cancel",
                        "usage": "session/update usage_update when provided"
                    }
                }),
            });
            apply_grok_initialize_models(a, &result);
            let resume = a.resume.take();
            let (method, params) = if let Some(session_id) = resume {
                (
                    "session/resume",
                    json!({
                        "sessionId": session_id,
                        "cwd": a.proc_cwd(),
                        "mcpServers": []
                    }),
                )
            } else {
                (
                    "session/new",
                    json!({"cwd": a.proc_cwd(), "mcpServers": []}),
                )
            };
            let pending = if method == "session/new" {
                Pending::AcpNew
            } else {
                Pending::AcpResume
            };
            if let Err(e) = send_acp_request(a, method, params, pending) {
                let _ = tx.send(Event::Error(e));
            }
        }
        (Live::Acp(a), Pending::AcpNew | Pending::AcpResume) => {
            let session_id = result
                .get("sessionId")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .or_else(|| a.resume_id.clone());
            let Some(session_id) = session_id else {
                let _ = tx.send(Event::Error("ACP не вернул sessionId".into()));
                return;
            };
            a.session_id = Some(session_id.clone());
            a.resume_id = None;
            apply_acp_config(a, &result);
            let _ = tx.send(Event::SessionReady {
                native_id: session_id.to_string(),
            });
            emit_acp_catalog(a, tx);
            let _ = tx.send(Event::Status("ACP готов".into()));
        }
        (Live::Acp(a), Pending::AcpSetConfig) => {
            apply_acp_config(a, &result);
            let _ = tx.send(Event::Notice(format!(
                "параметры: {} / {}",
                a.actual_model, a.actual_effort
            )));
            emit_acp_catalog(a, tx);
            acp_send_next(a, tx);
        }
        (Live::Acp(a), Pending::AcpPrompt) => {
            confirm_acp_prompt(a, tx);
            let stop = result
                .get("stopReason")
                .and_then(|v| v.as_str())
                .unwrap_or("end_turn");
            a.busy = false;
            a.cancel_deadline = None;
            a.cancel_pending = false;
            a.current_assistant = None;
            a.current_thought = None;
            a.current_thought_text.clear();
            let attempt_id = a.current_attempt.take().unwrap_or_default();
            let status = match stop {
                "cancelled" => "cancelled",
                "refusal" => "refused",
                "max_tokens" => "max_tokens",
                _ => "completed",
            };
            let _ = tx.send(Event::TurnDone {
                attempt_id,
                status: status.into(),
                detail: stop.into(),
            });
        }
        _ => {}
    }
}

impl Codex {
    fn proc_cwd(&self) -> String {
        self.cwd.clone()
    }
}

impl Acp {
    fn proc_cwd(&self) -> String {
        self.cwd.clone()
    }
}

fn parse_codex_models_page(c: &mut Codex, result: &Value) {
    let Some(data) = result.get("data").and_then(|v| v.as_array()) else {
        return;
    };
    for m in data {
        let id = m
            .get("id")
            .or_else(|| m.get("model"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if id.is_empty() {
            continue;
        }
        let mut efforts = Vec::new();
        if let Some(list) = m.get("supportedReasoningEfforts").and_then(|v| v.as_array()) {
            for e in list {
                let rid = e.get("reasoningEffort").and_then(|v| v.as_str()).unwrap_or("");
                if rid.is_empty() {
                    continue;
                }
                efforts.push(Choice {
                    id: rid.to_string(),
                    label: rid.to_string(),
                    detail: e
                        .get("description")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                });
            }
        }
        let default_effort = m
            .get("defaultReasoningEffort")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let hidden = m.get("hidden").and_then(|v| v.as_bool()).unwrap_or(false);
        let label = format!(
            "{}{}",
            m.get("displayName").and_then(|v| v.as_str()).unwrap_or(id),
            if hidden { " · hidden" } else { "" }
        );
        let model = ModelChoice {
            id: id.to_string(),
            label,
            detail: m
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            efforts: efforts.clone(),
            default_effort: default_effort.clone(),
        };
        c.model_efforts.insert(id.to_string(), efforts);
        if let Some(existing) = c.models.iter_mut().find(|x| x.id == id) {
            *existing = model;
        } else {
            c.models.push(model);
        }
    }
}

fn emit_codex_catalog(c: &Codex, tx: &Sender<Event>) {
    let current = c
        .models
        .iter()
        .find(|m| m.id == c.selected_model)
        .or_else(|| c.models.first());
    let efforts = current.map(|m| m.efforts.clone()).unwrap_or_default();
    let current_model = current.map(|m| m.id.clone()).unwrap_or_default();
    let current_effort = choose_effort(&efforts, &c.selected_effort);
    let _ = tx.send(Event::Catalog {
        provider: "codex".into(),
        models: c.models.clone(),
        efforts,
        current_model,
        current_effort,
    });
}

fn parse_options(value: &Value) -> Vec<Choice> {
    let mut out = Vec::new();
    let Some(arr) = value.as_array() else {
        return out;
    };
    for o in arr {
        if let Some(children) = o.get("options").and_then(|v| v.as_array()) {
            let group = o.get("group").and_then(|v| v.as_str()).unwrap_or("");
            for child in children {
                let v = child
                    .get("value")
                    .map(value_to_string)
                    .unwrap_or_default();
                if v.is_empty() {
                    continue;
                }
                let name = child
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or(v.as_str())
                    .to_string();
                out.push(Choice {
                    id: v,
                    label: if group.is_empty() {
                        name
                    } else {
                        format!("{group} / {name}")
                    },
                    detail: child
                        .get("description")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                });
            }
        } else {
            let v = o.get("value").map(value_to_string).unwrap_or_default();
            if v.is_empty() {
                continue;
            }
            let name = o.get("name").and_then(|v| v.as_str()).unwrap_or(v.as_str()).to_string();
            out.push(Choice {
                id: v,
                label: name,
                detail: o
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
            });
        }
    }
    out
}

fn value_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn apply_grok_initialize_models(a: &mut Acp, result: &Value) {
    if a.provider != "grok" {
        return;
    }
    let Some(list) = result
        .get("_meta")
        .and_then(|m| m.get("modelState"))
        .and_then(|m| m.get("availableModels"))
        .and_then(|v| v.as_array())
    else {
        return;
    };
    let mut models = Vec::new();
    let mut efforts = Vec::new();
    for m in list {
        let id = m.get("modelId").and_then(|v| v.as_str()).unwrap_or("");
        if id.is_empty() {
            continue;
        }
        let meta = m.get("_meta").cloned().unwrap_or(Value::Null);
        let mut model_efforts = Vec::new();
        if let Some(arr) = meta.get("reasoningEfforts").and_then(|v| v.as_array()) {
            for e in arr {
                let eid = e.get("value").and_then(|v| v.as_str()).unwrap_or("");
                if eid.is_empty() {
                    continue;
                }
                model_efforts.push(Choice {
                    id: eid.to_string(),
                    label: e
                        .get("label")
                        .and_then(|v| v.as_str())
                        .unwrap_or(eid)
                        .to_string(),
                    detail: e
                        .get("description")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                });
            }
        }
        if efforts.is_empty() {
            efforts = model_efforts.clone();
        }
        let default_effort = meta
            .get("reasoningEffort")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        models.push(ModelChoice {
            id: id.to_string(),
            label: m.get("name").and_then(|v| v.as_str()).unwrap_or(id).to_string(),
            detail: m
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            efforts: model_efforts,
            default_effort,
        });
    }
    if !models.is_empty() {
        for m in &mut models {
            if m.efforts.is_empty() {
                m.efforts = efforts.clone();
            }
            if m.default_effort.is_empty() {
                m.default_effort = a.actual_effort.clone();
            }
        }
        if a.models.is_empty() {
            a.models = models;
            if let Some(current) = result
                .get("_meta")
                .and_then(|m| m.get("modelState"))
                .and_then(|m| m.get("currentModelId"))
                .and_then(|v| v.as_str())
            {
                a.actual_model = current.to_string();
                if a.selected_model.is_empty() {
                    a.selected_model = current.to_string();
                }
            }
            if a.efforts.is_empty() {
                a.efforts = efforts;
            }
        }
    }
}

fn apply_acp_config(a: &mut Acp, result: &Value) {
    let options = result
        .get("configOptions")
        .and_then(|v| v.as_array())
        .cloned()
        .or_else(|| {
            result
                .get("_meta")
                .and_then(|m| m.get("x.ai/sessionConfig"))
                .and_then(|v| v.get("options"))
                .and_then(|v| v.as_array())
                .cloned()
        });
    let Some(options) = options else {
        return;
    };
    let mut model_values: Vec<Choice> = Vec::new();
    let mut efforts = Vec::new();
    let mut current_model = None;
    let mut current_effort = None;
    for o in &options {
        let id = o.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let category = o.get("category").and_then(|v| v.as_str()).unwrap_or("");
        let current = o.get("currentValue").map(value_to_string);
        if id == "model" || category == "model" {
            model_values = parse_options(o.get("options").unwrap_or(&Value::Null));
            current_model = current.clone();
        }
        if id == "reasoning_effort" || category == "thought_level" {
            efforts = parse_options(o.get("options").unwrap_or(&Value::Null));
            current_effort = current.clone();
        }
    }
    if !model_values.is_empty() {
        let default_effort = current_effort.clone().unwrap_or_default();
        let models: Vec<ModelChoice> = model_values
            .into_iter()
            .map(|m| ModelChoice {
                id: m.id,
                label: m.label,
                detail: m.detail,
                efforts: efforts.clone(),
                default_effort: default_effort.clone(),
            })
            .collect();
        a.models = models;
        if let Some(current) = current_model.filter(|v| !v.is_empty()) {
            a.actual_model = current;
        }
        if a.selected_model.is_empty()
            || !a.models.iter().any(|m| m.id == a.selected_model)
        {
            if let Some(m) = a.models.first() {
                a.selected_model = m.id.clone();
            }
        }
    }
    if !efforts.is_empty() {
        a.efforts = efforts;
        if let Some(current) = current_effort.filter(|v| !v.is_empty()) {
            a.actual_effort = current;
        }
        let selected_ok = a.efforts.iter().any(|e| e.id == a.selected_effort);
        if a.selected_effort.is_empty() || !selected_ok {
            a.selected_effort = choose_effort(&a.efforts, &a.actual_effort);
        }
    }
}

fn emit_acp_catalog(a: &Acp, tx: &Sender<Event>) {
    let _ = tx.send(Event::Catalog {
        provider: a.provider.clone(),
        models: a.models.clone(),
        efforts: a.efforts.clone(),
        current_model: a.selected_model.clone(),
        current_effort: a.selected_effort.clone(),
    });
}

fn handle_notification(l: &mut Live, v: Value, tx: &Sender<Event>) {
    let method = v.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let params = v.get("params").cloned().unwrap_or(Value::Null);
    match l {
        Live::Codex(c) => handle_codex_notification(c, method, &params, tx),
        Live::Acp(a) => handle_acp_notification(a, method, &params, tx),
    }
}

fn codex_error_text(p: &Value) -> String {
    let message = p.pointer("/error/message").and_then(Value::as_str).unwrap_or("ошибка Codex");
    match p.pointer("/error/codexErrorInfo/responseStreamDisconnected/httpStatusCode").and_then(Value::as_u64) {
        Some(401) => format!("Codex: требуется авторизация в выбранном подключении (HTTP 401). {message}"),
        Some(403) => format!("Codex: доступ отклонён (HTTP 403). {message}"),
        _ => message.to_string(),
    }
}

fn handle_codex_notification(c: &mut Codex, method: &str, p: &Value, tx: &Sender<Event>) {
    if method.starts_with("item/") {
        let turn_id = p.get("turnId").and_then(|v| v.as_str()).unwrap_or("");
        if !turn_id.is_empty() && c.turn_id.as_deref() != Some(turn_id) {
            return;
        }
    }
    match method {
        "turn/started" => {
            c.busy = true;
            let id = p
                .get("turn")
                .and_then(|t| t.get("id"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if !id.is_empty() {
                c.turn_id = Some(id.to_string());
            }
            // The turn/start response is the acceptance point and emits
            // TurnStarted through the request/response path.
        }
        "turn/completed" => {
            let turn = p.get("turn").cloned().unwrap_or(Value::Null);
            let id = turn.get("id").and_then(|v| v.as_str()).unwrap_or("");
            if !id.is_empty() && c.turn_id.as_deref() != Some(id) {
                return;
            }
            let status = turn
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("completed")
                .to_string();
            let error = turn
                .get("error")
                .and_then(|e| e.get("message"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            c.busy = false;
            c.cancel_deadline = None;
            c.cancel_pending = false;
            c.turn_id = None;
            let attempt_id = c.current_attempt.take().unwrap_or_default();
            let _ = tx.send(Event::TurnDone {
                attempt_id,
                status,
                detail: error,
            });
        }
        "item/agentMessage/delta" => {
            let id = p.get("itemId").and_then(|v| v.as_str()).unwrap_or("");
            let delta = p.get("delta").and_then(|v| v.as_str()).unwrap_or("");
            if !id.is_empty() && !delta.is_empty() {
                let _ = tx.send(Event::AssistantDelta {
                    id: id.to_string(),
                    delta: delta.to_string(),
                });
            }
        }
        "item/started" => {
            let item = p.get("item").cloned().unwrap_or(Value::Null);
            let id = item.get("id").and_then(|v| v.as_str()).unwrap_or("");
            match item.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                "agentMessage" => {
                    let _ = tx.send(Event::AssistantStart { id: id.into() });
                }
                "reasoning" => {
                    let text = item
                        .get("summary")
                        .and_then(|v| v.as_array())
                        .map(|a| {
                            a.iter()
                                .filter_map(|v| v.as_str())
                                .collect::<Vec<_>>()
                                .join(" ")
                        })
                        .unwrap_or_default();
                    let _ = tx.send(Event::Tool {
                evidence: None,
                        id: id.into(),
                        title: "reasoning".into(),
                        detail: truncate(&text, 1200),
                        status: "running".into(),
                    });
                }
                "commandExecution" => {
                    let cmd = item.get("command").and_then(|v| v.as_str()).unwrap_or("");
                    let _ = tx.send(Event::Tool {
                evidence: None,
                        id: id.into(),
                        title: "command".into(),
                        detail: truncate(cmd, 1200),
                        status: "running".into(),
                    });
                }
                "fileChange" => {
                    let _ = tx.send(Event::Tool {
                evidence: None,
                        id: id.into(),
                        title: "file change".into(),
                        detail: "изменение файлов".into(),
                        status: "running".into(),
                    });
                }
                "mcpToolCall" => {
                    let server = item.get("server").and_then(|v| v.as_str()).unwrap_or("");
                    let tool = item.get("tool").and_then(|v| v.as_str()).unwrap_or("");
                    let _ = tx.send(Event::Tool {
                evidence: None,
                        id: id.into(),
                        title: format!("{server}/{tool}"),
                        detail: "MCP tool".into(),
                        status: "running".into(),
                    });
                }
                "userMessage" | "hookPrompt" => {}
                other if !other.is_empty() => {
                    let _ = tx.send(Event::Tool {
                evidence: None,
                        id: id.into(),
                        title: other.into(),
                        detail: truncate(&item.to_string(), 800),
                        status: "running".into(),
                    });
                }
                _ => {}
            }
        }
        "item/completed" => {
            let item = p.get("item").cloned().unwrap_or(Value::Null);
            let id = item.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let typ = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if typ == "agentMessage" {
                let text = item.get("text").and_then(|v| v.as_str()).unwrap_or("");
                let _ = tx.send(Event::AssistantDone {
                    id: id.into(),
                    text: text.into(),
                });
            } else if typ == "userMessage" || typ == "hookPrompt" {
                // The window already renders the submitted user message.
            } else if typ == "reasoning" {
                let summary = item
                    .get("summary")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str())
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .unwrap_or_default();
                let status = item
                    .get("status")
                    .and_then(|v| v.as_str())
                    .unwrap_or("done");
                let _ = tx.send(Event::Tool {
                evidence: None,
                    id: id.into(),
                    title: "reasoning".into(),
                    detail: if summary.is_empty() {
                        "reasoning завершён".into()
                    } else {
                        truncate(&summary, 2400)
                    },
                    status: status.into(),
                });
            } else if !typ.is_empty() {
                let detail = match typ {
                    "commandExecution" => {
                        let command = item
                            .get("command")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        let output = item
                            .get("aggregatedOutput")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        if output.is_empty() {
                            format!("$ {command}")
                        } else {
                            format!("$ {command}\n{output}")
                        }
                    }
                    "fileChange" => item
                        .get("changes")
                        .map(|v| v.to_string())
                        .unwrap_or_default(),
                    _ => item.to_string(),
                };
                let status = item
                    .get("status")
                    .and_then(|v| v.as_str())
                    .unwrap_or("done");
                let _ = tx.send(Event::Tool {
                evidence: codex_command_evidence(&item),
                    id: id.into(),
                    title: typ.into(),
                    detail: truncate(&detail, 1600),
                    status: status.into(),
                });
            }
        }
        "error" => {
            let message = codex_error_text(p);
            let retry = p.get("willRetry").and_then(|v| v.as_bool()).unwrap_or(false);
            let _ = tx.send(Event::Error(format!(
                "{message}{}",
                if retry { " (повтор)" } else { "" }
            )));
        }
        "thread/status/changed" => {
            let typ = p
                .get("status")
                .and_then(|s| s.get("type"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if typ == "active" {
                c.busy = true;
            }
        }
        "thread/tokenUsage/updated" => {
            let usage = p.get("tokenUsage").cloned().unwrap_or(Value::Null);
            let used = usage
                .get("total")
                .and_then(|t| t.get("totalTokens"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let size = usage
                .get("modelContextWindow")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            if used > 0 || size > 0 {
                let _ = tx.send(Event::Context { used, size });
            }
        }
        "serverRequest/resolved" => {
            // The permission card is closed by the response command; nothing else.
        }
        _ => {}
    }
}

fn handle_acp_notification(a: &mut Acp, method: &str, p: &Value, tx: &Sender<Event>) {
    if method == "session/update" {
        let update = p.get("update").cloned().unwrap_or(Value::Null);
        handle_acp_update(a, &update, tx);
    } else if method == "_x.ai/session_notification" {
        let update = p.get("update").cloned().unwrap_or(Value::Null);
        let kind = update
            .get("sessionUpdate")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if kind == "turn_completed" && a.busy && a.cancel_deadline.is_some() {
            // The explicit prompt response is authoritative; this only keeps
            // the cancel window from becoming a false unknown.
            a.cancel_deadline = Some(Instant::now() + Duration::from_secs(30));
        }
    } else if method == "_x.ai/models/update" {
        let mut fake = Value::Object(Default::default());
        fake["configOptions"] = json!([]);
        // Grok's update has availableModels but no configOptions; preserve the
        // current menu and let config_option_update drive changes.
        let _ = &mut fake;
        if let Some(arr) = p.get("availableModels").and_then(|v| v.as_array()) {
            let mut models = Vec::new();
            for m in arr {
                let id = m.get("modelId").and_then(|v| v.as_str()).unwrap_or("");
                if id.is_empty() {
                    continue;
                }
                models.push(ModelChoice {
                    id: id.into(),
                    label: m.get("name").and_then(|v| v.as_str()).unwrap_or(id).into(),
                    detail: m
                        .get("description")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .into(),
                    efforts: a.efforts.clone(),
                    default_effort: a.selected_effort.clone(),
                });
            }
            if !models.is_empty() {
                a.models = models;
                if !a.models.iter().any(|m| m.id == a.selected_model) {
                    a.selected_model = a
                        .models
                        .first()
                        .map(|m| m.id.clone())
                        .unwrap_or_default();
                }
                emit_acp_catalog(a, tx);
            }
        }
    }
}

fn handle_acp_update(a: &mut Acp, u: &Value, tx: &Sender<Event>) {
    let kind = u.get("sessionUpdate").and_then(|v| v.as_str()).unwrap_or("");
    match kind {
        "agent_message_chunk" => {
            let text = u
                .get("content")
                .and_then(|c| c.get("text"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if text.is_empty() {
                return;
            }
            let id = u
                .get("messageId")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .or_else(|| a.current_assistant.clone())
                .unwrap_or_else(|| {
                    a.assistant_counter += 1;
                    crate::model::new_id("acp-assistant")
                });
            if a.current_assistant.as_deref() != Some(id.as_str()) {
                a.current_assistant = Some(id.clone());
                a.current_thought = None;
                a.current_thought_text.clear();
                let _ = tx.send(Event::AssistantStart { id: id.clone() });
            }
            let _ = tx.send(Event::AssistantDelta {
                id,
                delta: text.to_string(),
            });
        }
        "agent_thought_chunk" => {
            let text = u
                .get("content")
                .and_then(|c| c.get("text"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if text.is_empty() {
                return;
            }
            let id = a
                .current_thought
                .clone()
                .unwrap_or_else(|| {
                    a.thought_counter += 1;
                    a.current_thought_text.clear();
                    crate::model::new_id("thought")
                });
            a.current_thought = Some(id.clone());
            a.current_thought_text.push_str(text);
            let _ = tx.send(Event::Tool {
                evidence: None,
                id,
                title: "thought".into(),
                detail: truncate(&a.current_thought_text, 2400),
                status: "running".into(),
            });
        }
        "tool_call" | "tool_call_update" => {
            a.current_thought = None;
            a.current_thought_text.clear();
            let call = u.get("toolCall").cloned().unwrap_or_else(|| u.clone());
            let id = call
                .get("toolCallId")
                .and_then(|v| v.as_str())
                .unwrap_or("tool");
            let title = call
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("tool")
                .to_string();
            let status = call
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("running");
            let detail = call
                .get("content")
                .map(|v| v.to_string())
                .or_else(|| call.get("rawInput").map(|v| v.to_string()))
                .unwrap_or_default();
            a.tool_titles.insert(id.to_string(), title.clone());
            let _ = tx.send(Event::Tool {
                evidence: None,
                id: id.into(),
                title,
                detail: truncate(&detail, 1600),
                status: status.into(),
            });
        }
        "config_option_update" => {
            apply_acp_config(a, u);
            emit_acp_catalog(a, tx);
        }
        "usage_update" => {
            let used = u.get("used").and_then(|v| v.as_u64()).unwrap_or(0);
            let size = u.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
            let _ = tx.send(Event::Context { used, size });
        }
        "session_info_update" => {
            let title = u
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if !title.is_empty() {
                let _ = tx.send(Event::Notice(format!("сессия: {title}")));
            }
        }
        "available_commands_update" | "current_mode_update" | "user_message_chunk" => {}
        "plan" => {
            let entries = u
                .get("entries")
                .map(|v| v.to_string())
                .unwrap_or_default();
            let _ = tx.send(Event::Tool {
                evidence: None,
                id: "plan".into(),
                title: "plan".into(),
                detail: truncate(&entries, 2000),
                status: "info".into(),
            });
        }
        "" => {}
        other => {
            let _ = tx.send(Event::Tool {
                evidence: None,
                id: format!("event-{other}"),
                title: other.into(),
                detail: truncate(&u.to_string(), 1200),
                status: "info".into(),
            });
        }
    }
}

fn handle_server_request(l: &mut Live, v: Value, tx: &Sender<Event>) {
    let id = v.get("id").cloned().unwrap_or(Value::Null);
    let method = v
        .get("method")
        .and_then(|m| m.as_str())
        .unwrap_or("")
        .to_string();
    let params = v.get("params").cloned().unwrap_or(Value::Null);
    match l {
        Live::Codex(c) => {
            match method.as_str() {
                "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                    let title = if method.contains("command") {
                        "Разрешение на команду"
                    } else {
                        "Разрешение на изменение файлов"
                    };
                    let detail = serde_json::to_string_pretty(&params).unwrap_or_else(|_| method.clone());
                    let options = vec![
                        PermissionOption { id: "accept".into(), label: "Разрешить".into(), kind: "allow_once".into() },
                        PermissionOption { id: "acceptForSession".into(), label: "Разрешить на сессию".into(), kind: "allow_always".into() },
                        PermissionOption { id: "decline".into(), label: "Отклонить".into(), kind: "reject_once".into() },
                        PermissionOption { id: "cancel".into(), label: "Остановить ход".into(), kind: "reject_once".into() },
                    ];
                    let key = id.to_string();
                    c.permissions.insert(
                        key.clone(),
                        PermissionEntry {
                            id: id.clone(),
                            kind: PermissionKind::CodexCommand,
                            method: method.clone(),
                        },
                    );
                    let _ = tx.send(Event::Permission(PermissionRequest {
                        id: key,
                        title: title.into(),
                        detail,
                        options,
                    }));
                }
                "item/permissions/requestApproval" => {
                    let detail = params
                        .get("reason")
                        .and_then(|v| v.as_str())
                        .unwrap_or("запрос дополнительных прав")
                        .to_string();
                    let options = vec![
                        PermissionOption { id: "grant".into(), label: "Разрешить запрошенное".into(), kind: "allow_once".into() },
                        PermissionOption { id: "deny".into(), label: "Отклонить".into(), kind: "reject_once".into() },
                    ];
                    let key = id.to_string();
                    c.permissions.insert(
                        key.clone(),
                        PermissionEntry {
                            id: id.clone(),
                            kind: PermissionKind::CodexPermission { params: params.clone() },
                            method: method.clone(),
                        },
                    );
                    let _ = tx.send(Event::Permission(PermissionRequest {
                        id: key,
                        title: "Дополнительные права".into(),
                        detail: truncate(&detail, 1200),
                        options,
                    }));
                }
                _ => {
                    let _ = tx.send(Event::Notice(format!(
                        "необработанный запрос Codex: {method}"
                    )));
                    let _ = c.proc.write(&codex_message(json!({
                        "id": id,
                        "error": {"code": -32601, "message": format!("unsupported: {method}")}
                    })));
                }
            }
        }
        Live::Acp(a) => {
            if method == "session/request_permission" {
                let call = params.get("toolCall").cloned().unwrap_or(Value::Null);
                let title = call
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Запрос разрешения")
                    .to_string();
                let detail = serde_json::to_string_pretty(&call).unwrap_or_else(|_| "неизвестная операция".into());
                let mut options = Vec::new();
                if let Some(list) = params.get("options").and_then(|v| v.as_array()) {
                    for o in list {
                        let oid = o.get("optionId").and_then(|v| v.as_str()).unwrap_or("");
                        if oid.is_empty() {
                            continue;
                        }
                        options.push(PermissionOption {
                            id: oid.to_string(),
                            kind: o.get("kind").and_then(Value::as_str).unwrap_or("").into(),
                            label: o
                                .get("name")
                                .and_then(|v| v.as_str())
                                .unwrap_or(oid)
                                .to_string(),
                        });
                    }
                }
                if options.is_empty() {
                    options.push(PermissionOption {
                        id: "cancelled".into(),
                        label: "Отменить".into(),
                        kind: "reject_once".into(),
                    });
                }
                let key = id.to_string();
                a.permissions.insert(
                    key.clone(),
                    PermissionEntry {
                        id: id.clone(),
                        kind: PermissionKind::Acp,
                        method: method.clone(),
                    },
                );
                let _ = tx.send(Event::Permission(PermissionRequest {
                    id: key,
                    title,
                    detail,
                    options,
                }));
            } else {
                let _ = tx.send(Event::Notice(format!(
                    "необработанный запрос ACP: {method}"
                )));
                let _ = a.proc.write(&acp_message(json!({
                    "id": id,
                    "error": {"code": -32601, "message": format!("unsupported: {method}")}
                })));
            }
        }
    }
}

fn respond_codex_permission(c: &mut Codex, key: &str, option: &str, tx: &Sender<Event>) {
    let Some(entry) = c.permissions.remove(key) else {
        let _ = tx.send(Event::Error("запрос разрешения уже неактуален".into()));
        return;
    };
    let result = match entry.kind {
        PermissionKind::CodexCommand => json!({"decision": option}),
        PermissionKind::CodexPermission { params } => {
            if option == "grant" {
                json!({"permissions": params.get("permissions").cloned().unwrap_or(json!({})), "scope": "turn"})
            } else {
                json!({"permissions": {}, "scope": "turn"})
            }
        }
        PermissionKind::Acp => json!({}),
    };
    let msg = codex_message(json!({"id": entry.id, "result": result}));
    if let Err(e) = c.proc.write(&msg) {
        let _ = tx.send(Event::Error(format!("ответ на разрешение: {e}")));
    } else {
        let _ = tx.send(Event::PermissionResolved { id: key.into() });
        let _ = tx.send(Event::Notice(format!(
            "разрешение: {} ({})",
            option, entry.method
        )));
    }
}

fn respond_acp_permission(a: &mut Acp, key: &str, option: &str, tx: &Sender<Event>) {
    let Some(entry) = a.permissions.remove(key) else {
        let _ = tx.send(Event::Error("запрос разрешения уже неактуален".into()));
        return;
    };
    let result = if option == "cancelled" {
        json!({"outcome": {"outcome": "cancelled"}})
    } else {
        json!({"outcome": {"outcome": "selected", "optionId": option}})
    };
    let msg = acp_message(json!({"id": entry.id, "result": result}));
    if let Err(e) = a.proc.write(&msg) {
        let _ = tx.send(Event::Error(format!("ответ на разрешение: {e}")));
    } else {
        let _ = tx.send(Event::PermissionResolved { id: key.into() });
        let _ = tx.send(Event::Notice(format!("разрешение: {option}")));
    }
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_explicit_native_home_wins_without_changing_other_providers() {
        let args = vec!["fractal".into(), "--codex-home".into(), "Q:/native-profile".into()];
        for provider in ["codex", "grok", "dsh"] {
            let mut command = ProcessCommand::new("not-started");
            command.env("CODEX_HOME", "parent-profile");
            configure_codex_home(&mut command, provider, &args, Some("configured-profile".into()));
            let home = command.get_envs().find(|(key, _)| *key == "CODEX_HOME")
                .and_then(|(_, value)| value).unwrap();
            assert_eq!(home, if provider == "codex" { "Q:/native-profile" } else { "parent-profile" });
        }
    }

    #[test]
    fn codex_native_home_env_is_optional_and_does_not_erase_inheritance() {
        let mut command = ProcessCommand::new("not-started");
        configure_codex_home(&mut command, "codex", &[], Some("configured-profile".into()));
        assert_eq!(command.get_envs().find(|(key, _)| *key == "CODEX_HOME")
            .and_then(|(_, value)| value).unwrap(), "configured-profile");
        let mut command = ProcessCommand::new("not-started");
        configure_codex_home(&mut command, "codex", &[], None);
        assert!(command.get_envs().next().is_none());
    }

    #[test]
    fn codex_auth_error_explains_status_without_exposing_additional_details() {
        let params = json!({"error": {"message": "Reconnecting... 2/5",
            "codexErrorInfo": {"responseStreamDisconnected": {"httpStatusCode": 401}},
            "additionalDetails": "private diagnostic must not enter UI"}, "willRetry": true});
        let text = codex_error_text(&params);
        assert!(text.contains("HTTP 401"));
        assert!(!text.contains("private diagnostic"));
        assert_eq!(codex_error_text(&json!({"error":{"message":"network is unavailable"}})), "network is unavailable");
    }

    #[test]
    fn closed_backend_does_not_claim_to_have_accepted_a_prompt() {
        let (tx, _rx) = mpsc::channel();
        let backend = Backend::spawn(std::env::temp_dir(), tx);
        backend.shutdown();
        assert!(!backend.send(Command::Prompt {
            attempt_id: "closed-probe".into(), text: "not sent".into(),
            model: String::new(), effort: String::new(),
        }));
    }

    #[test]
    fn completed_command_with_nonzero_exit_is_failed_evidence() {
        let item = serde_json::json!({"type":"commandExecution","status":"completed",
            "command":"check fixture","exitCode":7,"aggregatedOutput":"fixture failed"});
        let evidence = codex_command_evidence(&item).unwrap();
        assert!(!evidence.success);
        assert_eq!(evidence.exit_code, Some(7));
        assert_eq!(evidence.command, "check fixture");
        assert_eq!(evidence.output, "fixture failed");
    }

    #[test]
    fn lifecycle_or_reasoning_does_not_manufacture_a_tool_outcome() {
        assert!(codex_command_evidence(&serde_json::json!({"type":"commandExecution",
            "status":"completed","command":"check fixture"})).is_none());
        assert!(codex_command_evidence(&serde_json::json!({"type":"reasoning",
            "status":"completed","exitCode":0,"command":"a claim"})).is_none());
    }

    #[test]
    fn codex_model_page_preserves_all_supported_efforts() {
        let mut c = Codex {
            proc: unreachable_proc(),
            cwd: ".".into(),
            next_id: 1,
            pending: HashMap::new(),
            thread_id: None,
            turn_id: None,
            current_attempt: None,
            busy: false,
            cancel_pending: false,
            cancel_deadline: None,
            selected_model: "m1".into(),
            selected_effort: "high".into(),
            resume: None,
            resume_attempted: false,
            resume_fallback_done: false,
            models: Vec::new(),
            model_efforts: HashMap::new(),
            permissions: HashMap::new(),
        };
        parse_codex_models_page(
            &mut c,
            &json!({"data":[{"id":"m1","displayName":"Model 1","defaultReasoningEffort":"low","supportedReasoningEfforts":[{"reasoningEffort":"low"},{"reasoningEffort":"high"}]}]}),
        );
        let m = &c.models[0];
        assert_eq!(m.efforts.len(), 2);
        assert_eq!(m.default_effort, "low");
    }

    fn test_acp() -> Acp {
        Acp {
            proc: unreachable_proc(),
            provider: "dsh".into(),
            cwd: ".".into(),
            next_id: 1,
            pending: HashMap::new(),
            session_id: Some("s".into()),
            current_attempt: None,
            busy: false,
            cancel_pending: false,
            cancel_deadline: None,
            selected_model: String::new(),
            selected_effort: String::new(),
            actual_model: String::new(),
            actual_effort: String::new(),
            resume: None,
            resume_id: None,
            models: Vec::new(),
            efforts: Vec::new(),
            model_config_id: "model".into(),
            effort_config_id: "reasoning_effort".into(),
            pending_prompt: None,
            pending_configs: VecDeque::new(),
            permissions: HashMap::new(),
            assistant_counter: 0,
            current_assistant: None,
            thought_counter: 0,
            current_thought: None,
            current_thought_text: String::new(),
            tool_titles: HashMap::new(),
        }
    }

    #[test]
    fn acp_config_flattens_groups_and_keeps_opaque_values() {
        let mut a = test_acp();
        apply_acp_config(
            &mut a,
            &json!({"configOptions":[
                {"id":"model","category":"model","currentValue":"g1","options":[
                    {"group":"G","name":"G","options":[{"value":"g1","name":"one"},{"value":"g2","name":"two"}]}
                ]},
                {"id":"reasoning_effort","category":"thought_level","currentValue":"high","options":[
                    {"value":"low","name":"Low"},{"value":"high","name":"High"}
                ]}
            ]}),
        );
        assert_eq!(a.models.len(), 2);
        assert_eq!(a.models[0].id, "g1");
        assert_eq!(a.models[0].label, "G / one");
        assert_eq!(a.models[0].efforts.len(), 2);
        assert_eq!(a.selected_effort, "high");
    }

    #[test]
    fn acp_permission_preserves_opaque_choice_kind_and_full_operation() {
        let mut live = Live::Acp(test_acp());
        let (tx, rx) = mpsc::channel();
        handle_server_request(&mut live, json!({"id":71,"method":"session/request_permission","params":{
            "sessionId":"s","toolCall":{"toolCallId":"t","title":"Read","kind":"read",
                "rawInput":{"path":"C:/scoped/probe.txt"}},
            "options":[{"optionId":"opaque-yes","name":"This time","kind":"allow_once"},
                {"optionId":"opaque-no","name":"Skip","kind":"reject_once"}]
        }}), &tx);
        let Event::Permission(permission) = rx.recv().unwrap() else { panic!("missing permission") };
        assert_eq!(permission.options[0].id, "opaque-yes");
        assert_eq!(permission.options[0].kind, "allow_once");
        assert_eq!(permission.options[1].kind, "reject_once");
        assert!(permission.detail.contains("C:/scoped/probe.txt"));
    }

    #[test]
    fn acp_stop_during_configuration_never_dispatches_the_queued_prompt() {
        let mut a = test_acp();
        a.current_attempt = Some("attempt".into());
        a.pending_prompt = Some("must not run".into());
        a.pending_configs.push_back(("model".into(), "later".into()));
        let mut live = Live::Acp(a);
        let (tx, rx) = mpsc::channel();
        handle_command(&mut live, Command::Cancel { attempt_id: "attempt".into() }, &tx);
        assert!(matches!(rx.recv().unwrap(), Event::TurnDone { status, .. } if status == "cancelled"));
        let Live::Acp(a) = &mut live else { unreachable!() };
        assert!(a.current_attempt.is_none() && a.pending_prompt.is_none() && a.pending_configs.is_empty());
        acp_send_next(a, &tx);
        assert!(rx.try_recv().is_err());
    }

    fn unreachable_proc() -> Proc {
        // Tests never touch the child; use a real harmless process as a holder.
        #[cfg(windows)]
        {
            let mut c = ProcessCommand::new("cmd.exe");
            c.creation_flags(CREATE_NO_WINDOW);
            c.args(["/c", "exit", "0"]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
            let mut child = c.spawn().unwrap();
            let stdin = child.stdin.take().unwrap();
            Proc { epoch: 0, child, stdin, pid: 0, closed: false }
        }
        #[cfg(not(windows))]
        {
            let mut child = ProcessCommand::new("true").stdin(Stdio::piped()).spawn().unwrap();
            let stdin = child.stdin.take().unwrap();
            Proc { epoch: 0, child, stdin, pid: 0, closed: false }
        }
    }
}
