//! Ordinary Grok Build 1.0.98 print mode, one owned process per prompt.
//! The CLI owns authentication and session storage.

use super::{
    Command, E1Fence, Event, InputIdentity, Proc, ProcessCommand, Wire, nested_problem,
    same_dir, spawn_command, truncate, turn_failed, WriteReceipt,
};
use crate::queue::Sender;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::sync::mpsc::SyncSender;
use std::time::Duration;
use uuid::Uuid;

pub(crate) const MODE: &str = "plan";
pub(crate) const PROFILE: &str = "headless-plan";
pub(crate) const MODE_DETAIL: &str =
    "Режим Grok CLI plan. Правки ограничены файлом плана по правилам Grok. Запросы на повышение прав отклоняются.";

fn check_executable(program: &str) -> Result<(), String> {
    let path = Path::new(program);
    if path.is_absolute()
        && path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        && path.is_file()
    {
        Ok(())
    } else {
        Err("Grok CLI не найден. Нужен grok.exe в PATH или абсолютный путь в FRACTAL_GROK_EXE.".into())
    }
}

pub(super) fn check_binding(program: &str, resume: Option<&str>) -> Result<(), String> {
    check_executable(program)?;
    if resume.is_some_and(|id| native_uuid(id).is_none()) {
        return Err("Grok CLI: для продолжения нужен точный UUID сохранённой сессии.".into());
    }
    Ok(())
}

fn native_uuid(value: &str) -> Option<Uuid> {
    // Only the canonical UUID syntax takes Grok's exact ID route.
    let id = Uuid::try_parse(value).ok()?;
    (!id.is_nil() && id.to_string().eq_ignore_ascii_case(value)).then_some(id)
}

pub(super) struct Grok {
    pub(super) epoch: u64,
    pub(super) proc: Option<Proc>,
    pub(super) dropped: Arc<AtomicU64>,
    cwd: String,
    program: String,
    session: Option<String>,
    turn: Option<Turn>,
    pending_input: Option<WriteReceipt>,
    turns: u64,
    stdout: Sender<Wire>,
    stderr: SyncSender<Wire>,
}

struct Turn {
    attempt: String,
    address: String,
    text: String,
    text_truncated: bool,
    tools: BTreeMap<String, Tool>,
    terminal: Option<Terminal>,
}

#[derive(Default)]
struct Tool {
    title: String,
    status: &'static str,
}

enum Terminal {
    End { status: &'static str, detail: &'static str, request_id: Option<String> },
    Error(CliError),
}

#[derive(Clone, Copy)]
enum CliError {
    Login,
    MissingSession,
    InvalidModel,
    Other,
}

impl CliError {
    fn classify(message: &str) -> Self {
        // Native errors may carry arbitrary provider or account data. Only
        // these recognized causes are projected back into the tab.
        let line = message.lines().next().unwrap_or("").trim().to_ascii_lowercase();
        if line.starts_with("not signed in")
            || line.starts_with("authentication required")
            || line.starts_with("invalid api key")
        {
            Self::Login
        } else if line.starts_with("no session found with id:") {
            Self::MissingSession
        } else if line.starts_with("unknown model") || line.starts_with("invalid model") {
            Self::InvalidModel
        } else {
            Self::Other
        }
    }

    fn detail(self) -> &'static str {
        match self {
            Self::Login => "Grok CLI требует входа. Выполните grok login --device-code.",
            Self::MissingSession => "Grok CLI не нашёл сессию по сохранённому UUID.",
            Self::InvalidModel => "Grok CLI отклонил запрошенную модель.",
            Self::Other => "Grok CLI сообщил об ошибке. Доставка хода не подтверждена.",
        }
    }
}

impl Grok {
    pub(super) fn bind(
        program: String,
        cwd: &str,
        resume: Option<String>,
        epoch: u64,
        stdout: Sender<Wire>,
        stderr: SyncSender<Wire>,
        dropped: Arc<AtomicU64>,
        tx: &Sender<Event>,
    ) -> Result<Self, String> {
        check_binding(&program, resume.as_deref())?;
        let _ = tx.send(Event::Binding { executable: program.clone(), profile: PROFILE.into() });
        let _ = tx.send(Event::Status("Grok CLI готов принять ход в режиме plan.".into()));
        Ok(Self {
            epoch,
            proc: None,
            dropped,
            cwd: cwd.into(),
            program,
            session: resume,
            turn: None,
            pending_input: None,
            turns: 0,
            stdout,
            stderr,
        })
    }

    pub(super) fn active(&self) -> bool {
        self.turn.is_some() || self.proc.is_some()
    }

    pub(super) fn handle(
        &mut self,
        command: Command,
        input: Option<(&E1Fence, &InputIdentity)>,
        tx: &Sender<Event>,
    ) {
        match command {
            Command::Prompt { attempt_id, text, model, effort, expected_mode } => {
                if self.turn.is_some() || self.proc.is_some() {
                    turn_failed(tx, &attempt_id, "Grok CLI: предыдущий процесс ещё занят.");
                    return;
                }
                if !expected_mode.is_empty() && expected_mode != MODE {
                    turn_failed(tx, &attempt_id, "Grok CLI: поддерживается только режим plan.");
                    return;
                }
                let gate = input.map(|(fence, _)| fence.gate());
                let _guard = gate.as_ref().map(|gate| gate.lock().unwrap());
                if let Some((fence, identity)) = input {
                    let error = fence.check_input(identity).err().or_else(|| {
                        (self.session.as_deref().unwrap_or("") != identity.thread_id)
                            .then(|| "Адрес Grok CLI изменился после допуска хода.".into())
                    });
                    if let Some(reason) = error {
                        turn_failed(tx, &attempt_id, reason);
                        return;
                    }
                }
                self.prompt(attempt_id, text, &model, &effort, tx);
            }
            Command::Cancel { attempt_id } if self.turn.as_ref().is_some_and(|t| t.attempt == attempt_id) => {
                if self.retire() {
                    let status = if self.pending_input.is_some() { "unknown" } else { "cancelled" };
                    self.finish(status, "Процесс Grok CLI остановлен.", tx);
                } else {
                    self.fail_unknown("Остановка процесса Grok CLI не подтверждена.", tx);
                }
            }
            Command::SetMode { .. } => {
                let _ = tx.send(Event::Error("Grok CLI: поддерживается только режим plan.".into()));
            }
            _ => {}
        }
    }

    fn prompt(&mut self, attempt: String, text: String, model: &str, effort: &str, tx: &Sender<Event>) {
        if let Err(error) = check_executable(&self.program) {
            turn_failed(tx, &attempt, error);
            return;
        }
        if text.len() > crate::attachments::NATIVE_STDIN_FRAME_BYTES {
            turn_failed(tx, &attempt, "Ввод превышает лимит stdin Grok CLI.");
            return;
        }
        let address = self.session.clone().unwrap_or_else(|| Uuid::new_v4().to_string());
        let mut cmd = ProcessCommand::new(&self.program);
        cmd.current_dir(&self.cwd)
            .args(["--permission-mode", MODE, "--output-format", "streaming-json"])
            .args(["--no-subagents", "--no-memory", "--no-auto-update", "--verbatim"])
            .env("GROK_WORKFLOWS", "0")
            .env("GROK_MAX_RETRIES", "0");
        if !model.is_empty() {
            cmd.arg(format!("--model={model}"));
        }
        if !effort.is_empty() {
            cmd.arg(format!("--reasoning-effort={effort}"));
        }
        let flag = if self.session.is_some() { "--resume" } else { "--session-id" };
        cmd.arg(flag).arg(&address).arg("-p");
        self.turns += 1;
        let epoch = (self.epoch << 32) | self.turns;
        let mut proc = match spawn_command(
            cmd, "grok", &self.cwd, epoch, Path::new(&self.cwd), &self.stdout, &self.stderr, &self.dropped,
        ) {
            Ok(proc) => proc,
            Err(error) => {
                turn_failed(tx, &attempt, format!("Не удалось запустить Grok CLI: {error}"));
                return;
            }
        };
        let written = proc.stdin.begin_write(text.into_bytes());
        proc.stdin.close();
        self.proc = Some(proc);
        self.turn = Some(Turn {
            attempt: attempt.clone(), address, text: String::new(), text_truncated: false,
            tools: BTreeMap::new(), terminal: None,
        });
        match written {
            Ok(receipt) => self.pending_input = Some(receipt),
            Err(_) => self.fail_unknown("Запись в stdin Grok CLI не подтверждена.", tx),
        }
    }

    pub(super) fn poll_input(&mut self, tx: &Sender<Event>, timeout: Duration) {
        let Some(result) = self.pending_input.as_ref().and_then(|input| input.poll(timeout)) else { return };
        self.pending_input = None;
        match (result, &self.turn) {
            (Ok(()), Some(turn)) => { let _ = tx.send(Event::TaskWritten { attempt_id: turn.attempt.clone() }); }
            (Err(_), _) => self.fail_unknown("Запись в stdin Grok CLI не подтверждена.", tx),
            _ => {}
        }
    }

    pub(super) fn on_json(&mut self, value: Value, tx: &Sender<Event>) {
        let Some(turn) = self.turn.as_mut() else { return };
        if turn.terminal.is_some() {
            self.fail_unknown("Grok CLI прислал данные после итогового события.", tx);
            return;
        }
        match value.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(text) = value.get("data").and_then(Value::as_str) {
                    let budget = 256 * 1024 - turn.text.len();
                    let end = text.floor_char_boundary(text.len().min(budget));
                    turn.text.push_str(&text[..end]);
                    turn.text_truncated |= end < text.len();
                }
            }
            Some("tool_call" | "tool_call_update") => {
                if !turn.observe_tool(&value) {
                    self.fail_unknown("Grok CLI прислал неполные данные об инструменте.", tx);
                }
            }
            Some("error") => {
                let message = value.get("message").and_then(Value::as_str).unwrap_or("");
                turn.terminal = Some(Terminal::Error(CliError::classify(message)));
            }
            Some("end") => {
                let address_matches = value.get("sessionId").and_then(Value::as_str).and_then(native_uuid)
                    == native_uuid(&turn.address);
                let cwd_matches = value.get("cwd").and_then(Value::as_str)
                    .is_some_and(|cwd| same_dir(cwd, &self.cwd));
                if !address_matches || !cwd_matches {
                    self.fail_unknown("UUID или рабочая папка в итоге Grok CLI не совпали с адресом хода.", tx);
                    return;
                }
                let (status, detail) = match value.get("stopReason").and_then(Value::as_str) {
                    Some("end_turn") if value.get("error").is_none_or(Value::is_null) => ("completed", ""),
                    Some("cancelled") => ("cancelled", ""),
                    Some("refusal") => ("refused", "Grok отказался отвечать."),
                    Some("max_tokens") => ("max_tokens", "Grok достиг лимита вывода."),
                    Some("max_turn_requests" | "hook_blocked" | "hook_stopped") =>
                        ("failed", "Grok CLI остановился на хуке или лимите запросов."),
                    _ => ("unknown", "Grok CLI сообщил неизвестную причину завершения."),
                };
                let request_id = value.get("requestId").and_then(Value::as_str)
                    .filter(|id| !id.trim().is_empty() && id.len() <= 160)
                    .map(str::to_owned);
                turn.terminal = Some(Terminal::End { status, detail, request_id });
            }
            Some(_) => {}
            None => self.fail_unknown("Нераспознанная запись в потоке Grok CLI.", tx),
        }
    }

    pub(super) fn retire(&mut self) -> bool {
        if self.proc.as_mut().is_some_and(|proc| !proc.retire()) {
            return false;
        }
        self.proc = None;
        true
    }

    pub(super) fn on_exit(&mut self, exit: Option<i32>, tx: &Sender<Event>) {
        if self.turn.is_none() {
            self.retire();
            return;
        }
        if self.pending_input.is_some() { self.fail_unknown("Grok CLI завершился до подтверждения передачи задачи.", tx); return; }
        if !self.retire() {
            self.fail_unknown("Завершение процесса Grok CLI не подтверждено.", tx);
            return;
        }
        let turn = self.turn.as_mut().unwrap();
        match (turn.terminal.take(), exit) {
            (Some(Terminal::End { status, detail, request_id }), Some(code))
                if code == 0 || matches!(status, "failed" | "cancelled") =>
            {
                if status == "unknown" {
                    self.fail_unknown(detail, tx);
                    return;
                }
                let mut turn = self.turn.take().unwrap();
                self.session = Some(turn.address.clone());
                let _ = tx.send(Event::SessionReady { native_id: turn.address.clone() });
                let tool_problem = turn.publish(tx);
                if tool_problem {
                    let _ = tx.send(Event::Error(
                        "Grok CLI вернул ответ, но один или несколько вызовов инструментов завершились с ошибкой или без подтверждения.".into(),
                    ));
                }
                if !detail.is_empty() {
                    let _ = tx.send(Event::Error(detail.into()));
                }
                let status = if tool_problem && status == "completed" { "failed" } else { status };
                let _ = tx.send(Event::NativeTerminal {
                    attempt_id: turn.attempt, status: status.into(), native_turn_id: request_id,
                });
            }
            (Some(Terminal::Error(error)), Some(code)) if code != 0 && !matches!(error, CliError::Other) => {
                self.finish("failed", error.detail(), tx);
            }
            (Some(Terminal::Error(error)), _) => self.fail_unknown(error.detail(), tx),
            (_, _) => {
                let detail = match exit {
                    Some(code) => format!("Grok CLI завершился с кодом {code} без подтверждённого итога."),
                    None => "Код выхода Grok CLI не подтверждён.".into(),
                };
                self.fail_unknown(&detail, tx);
            }
        }
    }

    pub(super) fn fail_unknown(&mut self, detail: &str, tx: &Sender<Event>) {
        self.retire();
        self.finish("unknown", &format!("{detail} Автоматического повтора не будет."), tx);
    }

    fn finish(&mut self, status: &str, detail: &str, tx: &Sender<Event>) {
        self.pending_input = None;
        if let Some(turn) = self.turn.take() {
            let _ = tx.send(Event::TurnDone { attempt_id: turn.attempt, status: status.into(), detail: detail.into() });
        }
    }
}

impl Turn {
    fn observe_tool(&mut self, value: &Value) -> bool {
        let Some(id) = value.get("toolCallId").and_then(Value::as_str)
            .filter(|id| !id.is_empty() && id.len() <= 256) else { return false };
        if self.tools.len() >= 256 && !self.tools.contains_key(id) {
            return false;
        }
        let tool = self.tools.entry(id.to_owned()).or_default();
        if let Some(name) = value.get("toolName").and_then(Value::as_str) {
            tool.title = truncate(name, 128);
        }
        let problem = ["rawOutput", "content"].iter().filter_map(|key| value.get(key))
            .any(|out| nested_problem(out) || out.get("error").is_some_and(|error| !error.is_null()));
        // A later generic "completed" update must not erase a reported error.
        if tool.status != "failed" {
            tool.status = match value.get("status").and_then(Value::as_str) {
                _ if problem => "failed",
                Some("completed") => "completed",
                Some("failed" | "denied" | "cancelled" | "rejected") => "failed",
                Some("pending" | "in_progress") => "unknown",
                Some(_) => "unknown",
                None if tool.status.is_empty() => "unknown",
                None => tool.status,
            };
        }
        true
    }

    fn publish(&mut self, tx: &Sender<Event>) -> bool {
        // The stream only provides the exact session ID at the end. Project
        // the accumulated output only after that address has been verified.
        let mut problem = false;
        for (id, tool) in std::mem::take(&mut self.tools) {
            problem |= tool.status != "completed";
            let _ = tx.send(Event::Tool {
                id: format!("{}-{id}", self.attempt),
                title: if tool.title.is_empty() { "Grok CLI".into() } else { tool.title },
                detail: String::new(),
                status: tool.status.into(),
                evidence: None,
            });
        }
        if self.text_truncated {
            self.text.push_str("\n[Ответ Grok CLI сокращён]");
        }
        if !self.text.is_empty() {
            let _ = tx.send(Event::AssistantStart { id: self.attempt.clone() });
            let _ = tx.send(Event::AssistantDone { id: self.attempt.clone(), text: std::mem::take(&mut self.text) });
        }
        problem
    }
}
