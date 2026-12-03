#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]

#[path = "../ui/session-tabs.rs"]
mod session_tabs;
mod desk;
mod reader;
mod release_diagnostics;
#[cfg(test)]
mod ux_tests;

use fractal_execution::backend::{PermissionOption, PermissionRequest};
use fractal_execution::client::ensure_host;
use fractal_execution::viewer::Viewer;
use fractal_execution::model::{
    new_id, now_ms, AppState, ChatMessage, ModelChoice, SentTurn, WorkRecord,
};
use fractal_execution::protocol::{
    CommandEnvelope, PermissionView, Snapshot,
    OP_CHAT_CONFIG, OP_CHAT_PERMISSION, OP_CHAT_SEND, OP_CHAT_STOP, OP_MEMORY_RULE,
    OP_MEMORY_STATE, OP_PROJECT_ENSURE, OP_SESSION_CLOSE, OP_SESSION_CREATE, OP_SESSION_INSPECT,
    OP_SESSION_SELECT, OP_SESSION_SWITCH_PROVIDER, OP_TERMINAL_LEASE, OP_WORK_REVOKE, OP_WORK_START, PROTOCOL,
};
use serde_json::Value;
use slint::{ComponentHandle, Model, ModelRc, VecModel};

const OP_TERMINAL_OPEN: &str = "terminal.open";
const OP_TERMINAL_ATTACH: &str = "terminal.attach";
const OP_TERMINAL_SNAPSHOT: &str = "terminal.snapshot";
const OP_TERMINAL_RESIZE: &str = "terminal.resize";
const OP_TERMINAL_WRITE: &str = "terminal.write";
const OP_TERMINAL_CLOSE: &str = "terminal.close";
const OP_TERMINAL_BACKGROUND: &str = "terminal.background";
const OP_TERMINAL_TERMINATE: &str = "terminal.terminate";
const OP_WINDOW_CLOSE: &str = "window.close";
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::{Duration, Instant};

slint::include_modules!();
// grokbot: approved static r4 window drawn over the bridge facade.
mod r4;
// Root-owned native Windows file/folder dialog. This module is supplied by
// root; the window only consumes the two typed calls below.
mod file_picker;
mod emergency;
mod directory;
use emergency::EmergencyTerminal;
#[cfg(test)]
use emergency::EmergencyPhase;
mod picker_ui;

mod terminal;

static EXIT_CODE: AtomicI32 = AtomicI32::new(0);
const MAX_PROMPT_CHARS: usize = 120_000;

fn empty_tools() -> ModelRc<ToolExample> {
    ModelRc::from(Rc::new(VecModel::<ToolExample>::from(Vec::new())))
}
fn empty_items() -> ModelRc<PlanItem> {
    ModelRc::from(Rc::new(VecModel::<PlanItem>::from(Vec::new())))
}
fn empty_changes() -> ModelRc<DiffLine> {
    ModelRc::from(Rc::new(VecModel::<DiffLine>::from(Vec::new())))
}
fn empty_work_facts() -> ModelRc<WorkFact> {
    ModelRc::from(Rc::new(VecModel::<WorkFact>::from(Vec::new())))
}
fn empty_work() -> WorkExample {
    WorkExample {
        key: "".into(),
        executor: "".into(),
        subject: "".into(),
        stage: "".into(),
        stage_label: "".into(),
        needs_human: false,
        facts: empty_work_facts(),
        quote_title: "".into(),
        quote: "".into(),
        note: "".into(),
        tech: "".into(),
        can_inspect: false,
        can_revoke: false,
        can_stop: false,
    }
}
fn card(kind: &str, title: impl Into<String>, body: impl Into<String>, detail: impl Into<String>) -> EventExample {
    EventExample {
        kind: kind.into(),
        title: title.into().into(),
        body: body.into().into(),
        detail: detail.into().into(),
        path: "".into(),
        expanded: false,
        tools: empty_tools(),
        items: empty_items(),
        changes: empty_changes(),
        work: empty_work(),
    }
}
fn meta_card(title: impl Into<String>) -> EventExample {
    card("meta", title, "", "")
}
fn tool_card(session_id: &str, tool: &fractal_execution::handoff::ToolRecord) -> EventExample {
    let first_line = tool.detail.lines().next().unwrap_or("").trim();
    let path = short_chars(first_line, 96);
    let one = ToolExample {
        call_id: desk::tool_key(session_id, &tool.call_id).into(),
        name: tool.name.clone().into(),
        path: path.into(),
        state: tool.status.clone().into(),
        state_label: tool_state_label(&tool.status).into(),
        args: desk::bounded_tool_text(&tool.detail).into(),
        result: tool.status.clone().into(),
        changes: empty_changes(),
    };
    let mut out = card("tools", "", "", "");
    out.tools = ModelRc::from(Rc::new(VecModel::from(vec![one])));
    out
}
fn reasoning_card(title: impl Into<String>, body: impl Into<String>, receipt: impl Into<String>) -> EventExample {
    card("reasoning", title, body, receipt)
}
fn permission_card(p: &PermissionRequest) -> EventExample {
    card("permission", p.title.clone(), permission_summary(p), p.detail.clone())
}
fn permission_summary(p: &PermissionRequest) -> String {
    let Ok(value) = serde_json::from_str::<Value>(&p.detail) else { return p.detail.clone(); };
    let mut parts = Vec::new();
    for key in ["command", "reason", "cwd"] {
        let text = match value.get(key) {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Array(items)) if key == "command" => items.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" "),
            _ => String::new(),
        };
        if !text.is_empty() { parts.push(text); }
    }
    if parts.is_empty() { "CLI запрашивает решение. Откройте подробности перед ответом.".into() }
    else { parts.join("\n") }
}
fn tool_state_label(status: &str) -> &'static str {
    match status {
        "running" | "in_progress" | "inProgress" => "в работе",
        "completed" | "done" | "success" => "готово",
        "failed" | "error" => "ошибка",
        "declined" => "отклонено",
        "cancelled" | "canceled" | "interrupted" => "отменён",
        "info" => "сообщение",
        "pending" => "ожидает",
        _ => "состояние",
    }
}
fn short_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}
fn short_path(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    let left = max.saturating_mul(2) / 5;
    let right = max.saturating_sub(left + 1);
    let mut out: String = text.chars().take(left).collect();
    out.push('…');
    out.extend(text.chars().skip(count.saturating_sub(right)));
    out
}
fn short_id(id: &str) -> String {
    if id.chars().count() <= 12 { id.to_string() } else { id.chars().take(12).collect::<String>() + "…" }
}
fn provider_index(provider: &str) -> i32 {
    match provider { "grok" => 1, "dsh" => 2, "mlai" => 3, _ => 0 }
}
fn provider_display(provider: &str) -> &'static str {
    match provider { "grok" => "GROK", "dsh" => "DSH", "mlai" => "ML.AI", _ => "CODEX" }
}
fn looks_like_allow(option: &str) -> bool {
    matches!(option, "allow-once" | "allow_once" | "accept" | "grant")
}
fn looks_like_deny(option: &str) -> bool {
    matches!(option, "reject-once" | "reject_once" | "deny" | "decline" | "cancel" | "cancelled")
}
fn pick_permission_option(p: &PermissionRequest, action: &str) -> Option<String> {
    let wants_deny = action == "deny" || action.starts_with("decline") || action.starts_with("reject") || action.starts_with("cancel");
    if wants_deny {
        return p.options.iter().find(|o| o.kind == "reject_once")
            .or_else(|| p.options.iter().find(|o| o.kind.is_empty() && looks_like_deny(&o.id)))
            .map(|o| o.id.clone());
    }
    p.options.iter().find(|o| o.kind == "allow_once")
        .or_else(|| p.options.iter().find(|o| o.kind.is_empty() && looks_like_allow(&o.id)))
        .map(|o| o.id.clone())
}
fn empty_dash(text: &str) -> &str { if text.is_empty() { "—" } else { text } }

// Compact presentation of observed CLI facts. Requested values stay in the
// pickers and never become an effective value merely because they were picked.
fn configuration_summary(config: Option<&desk::ConfigFace>) -> String {
    let Some(config) = config.filter(|face| face.known) else {
        return "Параметры CLI ещё не подтверждены".into();
    };
    let observed = if config.effective_model.is_empty() {
        "CLI не сообщил действующую модель".into()
    } else if config.effective_effort.is_empty() {
        format!("CLI: {} · усилие не сообщено", config.effective_model)
    } else {
        format!("CLI: {} · {}", config.effective_model, config.effective_effort)
    };
    if config.request_inflight {
        format!("Выбор отправляется · {observed}")
    } else if config.pending {
        format!("Новый выбор ждёт подтверждения · {observed}")
    } else {
        observed
    }
}

fn enabled_models(all: &[ModelChoice], disabled: Option<&HashSet<String>>) -> Vec<ModelChoice> {
    all.iter()
        .filter(|model| disabled.is_none_or(|set| !set.contains(&model.id)))
        .cloned()
        .collect()
}

fn model_setting_rows(all: &[ModelChoice], disabled: Option<&HashSet<String>>) -> Vec<ChoiceEntry> {
    all.iter().map(|model| {
        let enabled = disabled.is_none_or(|set| !set.contains(&model.id));
        ChoiceEntry {
            id: model.id.clone().into(),
            title: format!("{} · {}", model.label, if enabled { "включена" } else { "выключена" }).into(),
            detail: if enabled { "Выключить для выбора в композере".into() } else { "Включить для выбора в композере".into() },
        }
    }).collect()
}

fn correction_mode_matches(
    mode: Option<&(String, fractal_execution::handoff::E1Revision)>,
    active: Option<&str>,
) -> bool {
    mode.is_some_and(|(session, _)| Some(session.as_str()) == active)
}

fn single_rule_revision(revisions: &[fractal_execution::handoff::E1Revision]) -> Option<fractal_execution::handoff::E1Revision> {
    (revisions.len() == 1).then(|| revisions[0].clone())
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MemoryCandidateView {
    revision: fractal_execution::handoff::E1Revision,
    instruction: String,
    condition: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct MemoryStateView {
    complete: Option<bool>,
    candidates: Option<Vec<MemoryCandidateView>>,
    withdraw_match: Option<String>,
    withdraw_target: Option<fractal_execution::handoff::E1Revision>,
}

fn parse_memory_state(value: &Value) -> Result<MemoryStateView, String> {
    let complete = value.get("candidates_complete").and_then(Value::as_bool);
    let candidates = match value.get("candidates") {
        Some(Value::Array(items)) => {
            let mut parsed = Vec::with_capacity(items.len());
            for item in items {
                let revision = item.get("revision")
                    .cloned()
                    .ok_or_else(|| "memory.state candidate без revision".to_string())
                    .and_then(|revision| serde_json::from_value::<fractal_execution::handoff::E1Revision>(revision)
                        .map_err(|error| format!("memory.state candidate revision: {error}")))?;
                parsed.push(MemoryCandidateView {
                    revision,
                    instruction: item.get("instruction").and_then(Value::as_str).unwrap_or("").to_string(),
                    condition: item.get("condition").and_then(Value::as_str).unwrap_or("").to_string(),
                });
            }
            Some(parsed)
        }
        Some(Value::Null) => Some(Vec::new()),
        Some(_) => return Err("memory.state candidates имеет неверный формат".into()),
        None if value.get("kind").and_then(Value::as_str) == Some("none") && complete == Some(true) => Some(Vec::new()),
        None => None,
    };
    let withdraw_target = match value.get("withdraw_target") {
        Some(Value::Null) | None => None,
        Some(target) => Some(serde_json::from_value::<fractal_execution::handoff::E1Revision>(target.clone())
            .map_err(|error| format!("memory.state withdraw_target: {error}"))?),
    };
    Ok(MemoryStateView {
        complete,
        candidates,
        withdraw_match: value.get("withdraw_match").and_then(Value::as_str).map(str::to_string),
        withdraw_target,
    })
}

fn same_revision(left: &fractal_execution::handoff::E1Revision, right: &fractal_execution::handoff::E1Revision) -> bool {
    left.source_id == right.source_id && left.memory_id == right.memory_id && left.revision == right.revision
}

fn forget_memory_target(state: &MemoryStateView) -> Result<MemoryCandidateView, String> {
    if state.complete != Some(true) || state.withdraw_match.as_deref() == Some("truncated") {
        return Err("Host не подтвердил полный список правил или вернул truncated; /fractal forget не отправлен.".into());
    }
    let Some(candidates) = state.candidates.as_ref() else {
        return Err("Host не вернул candidates; /fractal forget не отправлен, first-row fallback запрещён.".into());
    };
    match candidates.len() {
        0 => Err("В этой истории нет активных правил для отзыва.".into()),
        1 => Ok(candidates[0].clone()),
        count => Err(format!(
            "В истории {count} активных правила; first-row/cached target запрещён. Уточните: /fractal withdraw <фрагмент instruction или condition>."
        )),
    }
}

fn withdraw_memory_target(state: &MemoryStateView) -> Result<MemoryCandidateView, String> {
    let Some(matched) = state.withdraw_match.as_deref() else {
        return Err("Host не вернул withdraw_match; /fractal withdraw не отправлен.".into());
    };
    if matched == "truncated" || state.complete != Some(true) {
        return Err("Список активных правил не помещается в текущий E1 envelope (truncated); /fractal withdraw не отправлен. Уточните фрагмент.".into());
    }
    let Some(candidates) = state.candidates.as_ref() else {
        return Err("Host не вернул candidates; /fractal withdraw не отправлен, угадывание target запрещено.".into());
    };
    match matched {
        "unique" => {
            let Some(target) = state.withdraw_target.as_ref() else {
                return Err("Unique без withdraw_target; /fractal withdraw не отправлен.".into());
            };
            candidates.iter().find(|candidate| same_revision(&candidate.revision, target)).cloned()
                .ok_or_else(|| "withdraw_target отсутствует среди candidates; отзыв не отправлен.".into())
        }
        "none" => Err("Ни одно активное правило не содержит этот фрагмент; уточните instruction/condition.".into()),
        "ambiguous" => Err("Фрагмент совпадает с несколькими активными правилами; уточните instruction/condition.".into()),
        _ => Err(format!("Неизвестный withdraw_match {matched:?}; отзыв не отправлен.")),
    }
}

fn memory_candidate_label(candidate: &MemoryCandidateView) -> String {
    let text = if !candidate.instruction.trim().is_empty() {
        candidate.instruction.as_str()
    } else {
        candidate.condition.as_str()
    };
    short_chars(text.trim(), 120)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MemoryTargetKind {
    Forget,
    Withdraw,
}

#[derive(Clone, Debug)]
struct PendingMemoryTarget {
    session_id: String,
    request_id: String,
    host_epoch: u64,
    kind: MemoryTargetKind,
    command_text: String,
    query: String,
}

fn memory_target_reply_matches(
    pending: &PendingMemoryTarget,
    request_id: &str,
    session_id: Option<&str>,
    host_epoch: u64,
) -> bool {
    request_id == pending.request_id
        && session_id == Some(pending.session_id.as_str())
        && host_epoch == pending.host_epoch
}

fn efforts_for_model(all: &[ModelChoice], model: &str) -> Vec<ChoiceEntryModel> {
    all.iter().find(|choice| choice.id == model).map(|choice| {
        choice.efforts.iter().map(|effort| ChoiceEntryModel {
            id: effort.id.clone(), label: effort.label.clone(), detail: effort.detail.clone(),
        }).collect()
    }).unwrap_or_default()
}

fn clean_tab_payload(state: &AppState) -> Option<Value> {
    // Only a genuinely empty no-project home gets the automatic composer tab.
    // A project launch keeps the existing explicit project/new-session flow.
    if state.active_session.is_some() || state.active_project.is_some()
        || !state.projects.is_empty() || state.iter_sessions().next().is_some() {
        return None;
    }
    let provider = if fractal_execution::model::PROVIDERS.contains(&state.last_provider.as_str()) {
        state.last_provider.clone()
    } else {
        "codex".into()
    };
    Some(serde_json::json!({"provider": provider, "project_id": null}))
}

fn sent_summary(sent: Option<&SentTurn>) -> String {
    let Some(sent) = sent else { return "Передача в native ещё не наблюдалась.".into(); };
    let stage = match sent.stage.as_str() {
        "queued" => "ожидает записи в native",
        "written" => "записано в native; ход ещё не подтверждён",
        "accepted" => "принято native",
        "terminal" => "ход завершён native",
        "not-sent" => "передача не состоялась",
        _ => "стадия передачи неизвестна",
    };
    let thread = if sent.native_thread_id.is_empty() { "thread неизвестен" }
        else { &sent.native_thread_id };
    let turn = if sent.native_turn_id.is_empty() { "turn ещё не подтверждён" }
        else { &sent.native_turn_id };
    let verb = match sent.stage.as_str() {
        "queued" => "подготовлено",
        "written" | "accepted" | "terminal" => "передано",
        "not-sent" => "не передано",
        _ => "состояние",
    };
    format!(
        "{stage} · {verb} {} / {} · cwd {} · соединение {} · thread {} · turn {}",
        empty_dash(&sent.model), empty_dash(&sent.effort), empty_dash(&sent.cwd),
        empty_dash(&sent.connection_id), thread, turn
    )
}

fn contract_reply(reply: &fractal_execution::protocol::WireReply) -> desk::HostReply {
    desk::HostReply {
        request_id: reply.receipt.request_id.clone(),
        op: reply.receipt.op.clone(),
        outcome: reply.receipt.outcome.clone(),
        code: reply.receipt.code.clone(),
        message: reply.receipt.message.clone(),
        result: reply.receipt.result.clone(),
    }
}

fn ui_choices(current: ModelRc<ChoiceEntry>, entries: Vec<ChoiceEntry>) -> ModelRc<ChoiceEntry> {
    if current.iter().eq(entries.iter().cloned()) { current } else { ModelRc::new(VecModel::from(entries)) }
}

struct Smoke {
    diagnostics: bool,
    stage: u8,
    deadline: Instant,
}

/// Exact native binding a lease was issued for. The host validates the
/// endpoint/thread on the terminal-owner request; the window re-checks the
/// accepted receipt and the following SessionView before it starts a PTY or
/// returns input to the composer.
#[derive(Clone, Debug, PartialEq, Eq)]
struct TerminalBinding {
    endpoint: String,
    thread_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TerminalStep {
    Inspect,
    /// One explicit `session.prepare` was sent for this exact logical session.
    /// It resumes the saved provider/profile/cwd/thread through the existing
    /// host `ensure_backend`; it is never an ordinary-focus side effect.
    Prepare,
    /// Prepare ACK received, but the real native endpoint is not ready yet.
    /// The window polls read-only inspect until the bounded deadline.
    WaitReady,
    Lease,
    Confirm,
    Close,
}

/// The explicit open's next action, decided from the real inspect view and the
/// current step. Keeping this pure makes the "prepare only on a deliberate
/// open, never on ordinary inspect" boundary testable without a live host.
#[derive(Clone, Debug, PartialEq, Eq)]
enum TerminalOpenReadiness {
    Attach,
    Ready,
    Prepare,
    Waiting,
    Fail(String),
}

fn terminal_open_readiness(
    step: TerminalStep,
    view: &fractal_execution::presentation::SessionView,
    hosted: &HostedView,
    journal_attach: bool,
    busy: bool,
) -> TerminalOpenReadiness {
    if terminal_should_attach(hosted) {
        if view.terminal.endpoint.is_empty() {
            return TerminalOpenReadiness::Fail("Native TUI недоступен: host вернул пустой endpoint".into());
        }
        return TerminalOpenReadiness::Attach;
    }
    if journal_attach {
        return TerminalOpenReadiness::Fail("Терминал из журнала уже не жив; новый PTY не создаётся".into());
    }
    if view.terminal.available && !view.terminal.endpoint.is_empty() {
        return TerminalOpenReadiness::Ready;
    }
    if view.terminal.available {
        return TerminalOpenReadiness::Fail("Native TUI недоступен: host вернул пустой endpoint".into());
    }
    if step == TerminalStep::Inspect {
        if busy {
            return TerminalOpenReadiness::Fail("Native TUI ждёт завершения текущего хода".into());
        }
        return TerminalOpenReadiness::Prepare;
    }
    if step == TerminalStep::WaitReady {
        return TerminalOpenReadiness::Waiting;
    }
    TerminalOpenReadiness::Fail("Native TUI недоступен: native endpoint is not connected".into())
}

/// Match the host's materialized-binding criterion. A message count or the
/// thread reported by the reply being checked cannot establish this fence.
fn terminal_saved_thread(native_id: Option<&str>, provisional: bool) -> String {
    if provisional { return String::new(); }
    native_id.filter(|id| !id.is_empty()).unwrap_or("").to_string()
}

fn terminal_thread_fence_allows(expected: &str, actual: &str) -> bool {
    expected.is_empty() || expected == actual
}

/// The prepare receipt is accepted only for this exact logical session's actor.
/// A coordinated/work session can return an accepted receipt without starting
/// an ordinary actor; that must fail now instead of waiting out the deadline.
fn terminal_prepare_result(session: &str, host: &desk::HostReply) -> Result<(), String> {
    if host.outcome != "accepted" {
        let detail = if host.message.is_empty() {
            host.code.clone()
        } else {
            format!("{}: {}", host.code, host.message)
        };
        return Err(format!(
            "Native TUI недоступен: session.prepare отклонён ({}); сохранённый native thread не заменялся, draft сохранён",
            short_chars(&detail, 300)
        ));
    }
    let prepared_here = host.result.get("prepared").and_then(Value::as_array)
        .map(|items| items.iter().any(|item| item.as_str() == Some(session)));
    if prepared_here == Some(false) {
        return Err(
            "Native TUI недоступен: session.prepare не запустил actor этого логического session; draft сохранён".into(),
        );
    }
    Ok(())
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct HostedView {
    terminal_id: String,
    hosted_alive: bool,
    renderer_available: bool,
    background: bool,
    recovery_deadline_ms: Option<u64>,
}

impl HostedView {
    fn from_value(value: &Value) -> Self {
        let terminal = value.get("terminal").unwrap_or(value);
        Self {
            terminal_id: terminal.get("managed_terminal_id").and_then(Value::as_str).unwrap_or("").to_string(),
            hosted_alive: terminal.get("hosted_alive").and_then(Value::as_bool).unwrap_or(false),
            renderer_available: terminal.get("renderer_available").and_then(Value::as_bool).unwrap_or(false),
            background: terminal.get("background").and_then(Value::as_bool).unwrap_or(false),
            recovery_deadline_ms: terminal.get("recovery_deadline_ms").and_then(Value::as_u64),
        }
    }
}

#[derive(Clone, Debug)]
struct RemoteTerminal {
    session_id: String,
    terminal_id: String,
    renderer_token: String,
    binding: TerminalBinding,
    host_epoch: u64,
    contract: TerminalContract,
    snapshot: terminal::RemoteSnapshot,
    background: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RemoteKind {
    Open,
    Attach,
}

/// Exact identity a terminal input intent was received for. It is frozen when
/// the bytes arrive, so a tab switch or a replaced PTY can never redirect them.
#[derive(Clone, Debug, PartialEq, Eq)]
struct TerminalInputTarget {
    session_id: String,
    terminal_id: String,
    renderer_token: String,
    host_epoch: u64,
    binding: TerminalBinding,
}

impl TerminalInputTarget {
    fn of(terminal: &RemoteTerminal) -> Self {
        Self {
            session_id: terminal.session_id.clone(),
            terminal_id: terminal.terminal_id.clone(),
            renderer_token: terminal.renderer_token.clone(),
            host_epoch: terminal.host_epoch,
            binding: terminal.binding.clone(),
        }
    }
}

/// Bytes accepted from the user but not yet admitted to the control lane.
struct DeferredTerminalInput {
    target: TerminalInputTarget,
    text: String,
}

#[derive(Clone, Debug)]
struct RemotePending {
    session_id: String,
    terminal_id: String,
    kind: RemoteKind,
    request_id: String,
    host_epoch: u64,
    binding: TerminalBinding,
    contract: TerminalContract,
    initial_input: Option<String>,
    draft_before: String,
}

#[derive(Clone, Debug)]
struct TerminalResizePending {
    request_id: String,
    terminal_id: String,
    cols: u16,
    rows: u16,
}

/// One view-geometry proposal for the owned PTY. The same bounds as the packed
/// wire are enforced locally; an oversized window never asks the host for an
/// illegal grid and never becomes an accepted empty frame.
fn bounded_terminal_size(cols: i32, rows: i32) -> Option<(u16, u16)> {
    if cols < 1 || rows < 1 { return None; }
    let mut cols = u32::try_from(cols).ok()?.min(terminal::MAX_COLS as u32);
    let mut rows = u32::try_from(rows).ok()?.min(terminal::MAX_ROWS as u32);
    while cols.saturating_mul(rows) > terminal::MAX_VISIBLE_CELLS as u32 {
        if rows > 1 { rows -= 1; }
        else if cols > 1 { cols -= 1; }
        else { break; }
    }
    Some((cols as u16, rows as u16))
}

/// A resize is emitted only for a distinct, valid size. Keeping this decision
/// pure makes "no resize on an unchanged poll" testable without a window.
fn terminal_resize_target(current: (u16, u16), cols: i32, rows: i32) -> Option<(u16, u16)> {
    let target = bounded_terminal_size(cols, rows)?;
    (target != current).then_some(target)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TerminalMutationKind {
    Background,
    Terminate,
}

#[derive(Clone, Debug)]
struct TerminalMutation {
    session_id: String,
    terminal_id: String,
    request_id: String,
    host_epoch: u64,
    kind: TerminalMutationKind,
    binding: TerminalBinding,
    contract: TerminalContract,
}

#[derive(Clone, Debug)]
struct PendingTerminalVerify {
    session_id: String,
    request_id: String,
    host_epoch: u64,
    kind: TerminalMutationKind,
    terminal_id: String,
    binding: TerminalBinding,
    contract: TerminalContract,
}

fn mutation_reply_matches(
    pending: &TerminalMutation,
    command: &CommandEnvelope,
    current: Option<&RemoteTerminal>,
    host_epoch: u64,
) -> bool {
    command.target.get("session_id").and_then(Value::as_str) == Some(pending.session_id.as_str())
        && host_epoch == pending.host_epoch
        && current.is_some_and(|terminal|
            terminal.session_id == pending.session_id
                && terminal.terminal_id == pending.terminal_id
                && terminal.binding == pending.binding
                && terminal.host_epoch == pending.host_epoch
                && terminal.contract.is_not_older_than(&pending.contract)
                && terminal.contract.agrees_with(&pending.contract))
}

fn explicit_hosted_alive_false(raw: &Value) -> bool {
    let terminal = raw.get("terminal").unwrap_or(raw);
    terminal.get("hosted_alive").and_then(Value::as_bool) == Some(false)
}

fn verify_reply_matches(
    pending: &PendingTerminalVerify,
    command: &CommandEnvelope,
    current: Option<&RemoteTerminal>,
    host_epoch: u64,
) -> bool {
    command.target.get("session_id").and_then(Value::as_str) == Some(pending.session_id.as_str())
        && host_epoch == pending.host_epoch
        && current.is_some_and(|terminal|
            terminal.session_id == pending.session_id
                && terminal.terminal_id == pending.terminal_id
                && terminal.binding == pending.binding
                && terminal.host_epoch == pending.host_epoch
                && terminal.contract.is_not_older_than(&pending.contract)
                && terminal.contract.agrees_with(&pending.contract))
}

#[derive(Clone, Debug)]
struct JournalTerminalAction {
    session_id: String,
    action: String,
}

#[derive(Clone, Debug)]
struct WindowClosePending {
    request_id: String,
    host_epoch: u64,
}

#[derive(Clone, Debug)]
struct TerminalLaunch {
    endpoint: String,
    thread_id: String,
}

impl TerminalLaunch {
    fn binding(&self) -> TerminalBinding {
        TerminalBinding { endpoint: self.endpoint.clone(), thread_id: self.thread_id.clone() }
    }
}

/// Optional fields from WINDOW-HOST-CONTRACT r1. The producer may not have
/// shipped them yet, so every field stays `Option`: absence is honest pending,
/// never a fabricated zero/false ready state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct TerminalContract {
    input_generation: Option<u64>,
    peer_generation: Option<u64>,
    connection_seq: Option<u64>,
    lease_token: Option<String>,
    peer_connected: Option<bool>,
    /// Current view reports no nonzero peer/connection generation (detach or
    /// pre-feature producer). High-water generations stay captured for monotonic
    /// comparisons but cannot be treated as a current ready peer.
    detached: bool,
}

fn has_nonzero_generation(input: Option<u64>, peer: Option<u64>, connection: Option<u64>) -> bool {
    input.is_some_and(|value| value > 0)
        || peer.is_some_and(|value| value > 0)
        || connection.is_some_and(|value| value > 0)
}

impl TerminalContract {
    fn from_view(value: &Value) -> Self {
        let terminal = value.get("terminal").unwrap_or(value);
        let input_generation = terminal.get("input_generation").and_then(Value::as_u64);
        let peer_generation = terminal.get("peer_generation").and_then(Value::as_u64);
        let connection_seq = terminal.get("connection_seq").and_then(Value::as_u64);
        Self {
            input_generation,
            peer_generation,
            connection_seq,
            lease_token: terminal.get("lease_token").and_then(Value::as_str).map(str::to_string),
            peer_connected: terminal.get("peer_connected").and_then(Value::as_bool),
            detached: !has_nonzero_generation(input_generation, peer_generation, connection_seq),
        }
    }

    fn from_lease(value: &Value) -> Self {
        let terminal = value.get("terminal");
        // The receipt contract guarantees input_generation/lease_token. Peer
        // and connection fields are view fields; only consume them from an
        // explicit nested terminal object, never from a defaulted top level.
        let input_generation = value.get("input_generation").and_then(Value::as_u64)
            .or_else(|| terminal.and_then(|item| item.get("input_generation")).and_then(Value::as_u64));
        let peer_generation = terminal.and_then(|item| item.get("peer_generation")).and_then(Value::as_u64);
        let connection_seq = terminal.and_then(|item| item.get("connection_seq")).and_then(Value::as_u64);
        Self {
            input_generation,
            peer_generation,
            connection_seq,
            lease_token: value.get("lease_token").and_then(Value::as_str)
                .or_else(|| terminal.and_then(|item| item.get("lease_token")).and_then(Value::as_str))
                .map(str::to_string),
            peer_connected: terminal.and_then(|item| item.get("peer_connected")).and_then(Value::as_bool),
            detached: !has_nonzero_generation(input_generation, peer_generation, connection_seq),
        }
    }

    fn token(&self) -> &str {
        self.lease_token.as_deref().unwrap_or("")
    }

    fn peer_ready(&self) -> bool {
        !self.detached
            && self.peer_connected == Some(true)
            && (self.peer_generation.is_some_and(|value| value > 0)
                || self.connection_seq.is_some_and(|value| value > 0)
                || self.input_generation.is_some_and(|value| value > 0))
    }

    /// Only a known nonzero counter is monotonic within one host epoch and
    /// bridge endpoint. A detach (0/absent) is a current-peer state, not a
    /// rollback of the captured generation, so it must not be rejected as
    /// stale. A new endpoint is a new acquire and resets the captured state.
    fn is_not_older_than(&self, earlier: &Self) -> bool {
        let not_lower = |new: Option<u64>, old: Option<u64>| match (new, old) {
            (Some(new), Some(old)) if new > 0 && old > 0 => new >= old,
            _ => true,
        };
        not_lower(self.input_generation, earlier.input_generation)
            && not_lower(self.peer_generation, earlier.peer_generation)
            && not_lower(self.connection_seq, earlier.connection_seq)
    }

    /// Known nonzero fields must agree for the final receipt/view handshake.
    /// Zero/absent means detached/unknown and is not compared as a generation.
    fn agrees_with(&self, other: &Self) -> bool {
        let same = |left: Option<u64>, right: Option<u64>| match (left, right) {
            (Some(left), Some(right)) if left > 0 && right > 0 => left == right,
            _ => true,
        };
        same(self.input_generation, other.input_generation)
            && same(self.peer_generation, other.peer_generation)
            && same(self.connection_seq, other.connection_seq)
            && match (&self.lease_token, &other.lease_token) {
                (Some(left), Some(right)) => left == right,
                _ => true,
            }
            && match (self.peer_connected, other.peer_connected) {
                (Some(left), Some(right)) => left == right,
                _ => true,
            }
    }

    fn merge(&mut self, incoming: &Self) {
        // Preserve the last known nonzero high-water value on detach. Current
        // peer state is carried separately by peer_connected.
        if incoming.input_generation.is_some_and(|value| value > 0) {
            self.input_generation = incoming.input_generation;
        }
        if incoming.peer_generation.is_some_and(|value| value > 0) {
            self.peer_generation = incoming.peer_generation;
        }
        if incoming.connection_seq.is_some_and(|value| value > 0) {
            self.connection_seq = incoming.connection_seq;
        }
        if let Some(token) = &incoming.lease_token {
            if !token.is_empty() { self.lease_token = Some(token.clone()); }
        }
        if incoming.peer_connected.is_some() {
            self.peer_connected = incoming.peer_connected;
        }
        if has_nonzero_generation(incoming.input_generation, incoming.peer_generation, incoming.connection_seq) {
            self.detached = false;
        } else if incoming.input_generation == Some(0)
            || incoming.peer_generation == Some(0)
            || incoming.connection_seq == Some(0)
            || incoming.peer_connected == Some(false)
            || (incoming.input_generation.is_none()
                && incoming.peer_generation.is_none()
                && incoming.connection_seq.is_none())
        {
            self.detached = true;
        }
    }
}

struct TerminalOpen {
    session_id: String,
    step: TerminalStep,
    request_id: String,
    host_epoch: u64,
    launch: Option<TerminalLaunch>,
    /// The typed `/` is held here until the accepted lease and the confirmed
    /// SessionView allow the PTY to start. It is sent at most once.
    initial_input: Option<String>,
    draft_before: String,
    contract: TerminalContract,
    /// Exact saved native thread observed before prepare. A resumed actor may
    /// only return this same thread; an empty value is a genuinely new thread.
    expected_thread: String,
    /// Set after the accepted prepare; ACK alone never starts the lease.
    ready_deadline: Option<Instant>,
    next_ready_poll_at: Option<Instant>,
    ready_inspect_inflight: bool,
    last_unready_reason: String,
}

#[derive(Clone, Debug)]
struct TerminalReturn {
    session_id: String,
    step: TerminalStep,
    request_id: String,
    host_epoch: u64,
    terminal_id: String,
    binding: TerminalBinding,
    contract: TerminalContract,
    /// Set when the hosted terminal could not start. The overlay stays open
    /// until the host acknowledges the gui lease, then reports this reason.
    open_failure: Option<String>,
}

#[derive(Clone, Debug)]
struct TerminalReturnFailure {
    session_id: String,
    terminal_id: String,
    host_epoch: u64,
    binding: TerminalBinding,
}

#[derive(Clone, Debug)]
struct TerminalReturnRetry {
    session_id: String,
    request_id: String,
    host_epoch: u64,
    terminal_id: String,
    binding: TerminalBinding,
    contract: TerminalContract,
}

fn return_failure_matches(
    failure: &TerminalReturnFailure,
    session_id: &str,
    terminal_id: &str,
    host_epoch: u64,
    binding: &TerminalBinding,
) -> bool {
    failure.session_id == session_id
        && failure.terminal_id == terminal_id
        && failure.host_epoch == host_epoch
        && failure.binding == *binding
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct StopNotice {
    session_id: String,
    attempt_id: String,
    message: String,
}

/// One addressed decision derived from a real host projection. This is kept
/// separate from the Slint row so its boundaries are testable without a window.
#[derive(Clone, Debug, PartialEq, Eq)]
struct WaitingDecision {
    session: String,
    work: String,
    attempt: String,
    request: String,
    kind: String,
    question: String,
    detail: String,
    owner: String,
    operations: String,
    here: bool,
    /// id, title, detail, enabled
    options: Vec<(String, String, String, bool)>,
}

/// Exact receipt line for one attempt from the in-process ledger or durable
/// `last_sent`. The current composer selection is not an input.
fn turn_receipt_line_from(
    session_id: &str,
    session: Option<&fractal_execution::Session>,
    ledger: &HashMap<String, (String, String)>,
    attempt: Option<&str>,
) -> String {
    let Some(attempt) = attempt.filter(|attempt| !attempt.is_empty()) else {
        return r4::turn_head_line("", "");
    };
    if let Some((model, effort)) = ledger.get(&format!("{session_id}/{attempt}")) {
        return r4::turn_head_line(model, effort);
    }
    if let Some(sent) = session.and_then(|session| session.last_sent.as_ref())
        .filter(|sent| sent.attempt_id == attempt)
    {
        return r4::turn_head_line(&sent.model, &sent.effort);
    }
    r4::turn_head_line("", "")
}

/// Project only real permission requests. `needs_human`, an unknown outcome or
/// a missing continuation right is attention, not an addressed question.
fn permission_decisions(
    permissions: &[PermissionView],
    state: &AppState,
    active: Option<&str>,
    current_permission: Option<&str>,
) -> Vec<WaitingDecision> {
    permissions
        .iter()
        .filter(|view| !view.request.id.is_empty())
        .map(|view| {
            let session = view.session_id.as_str();
            let row = state.session(session);
            let title = row
                .map(|session| session.display_title())
                .filter(|title| !title.is_empty())
                .unwrap_or_else(|| session.to_string());
            let work = row.and_then(|session| session.work_id.clone()).unwrap_or_default();
            // A pending permission belongs to the live turn. If the turn is
            // not in flight, the attempt is unknown rather than the last one.
            let attempt = row
                .and_then(|session| session.in_flight.clone())
                .filter(|attempt| !attempt.is_empty())
                .unwrap_or_default();
            // Actionable only in the owning tab AND only while this is the
            // exact current request. A stale same-tab request is visible but
            // cannot be answered from the journal.
            let here = active == Some(session) && current_permission == Some(view.request.id.as_str());
            let options: Vec<(String, String, String, bool)> = view
                .request
                .options
                .iter()
                .filter(|option| !option.id.is_empty())
                .map(|option| {
                    let title = if option.label.is_empty() { option.id.clone() } else { option.label.clone() };
                    (option.id.clone(), title, option.kind.clone(), here)
                })
                .collect();
            let operations = if options.is_empty() {
                "host не предложил ни одного варианта".to_string()
            } else {
                options.iter().map(|(_, title, _, _)| title.clone()).collect::<Vec<_>>().join(" · ")
            };
            WaitingDecision {
                session: session.to_string(),
                work,
                attempt,
                request: view.request.id.clone(),
                kind: "permission".into(),
                question: if view.request.title.trim().is_empty() {
                    "Запрос разрешения: host не передал текст вопроса".to_string()
                } else {
                    view.request.title.clone()
                },
                detail: view.request.detail.clone(),
                owner: if here {
                    "вы · эта вкладка".to_string()
                } else if active == Some(session) {
                    "эта вкладка · запрос уже не текущий; ответ не отправляется".to_string()
                } else {
                    format!("вкладка «{title}» · ответ только в ней, здесь не действует")
                },
                operations,
                here,
                options,
            }
        })
        .collect()
}

enum ProviderSwitch {
    Requested(String),
    AwaitingBinding,
    Unconfirmed(String),
    Prepared,
    Notice(String),
}

impl ProviderSwitch {
    fn pending(&self) -> bool { matches!(self, Self::Requested(_) | Self::AwaitingBinding | Self::Unconfirmed(_)) }

    fn message(&self) -> &str {
        match self {
            Self::Requested(_) | Self::AwaitingBinding => "Подключаю DeepSeek (dsh) к этой беседе…",
            Self::Prepared => "DeepSeek (dsh) выбран. Отправьте сообщение, чтобы начать его первый ход.",
            Self::Unconfirmed(message) | Self::Notice(message) => message,
        }
    }
}

enum LocalPage { Help, Status }

struct Ui {
    home: PathBuf,
    client: Viewer,
    snapshot: Snapshot,
    state: AppState,
    /// Public models advertised by the current native connection.
    all_models: Vec<ModelChoice>,
    /// User-enabled subset used by the composer picker. Disabled IDs are kept
    /// per logical session so a catalog refresh cannot silently re-enable them.
    models: Vec<ModelChoice>,
    disabled_models: HashMap<String, HashSet<String>>,
    efforts: Vec<ChoiceEntryModel>,
    connected: bool,
    busy: bool,
    stopping: bool,
    status: String,
    process_label: String,
    process_text: String,
    permissions: Vec<PermissionView>,
    context_used: u64,
    context_size: u64,
    expanded_work: HashSet<String>,
    navigation_collapsed: HashSet<String>,
    last_session: Option<String>,
    draft_dirty: bool,
    pending: HashMap<String, Option<(String, String)>>,
    provider_switches: HashMap<String, ProviderSwitch>,
    prepared: HashSet<String>,
    inspect_inflight: HashMap<String, String>,
    activity_inflight: bool,
    pending_inputs: HashSet<String>,
    queued_submits: HashMap<String, desk::SendCapture>,
    /// Correction target captured with a queued ordinary Send. It survives a
    /// session switch but is consumed only by the matching captured text.
    queued_corrections: HashMap<String, (String, fractal_execution::handoff::E1Revision)>,
    last_inspect_at: HashMap<String, Instant>,
    last_activity_at: Instant,
    catalogue_pinned: bool,
    view_commands: HashSet<String>,
    view_barrier_seq: u64,
    view_wait_snapshot: bool,
    inspected_sessions: HashMap<String, fractal_execution::Session>,
    session_projects: HashMap<String, Option<String>>,
    close_requested: Option<Instant>,
    continue_requests: HashMap<String, (String, u64)>,
    prepared_contexts: HashMap<String, (String, u64)>,
    body_reader: reader::BodyReader,
    native_completions: HashMap<String, (String, String)>,
    archive_report: Option<(String, String, String, String)>,
    archive_dialog_target: Option<(String, String)>,
    queued_config_changes: HashMap<String, (String, String)>,
    submit_config_basis: HashMap<String, (String, String, bool)>,
    /// Exact (model, effort) basis captured before a chat.send, keyed by request
    /// id until the accepted attempt id is known.
    send_receipts: HashMap<String, (String, String)>,
    /// Accepted turn receipt, keyed by `session/attempt`. The composer's later
    /// A/B selection never rewrites these facts.
    turn_receipts: HashMap<String, (String, String)>,
    project_requests: HashMap<String, u64>,
    project_selection_wait: Option<(String, u64, u64)>,
    draft_save_at: Instant,
    last_history_refresh: Instant,
    last_feed_sig: u64,
    /// Last committed E1 rule revision per logical session. It addresses the
    /// next explicit correction; withdrawal always re-reads content candidates.
    last_rule: HashMap<String, fractal_execution::handoff::E1Revision>,
    pending_memory_target: Option<PendingMemoryTarget>,
    optional_memory_requests: HashSet<String>,
    /// A correction whose ordinary Send is not yet confirmed. The typed rule
    /// operation is emitted only after that exact request is accepted and its
    /// origin/attempt are known.
    pending_corrections: HashMap<String, (String, String, fractal_execution::handoff::E1Revision)>,
    /// Explicit correction mode: the next ordinary text in this exact session
    /// is the correction reply. It never carries a `/correct` prefix.
    correction_mode: Option<(String, fractal_execution::handoff::E1Revision)>,
    terminals: HashMap<String, RemoteTerminal>,
    terminal_open: bool,
    terminal_background: bool,
    pending_terminal_mutation: Option<TerminalMutation>,
    pending_terminal_verify: Option<PendingTerminalVerify>,
    journal_refresh_inflight: HashMap<String, String>,
    pending_journal_terminal: Option<JournalTerminalAction>,
    pending_window_close: Option<WindowClosePending>,
    window_close_acked: bool,
    terminal_status: String,
    terminal_endpoint: String,
    terminal_thread: String,
    terminal_session: String,
    terminal_host_epoch: u64,
    terminal_contract: TerminalContract,
    pending_terminal_open: Option<TerminalOpen>,
    pending_terminal_remote: Option<RemotePending>,
    pending_terminal_return: Option<TerminalReturn>,
    terminal_return_failure: Option<TerminalReturnFailure>,
    pending_terminal_retry: Option<TerminalReturnRetry>,
    terminal_snapshot_request: Option<String>,
    terminal_snapshot_at: Instant,
    terminal_resize_pending: Option<TerminalResizePending>,
    /// Last geometry proposed/accepted for this owned PTY. It is not derived
    /// from display labels, so an unchanged poll never resends resize.
    terminal_size: (u16, u16),
    pending_terminal_writes: HashSet<String>,
    /// Bytes received but not admitted to the bounded control lane yet.
    terminal_input_queue: HashMap<String, DeferredTerminalInput>,
    /// Admitted writes by request id, with the exact identity frozen at receipt.
    terminal_write_targets: HashMap<String, TerminalInputTarget>,
    /// The address the window itself verified in the diagnostics screen. Only a
    /// confirmed pair populates it; the card decision carries this value.
    release_passport: Option<fractal_execution::model::PassportAddress>,
    release_diagnostics_ready: bool,
    pending_stop_requests: HashMap<String, StopNotice>,
    stop_notice: Option<StopNotice>,
    // grokbot: emergency standalone CLI in an external console (r4 "аварийно").
    pending_emergency: Option<(String, Instant)>,
    emergency: Option<EmergencyTerminal>,
    directory: Option<directory::Observation>,
    suggested_page: Option<i32>,
    requested_local_page: Option<LocalPage>,
    force_scroll: bool,
    read_history: bool,
    catalogue_asked: bool,
    /// First-launch clean conversation request, kept distinct from a user's
    /// later New session gesture until its snapshot arrives.
    startup_session_request: Option<String>,
    initial_focus_pending: bool,
    desk: desk::Desk,
    smoke: Option<Smoke>,
}

#[derive(Clone, Debug)]
struct ChoiceEntryModel {
    id: String,
    label: String,
    detail: String,
}

fn normalized_terminal_thread(value: Option<&str>) -> &str {
    value.unwrap_or("")
}

/// The accepted lease receipt must name the same owner and binding the window
/// requested. A generic `accepted` is not enough: a stale reply for another
/// endpoint/thread must never start a PTY or release the composer.
fn terminal_lease_matches(host: &desk::HostReply, owner: &str, binding: &TerminalBinding) -> bool {
    host.outcome == "accepted"
        && host.result.get("owner").and_then(Value::as_str) == Some(owner)
        && host.result.get("endpoint").and_then(Value::as_str) == Some(binding.endpoint.as_str())
        && normalized_terminal_thread(host.result.get("thread_id").and_then(Value::as_str))
            == normalized_terminal_thread(Some(binding.thread_id.as_str()))
}

/// A confirmed SessionView must show the lease already owned by the caller and
/// the same endpoint/thread. This is the second half of the exact check; the
/// lease receipt alone is not treated as a native binding.
fn terminal_view_lease_matches(
    view: &fractal_execution::presentation::TerminalView,
    owner: &str,
    binding: &TerminalBinding,
) -> bool {
    view.lease == owner
        && view.endpoint == binding.endpoint
        && normalized_terminal_thread(Some(view.thread_id.as_str()))
            == normalized_terminal_thread(Some(binding.thread_id.as_str()))
}

/// The endpoint, lease and generation stay exact. A thread may advance only
/// from a provisional/empty binding to the durable thread the host actually
/// started, and never to a thread already owned by another live session.
/// This keeps the stale-provisional fence from rejecting the confirmed PTY
/// while still refusing a foreign thread.
fn terminal_thread_advance_allowed(previous: &str, incoming: &str, provisional: bool, foreign: bool) -> bool {
    if normalized_terminal_thread(Some(previous)) == normalized_terminal_thread(Some(incoming)) {
        return true;
    }
    !incoming.is_empty() && !foreign && (provisional || previous.is_empty())
}

fn hosted_lease_releases_gui(
    view: &fractal_execution::presentation::TerminalView,
    raw: &Value,
    binding: &TerminalBinding,
) -> bool {
    terminal_view_lease_matches(view, "gui", binding)
        && !HostedView::from_value(raw).hosted_alive
}

/// GUI return is authorized by the observable input generation/token, not by
/// the transport peer bit: the old native socket peer may still be draining
/// after its input right was revoked. The caller separately verifies
/// hosted_alive=false, exact GUI lease and exact endpoint/thread/session/
/// terminal/epoch. Unknown/zero generation or an empty token never unlocks;
/// known peer/connection counters retain their monotonic guard. TUI opening
/// still uses the stricter contract comparison.
fn gui_return_contract_agrees(view: &TerminalContract, expected: &TerminalContract) -> bool {
    let Some(view_generation) = view.input_generation.filter(|value| *value > 0) else { return false; };
    let Some(expected_generation) = expected.input_generation.filter(|value| *value > 0) else { return false; };
    if view_generation != expected_generation { return false; }
    let Some(view_token) = view.lease_token.as_deref().filter(|token| !token.is_empty()) else { return false; };
    let Some(expected_token) = expected.lease_token.as_deref().filter(|token| !token.is_empty()) else { return false; };
    view_token == expected_token && view.is_not_older_than(expected)
}

fn gui_return_identity_matches(
    session: &str,
    pending: &TerminalReturn,
    view: &fractal_execution::presentation::SessionView,
    hosted: &HostedView,
    host_epoch: u64,
) -> bool {
    session == pending.session_id
        && host_epoch == pending.host_epoch
        && hosted.terminal_id == pending.terminal_id
        && view.summary.id == pending.session_id
}

fn terminal_lease_payload(owner: &str, binding: &TerminalBinding, lease_token: &str) -> Value {
    let mut payload = serde_json::json!({
        "owner": owner,
        "endpoint": binding.endpoint,
        "thread_id": binding.thread_id,
    });
    if !lease_token.is_empty() {
        payload["lease_token"] = Value::String(lease_token.to_string());
    }
    payload
}

/// A gui receipt must still name the stable bridge endpoint. An accepted
/// receipt with an empty endpoint is the known producer defect and must fail
/// rather than become a successful handback.
fn terminal_gui_receipt_matches(host: &desk::HostReply, binding: &TerminalBinding) -> bool {
    host.outcome == "accepted"
        && host.result.get("owner").and_then(Value::as_str) == Some("gui")
        && host.result.get("endpoint").and_then(Value::as_str) == Some(binding.endpoint.as_str())
        && !binding.endpoint.is_empty()
}

/// A verified owned-terminal view can move the captured thread after `/clear`.
/// An empty transient thread does not erase the last confirmed binding; the
/// handback receipt can still provide the final actual thread.
fn refreshed_terminal_thread<'a>(current: &'a str, incoming: &'a str) -> &'a str {
    if incoming.is_empty() { current } else { incoming }
}

fn terminal_should_attach(hosted: &HostedView) -> bool {
    !hosted.terminal_id.is_empty() && hosted.hosted_alive
}

/// Honest, bounded reason while an explicit open waits for the prepared actor.
/// Runtime causes are already sanitized by the presentation layer; terminal
/// reason is the host's current no-endpoint explanation, not a fabricated one.
fn terminal_unready_reason(view: &fractal_execution::presentation::SessionView) -> String {
    if let Some(cause) = view.runtime.cause.as_ref() {
        let message = cause.message.trim();
        if !message.is_empty() { return short_chars(message, 240); }
        if !cause.code.is_empty() { return cause.code.clone(); }
    }
    if !view.terminal.reason.is_empty() { return view.terminal.reason.clone(); }
    "native endpoint is not connected".into()
}

fn remote_snapshot_is_current(current: &terminal::RemoteSnapshot, incoming: &terminal::RemoteSnapshot) -> bool {
    incoming.terminal_id == current.terminal_id && incoming.revision >= current.revision
        && (!current.finished || incoming.finished)
}

fn snapshot_requires_close(snapshot: &terminal::RemoteSnapshot) -> bool {
    snapshot.finished
}

/// Multi-character input (a paste or IME commit) is wrapped exactly once in
/// bracketed paste. Normalizing CRLF/LF avoids turning one pasted line break
/// into two, and no extra Enter is appended.
fn terminal_paste_sequence(text: &str) -> Option<String> {
    if text.is_empty() { return None; }
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    Some(format!("\x1b[200~{normalized}\x1b[201~"))
}

fn terminal_control_byte(ch: char) -> Option<u8> {
    match ch {
        'a'..='z' => Some(ch as u8 & 0x1f),
        'A'..='Z' => Some(ch as u8 & 0x1f),
        '[' => Some(0x1b), '\\' => Some(0x1c), ']' => Some(0x1d),
        '^' => Some(0x1e), '_' => Some(0x1f), '?' => Some(0x7f),
        _ => None,
    }
}

/// One terminal text event. Physical Control and Alt/Meta become the bytes a
/// native terminal expects. Shift is already reflected in the committed text,
/// so it is not guessed again. A Control combination with no ASCII control
/// byte still sends its printable character instead of silently swallowing a
/// command outside the app's shortcuts.
fn terminal_key_sequence(text: &str, control: bool, alt: bool, shift: bool, meta: bool) -> Option<String> {
    if text.is_empty() { return None; }
    if text.chars().count() > 1 || text.contains('\n') || text.contains('\r') {
        return terminal_paste_sequence(text);
    }
    let ch = text.chars().next()?;
    // Slint sends its own key identifiers for physical modifier and function keys.
    // A bare modifier contributes to the next key event and emits no PTY bytes.
    if ('\u{10}'..='\u{18}').contains(&ch) { return None; }
    if ch == '\u{19}' { return Some("\x1b[Z".into()); }
    if ('\u{f704}'..='\u{f71b}').contains(&ch) {
        let index = ch as usize - 0xf704;
        // xterm-256color advertises F13–F24 as the shifted F1–F12 group.
        let modifier = terminal_xterm_modifier(control, alt, shift || index >= 12, meta);
        let key = index % 12;
        if key < 4 {
            let suffix = char::from(b'P' + key as u8);
            return Some(if modifier == 1 { format!("\x1bO{suffix}") } else { terminal_csi_letter(suffix, modifier) });
        }
        return Some(terminal_csi_tilde([15, 17, 18, 19, 20, 21, 23, 24][key - 4], modifier));
    }
    let mut bytes = Vec::new();
    if alt || meta { bytes.push(0x1b); }
    if control {
        if let Some(byte) = terminal_control_byte(ch) { bytes.push(byte); }
        else {
            let mut buffer = [0u8; 4];
            bytes.extend_from_slice(ch.encode_utf8(&mut buffer).as_bytes());
        }
    } else {
        let mut buffer = [0u8; 4];
        bytes.extend_from_slice(ch.encode_utf8(&mut buffer).as_bytes());
    }
    String::from_utf8(bytes).ok()
}

fn terminal_xterm_modifier(control: bool, alt: bool, shift: bool, meta: bool) -> u8 {
    1 + u8::from(shift) + u8::from(alt) * 2 + u8::from(control) * 4 + u8::from(meta) * 8
}

fn terminal_csi_letter(letter: char, modifier: u8) -> String {
    if modifier <= 1 { format!("\x1b[{letter}") } else { format!("\x1b[1;{modifier}{letter}") }
}

fn terminal_csi_tilde(code: u8, modifier: u8) -> String {
    if modifier <= 1 { format!("\x1b[{code}~") } else { format!("\x1b[{code};{modifier}~") }
}

/// Named keys carry the full physical modifier bitmap to exactly one xterm
/// sequence. This keeps Alt+Left/back-navigation, Ctrl+Shift+Arrow and friends
/// distinguishable instead of collapsing to a single modifier.
fn terminal_named_key_sequence(name: &str, control: bool, alt: bool, shift: bool, meta: bool) -> Option<String> {
    let modifier = terminal_xterm_modifier(control, alt, shift, meta);
    match name {
        "up" => Some(terminal_csi_letter('A', modifier)),
        "down" => Some(terminal_csi_letter('B', modifier)),
        "right" => Some(terminal_csi_letter('C', modifier)),
        "left" => Some(terminal_csi_letter('D', modifier)),
        "home" => Some(terminal_csi_letter('H', modifier)),
        "end" => Some(terminal_csi_letter('F', modifier)),
        "insert" => Some(terminal_csi_tilde(2, modifier)),
        "delete" => Some(terminal_csi_tilde(3, modifier)),
        "pageup" => Some(terminal_csi_tilde(5, modifier)),
        "pagedown" => Some(terminal_csi_tilde(6, modifier)),
        "escape" => Some("\x1b".into()),
        "enter" => Some(if alt || meta { "\x1b\r".into() } else { "\r".into() }),
        "tab" => Some(if shift { "\x1b[Z".into() } else if alt || meta { "\x1b\t".into() } else { "\t".into() }),
        "backspace" => {
            let mut out = String::new();
            if alt || meta { out.push('\x1b'); }
            out.push(if control { '\x17' } else { '\x7f' });
            Some(out)
        }
        _ => None,
    }
}

#[cfg(windows)]
mod clipboard {
    use std::ffi::c_void;

    const CF_UNICODETEXT: u32 = 13;
    const GMEM_MOVEABLE: u32 = 0x0002;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn OpenClipboard(owner: *mut c_void) -> i32;
        fn CloseClipboard() -> i32;
        fn EmptyClipboard() -> i32;
        fn GetClipboardData(format: u32) -> *mut c_void;
        fn SetClipboardData(format: u32, memory: *mut c_void) -> *mut c_void;
        fn GetActiveWindow() -> *mut c_void;
        fn GetWindowThreadProcessId(window: *mut c_void, process: *mut u32) -> u32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalAlloc(flags: u32, bytes: usize) -> *mut c_void;
        fn GlobalFree(memory: *mut c_void) -> *mut c_void;
        fn GlobalLock(memory: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(memory: *mut c_void) -> i32;
        fn GetCurrentProcessId() -> u32;
    }

    pub fn read_text() -> Option<String> {
        unsafe {
            if OpenClipboard(std::ptr::null_mut()) == 0 { return None; }
            let handle = GetClipboardData(CF_UNICODETEXT);
            if handle.is_null() { CloseClipboard(); return None; }
            let raw = GlobalLock(handle) as *const u16;
            if raw.is_null() { CloseClipboard(); return None; }
            let mut len = 0usize;
            while len < 1_048_576 && *raw.add(len) != 0 { len += 1; }
            let text = String::from_utf16_lossy(std::slice::from_raw_parts(raw, len));
            GlobalUnlock(handle);
            CloseClipboard();
            Some(text)
        }
    }

    pub fn write_text(text: &str) -> bool {
        // EmptyClipboard needs a real owner window: opening with NULL is only
        // suitable for reading and can make SetClipboardData fail. Use this
        // UI thread's active owned window; never borrow another app's HWND.
        let owner=unsafe { GetActiveWindow() };
        if owner.is_null() { return false; }
        let mut process=0;
        unsafe { GetWindowThreadProcessId(owner,&mut process); }
        if process!=unsafe { GetCurrentProcessId() } { return false; }
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let handle = GlobalAlloc(GMEM_MOVEABLE, wide.len() * std::mem::size_of::<u16>());
            if handle.is_null() { return false; }
            let raw = GlobalLock(handle) as *mut u16;
            if raw.is_null() { GlobalFree(handle); return false; }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), raw, wide.len());
            GlobalUnlock(handle);
            if OpenClipboard(owner) == 0 { GlobalFree(handle); return false; }
            if EmptyClipboard() == 0 { CloseClipboard(); GlobalFree(handle); return false; }
            if SetClipboardData(CF_UNICODETEXT, handle).is_null() {
                CloseClipboard();
                GlobalFree(handle);
                return false;
            }
            CloseClipboard();
            true
        }
    }

    #[cfg(test)]
    #[test]
    fn clipboard_copy_without_an_owned_ui_window_does_not_borrow_foreground() {
        // This fresh worker has no HWND. The guard returns before opening or
        // emptying the user's clipboard, even if another app is foreground.
        assert!(!std::thread::spawn(||write_text("not-published-by-this-test")).join().unwrap());
    }
}

#[cfg(not(windows))]
mod clipboard {
    pub fn read_text() -> Option<String> { None }
    pub fn write_text(_text: &str) -> bool { false }
}

fn attachment_state_label(state: &str) -> &'static str {
    match state {
        "chosen" => "выбран",
        "preparing" => "готовится",
        "staged" => "готов",
        "failed" => "ошибка",
        "remove_pending" => "снимаю",
        "remove_unknown" => "снятие неизвестно",
        "removed" => "снят",
        _ => "состояние неизвестно",
    }
}

fn attachment_title(chip: &desk::AttachmentChip) -> String {
    format!("{} · {}", chip.name, attachment_state_label(&chip.state))
}

fn terminal_write_payload(terminal_id: &str, renderer_token: &str, data: &str) -> Value {
    serde_json::json!({
        "terminal_id": terminal_id,
        "renderer_token": renderer_token,
        "data": data,
    })
}

fn terminal_lifecycle_payload(terminal_id: &str, renderer_token: &str) -> Value {
    serde_json::json!({
        "terminal_id": terminal_id,
        "renderer_token": renderer_token,
    })
}

/// Exact resize request for the owned terminal. The host re-checks the current
/// GUI owner/window, terminal id, renderer token, terminal lease and context;
/// the window only proposes the view's real grid.
fn terminal_resize_payload(terminal_id: &str, renderer_token: &str, cols: u16, rows: u16) -> Value {
    serde_json::json!({
        "terminal_id": terminal_id,
        "renderer_token": renderer_token,
        "cols": cols,
        "rows": rows,
    })
}

const WINDOW_CLOSE_GRACE: Duration = Duration::from_secs(3);

/// A deliberate native-TUI open may prepare a detached/idle actor, but only a
/// fresh `SessionView` with the exact live endpoint is ready. The prepare ACK
/// alone is not enough; bound the wait so a failed resume keeps its honest
/// reason and the original history/draft instead of generating a replacement.
const TERMINAL_OPEN_READY_TIMEOUT: Duration = Duration::from_secs(30);
const TERMINAL_OPEN_READY_POLL: Duration = Duration::from_millis(250);

fn window_close_budget_expired(elapsed: Duration) -> bool {
    elapsed >= WINDOW_CLOSE_GRACE
}

/// The local Stop notice is cleared only by a terminal outcome of the exact
/// requested attempt. An accepted stop receipt or a terminal outcome of another
/// history/attempt is not enough.
fn stop_notice_terminal(notice: &StopNotice, session: &fractal_execution::Session) -> bool {
    if notice.attempt_id.is_empty()
        || session.id != notice.session_id
        || session.in_flight.as_deref() == Some(notice.attempt_id.as_str())
    {
        return false;
    }
    let Some(outcome) = session.last_outcome.as_ref() else { return false; };
    outcome.attempt_id == notice.attempt_id
        && outcome.source == fractal_execution::model::OutcomeSource::NativeTerminal
        && matches!(outcome.state.as_str(),
            "completed" | "complete" | "failed" | "cancelled" | "interrupted"
                | "refused" | "max_tokens" | "unknown")
}

/// The GUI EXE accepts an explicit socket flag. It is applied only to this
/// process (and therefore to the owned host child); no global OS setting or
/// shell wrapper is used. `--codex-socket=false` remains an explicit off.
fn codex_socket_requested(args: &[String]) -> bool {
    for arg in args {
        if arg == "--codex-socket" { return true; }
        if let Some(value) = arg.strip_prefix("--codex-socket=") {
            return !matches!(value.to_ascii_lowercase().as_str(), "0" | "false" | "no" | "off");
        }
    }
    false
}

#[cfg(test)]
mod terminal_state_tests {
    use super::*;

    fn binding() -> TerminalBinding {
        TerminalBinding { endpoint: "unix://owned.sock".into(), thread_id: "thread-a".into() }
    }

    fn lease_reply(owner: &str, endpoint: &str, thread: &str) -> desk::HostReply {
        desk::HostReply {
            request_id: "lease-request".into(),
            op: OP_TERMINAL_LEASE.into(),
            outcome: "accepted".into(),
            code: "ok".into(),
            message: String::new(),
            result: serde_json::json!({
                "owner": owner,
                "endpoint": endpoint,
                "thread_id": thread,
            }),
        }
    }

    #[test]
    fn accepted_lease_requires_the_exact_owner_endpoint_and_thread() {
        let binding = binding();
        assert!(terminal_lease_matches(&lease_reply("terminal", &binding.endpoint, &binding.thread_id), "terminal", &binding));
        assert!(!terminal_lease_matches(&lease_reply("gui", &binding.endpoint, &binding.thread_id), "terminal", &binding));
        assert!(!terminal_lease_matches(&lease_reply("terminal", "unix://other.sock", &binding.thread_id), "terminal", &binding));
        assert!(!terminal_lease_matches(&lease_reply("terminal", &binding.endpoint, "thread-b"), "terminal", &binding));
    }

    #[test]
    fn confirmed_view_requires_lease_and_binding_before_pty_start() {
        let binding = binding();
        let mut view = fractal_execution::presentation::TerminalView {
            endpoint: binding.endpoint.clone(),
            thread_id: binding.thread_id.clone(),
            cwd: "C:\\synthetic".into(),
            available: true,
            lease: "terminal".into(),
            history: false,
            reason: String::new(),
            ..Default::default()
        };
        assert!(terminal_view_lease_matches(&view, "terminal", &binding));
        view.lease = "gui".into();
        assert!(!terminal_view_lease_matches(&view, "terminal", &binding));
        view.lease = "terminal".into();
        view.endpoint = "unix://other.sock".into();
        assert!(!terminal_view_lease_matches(&view, "terminal", &binding));
        view.endpoint = binding.endpoint.clone();
        view.thread_id = "thread-b".into();
        assert!(!terminal_view_lease_matches(&view, "terminal", &binding));
    }

    #[test]
    fn lease_token_is_forwarded_only_when_the_host_issues_it() {
        let binding = binding();
        assert!(terminal_lease_payload("terminal", &binding, "").get("lease_token").is_none());
        let payload = terminal_lease_payload("terminal", &binding, "issued-token");
        assert_eq!(payload["lease_token"], "issued-token");
    }

    #[test]
    fn codex_socket_flag_is_explicit_and_false_keeps_it_off() {
        let args = |values: &[&str]| values.iter().map(|value| value.to_string()).collect::<Vec<_>>();
        assert!(codex_socket_requested(&args(&["fractal-window.exe", "--codex-socket"])));
        assert!(codex_socket_requested(&args(&["fractal-window.exe", "--codex-socket=1"])));
        assert!(!codex_socket_requested(&args(&["fractal-window.exe", "--codex-socket=false"])));
        assert!(!codex_socket_requested(&args(&["fractal-window.exe", "--codex-socket=0"])));
        assert!(!codex_socket_requested(&args(&["fractal-window.exe"])));
    }

    #[test]
    fn absent_host_contract_stays_pending_and_never_invents_ready() {
        let absent = TerminalContract::from_view(&serde_json::json!({
            "terminal": {"endpoint": "unix://owned.sock", "lease": "terminal"}
        }));
        assert_eq!(absent.input_generation, None);
        assert_eq!(absent.peer_connected, None);
        assert!(absent.detached);
        assert!(!absent.peer_ready());

        let bool_only = TerminalContract::from_view(&serde_json::json!({
            "terminal": {"peer_connected": true}
        }));
        assert!(bool_only.detached);
        assert!(!bool_only.peer_ready(), "a bare peer bool without a generation is still pending");

        let ready = TerminalContract::from_view(&serde_json::json!({
            "terminal": {
                "endpoint": "unix://owned.sock",
                "lease": "terminal",
                "input_generation": 4,
                "peer_generation": 2,
                "connection_seq": 7,
                "lease_token": "issued-token",
                "peer_connected": true
            }
        }));
        assert_eq!(ready.input_generation, Some(4));
        assert_eq!(ready.lease_token.as_deref(), Some("issued-token"));
        assert!(ready.peer_ready());
    }

    #[test]
    fn stale_contract_is_rejected_and_newer_peer_generation_is_captured() {
        let old = TerminalContract::from_view(&serde_json::json!({
            "terminal": {"input_generation": 4, "peer_generation": 1, "connection_seq": 7, "lease_token": "old", "peer_connected": true}
        }));
        let stale = TerminalContract::from_view(&serde_json::json!({
            "terminal": {"input_generation": 4, "peer_generation": 1, "connection_seq": 6, "lease_token": "stale", "peer_connected": false}
        }));
        let newer = TerminalContract::from_view(&serde_json::json!({
            "terminal": {"input_generation": 5, "peer_generation": 2, "connection_seq": 8, "lease_token": "new", "peer_connected": true}
        }));
        assert!(!stale.is_not_older_than(&old));
        assert!(newer.is_not_older_than(&old));
        let mut current = old;
        current.merge(&newer);
        assert_eq!(current.input_generation, Some(5));
        assert_eq!(current.peer_generation, Some(2));
        assert_eq!(current.connection_seq, Some(8));
        assert_eq!(current.lease_token.as_deref(), Some("new"));
        assert!(!current.detached);
        assert!(current.peer_ready());

        let detached = TerminalContract::from_view(&serde_json::json!({
            "terminal": {"input_generation": 0, "peer_generation": 0, "connection_seq": 0,
                "lease_token": "detached", "peer_connected": false}
        }));
        assert!(detached.is_not_older_than(&current));
        current.merge(&detached);
        assert!(current.detached);
        assert!(!current.peer_ready());
        assert_eq!(current.input_generation, Some(5));
        assert_eq!(current.peer_generation, Some(2));
        assert_eq!(current.connection_seq, Some(8));
    }

    #[test]
    fn final_ack_view_must_agree_on_known_generation_and_token() {
        let receipt = TerminalContract::from_lease(&serde_json::json!({
            "input_generation": 5, "lease_token": "token-a", "peer_generation": 2, "connection_seq": 8
        }));
        let matching = TerminalContract::from_view(&serde_json::json!({
            "terminal": {"input_generation": 5, "lease_token": "token-a", "peer_generation": 2, "connection_seq": 8, "peer_connected": true}
        }));
        let changed_token = TerminalContract::from_view(&serde_json::json!({
            "terminal": {"input_generation": 5, "lease_token": "token-b", "peer_generation": 2, "connection_seq": 8}
        }));
        assert!(matching.is_not_older_than(&receipt));
        assert!(matching.agrees_with(&receipt));
        assert!(!changed_token.agrees_with(&receipt));
    }

    #[test]
    fn accepted_gui_receipt_with_empty_endpoint_is_never_success() {
        let binding = binding();
        assert!(terminal_gui_receipt_matches(&lease_reply("gui", &binding.endpoint, &binding.thread_id), &binding));
        assert!(!terminal_gui_receipt_matches(&lease_reply("gui", "", &binding.thread_id), &binding));
        assert!(!terminal_gui_receipt_matches(&lease_reply("terminal", &binding.endpoint, &binding.thread_id), &binding));
    }

    #[test]
    fn clear_thread_replaces_binding_but_empty_transient_view_does_not() {
        assert_eq!(refreshed_terminal_thread("old-thread", "new-thread"), "new-thread");
        assert_eq!(refreshed_terminal_thread("old-thread", ""), "old-thread");
    }

    #[test]
    fn hosted_view_attaches_only_to_an_alive_existing_terminal() {
        let alive = HostedView::from_value(&serde_json::json!({
            "terminal": {"managed_terminal_id": "terminal-a", "hosted_alive": true, "renderer_available": false}
        }));
        assert_eq!(alive.terminal_id, "terminal-a");
        assert!(terminal_should_attach(&alive), "a disconnected renderer can still attach");
        let dead = HostedView::from_value(&serde_json::json!({
            "terminal": {"managed_terminal_id": "terminal-a", "hosted_alive": false}
        }));
        assert!(!terminal_should_attach(&dead));
        let absent = HostedView::from_value(&serde_json::json!({"terminal": {}}));
        assert!(!terminal_should_attach(&absent));
    }

    #[test]
    fn snapshot_rejects_other_terminal_and_lower_revision() {
        let current = terminal::RemoteSnapshot {
            terminal_id: "terminal-a".into(), text: "old".into(), revision: 7, ..Default::default()
        };
        let newer = terminal::RemoteSnapshot {
            terminal_id: "terminal-a".into(), text: "new".into(), revision: 8, ..Default::default()
        };
        let stale = terminal::RemoteSnapshot {
            terminal_id: "terminal-a".into(), text: "stale".into(), revision: 6, ..Default::default()
        };
        let other = terminal::RemoteSnapshot {
            terminal_id: "terminal-b".into(), text: "other".into(), revision: 9, ..Default::default()
        };
        assert!(remote_snapshot_is_current(&current, &newer));
        assert!(!remote_snapshot_is_current(&current, &stale));
        assert!(!remote_snapshot_is_current(&current, &other));
    }

    #[test]
    fn journal_terminal_liveness_is_replaced_by_fresh_false_not_ored() {
        let mut desk = desk::Desk::new();
        desk.accept_session_page(&serde_json::json!({
            "items": [{"id":"A","title":"A","provider":"codex","terminal_id":"T-A",
                "terminal_alive":true,"terminal_background":true}],
            "complete": true, "revision": 1
        }), false).unwrap();
        assert!(desk.sessions[0].terminal_alive && desk.sessions[0].terminal_background);
        desk.set_terminal_state("A", "T-A", false, false);
        assert!(!desk.sessions[0].terminal_alive);
        assert!(!desk.sessions[0].terminal_background);
    }

    #[test]
    fn terminal_keys_preserve_modifiers_and_paste_is_bracketed() {
        assert_eq!(terminal_key_sequence("c", true, false, false, false).as_deref(), Some("\u{3}"));
        assert_eq!(terminal_key_sequence("C", true, false, true, false).as_deref(), Some("\u{3}"));
        assert_eq!(terminal_key_sequence("x", false, true, false, false).as_deref(), Some("\u{1b}x"));
        assert_eq!(terminal_key_sequence("x", false, false, false, true).as_deref(), Some("\u{1b}x"));
        assert_eq!(terminal_key_sequence("x", true, true, false, false).as_deref(), Some("\u{1b}\u{18}"));
        assert_eq!(terminal_key_sequence("я", false, false, false, false).as_deref(), Some("я"));
        assert_eq!(terminal_key_sequence("a\r\nb", false, false, false, false).as_deref(),
            Some("\u{1b}[200~a\nb\u{1b}[201~"));
        // Ctrl+digit has no ASCII control byte, but it is still a real command
        // outside the app shortcuts and must not be swallowed.
        assert_eq!(terminal_key_sequence("1", true, false, false, false).as_deref(), Some("1"));
        assert_eq!(terminal_key_sequence("V", true, false, true, false).as_deref(), Some("\u{16}"));
    }

    #[test]
    fn named_keys_keep_the_full_physical_modifier_bitmap() {
        assert_eq!(terminal_key_sequence("\u{f704}", false, false, false, false).as_deref(), Some("\x1bOP"));
        assert_eq!(terminal_key_sequence("\u{f70f}", true, false, false, false).as_deref(), Some("\x1b[24;5~"));
        assert_eq!(terminal_key_sequence("\u{f710}", false, false, false, false).as_deref(), Some("\x1b[1;2P"));
        assert_eq!(terminal_key_sequence("\u{19}", false, false, true, false).as_deref(), Some("\x1b[Z"));
        assert_eq!(terminal_key_sequence("\u{11}", true, false, false, false), None);
        assert_eq!(terminal_named_key_sequence("up", false, false, false, false).as_deref(), Some("\u{1b}[A"));
        assert_eq!(terminal_named_key_sequence("up", false, false, true, false).as_deref(), Some("\u{1b}[1;2A"));
        assert_eq!(terminal_named_key_sequence("up", true, false, true, false).as_deref(), Some("\u{1b}[1;6A"));
        // Alt+Left is native back navigation, not a plain Left.
        assert_eq!(terminal_named_key_sequence("left", false, true, false, false).as_deref(), Some("\u{1b}[1;3D"));
        assert_eq!(terminal_named_key_sequence("delete", true, false, false, false).as_deref(), Some("\u{1b}[3;5~"));
        assert_eq!(terminal_named_key_sequence("home", false, true, false, false).as_deref(), Some("\u{1b}[1;3H"));
        assert_eq!(terminal_named_key_sequence("tab", false, false, true, false).as_deref(), Some("\u{1b}[Z"));
        assert_eq!(terminal_named_key_sequence("backspace", true, false, false, false).as_deref(), Some("\u{17}"));
        assert_eq!(terminal_named_key_sequence("enter", false, true, false, false).as_deref(), Some("\u{1b}\r"));
    }

    #[test]
    fn clipboard_paste_is_one_bracketed_paste_without_an_extra_enter() {
        assert_eq!(terminal_paste_sequence("line one\nline two").as_deref(),
            Some("\u{1b}[200~line one\nline two\u{1b}[201~"));
        assert_eq!(terminal_paste_sequence("a\r\nb\rc").as_deref(),
            Some("\u{1b}[200~a\nb\nc\u{1b}[201~"));
        assert_eq!(terminal_paste_sequence(""), None);
        let pasted = terminal_paste_sequence("cmd\n").expect("paste");
        assert!(pasted.ends_with("\u{1b}[201~"));
        assert!(!pasted.ends_with("\r\u{1b}[201~"));
        assert_eq!(pasted.matches("\u{1b}[201~").count(), 1);
    }

    #[test]
    fn terminal_geometry_is_bounded_and_deduped_by_distinct_size() {
        assert_eq!(bounded_terminal_size(120, 36), Some((120, 36)));
        assert_eq!(bounded_terminal_size(0, 36), None);
        assert_eq!(bounded_terminal_size(900, 400), Some((512, 64)));
        let (cols, rows) = bounded_terminal_size(512, 256).expect("bounded");
        assert!(usize::from(cols) * usize::from(rows) <= terminal::MAX_VISIBLE_CELLS);
        assert_eq!(terminal_resize_target((120, 36), 120, 36), None, "unchanged poll must not resize");
        assert_eq!(terminal_resize_target((120, 36), 110, 40), Some((110, 40)));
        assert_eq!(terminal_resize_target((0, 0), 0, 0), None);
    }

    #[test]
    fn attachment_titles_expose_ready_and_error_state() {
        let chip = |state: &str, note: &str| desk::AttachmentChip {
            local_id: "local".into(), path: "C:\\work\\a.txt".into(), id: "att".into(),
            name: "a.txt".into(), revision: 1, sha256: "abc".into(), mime: "text/plain".into(),
            size_bytes: 4, origin: "explicit_user_file".into(), state: state.into(), note: note.into(),
        };
        assert_eq!(attachment_title(&chip("staged", "")), "a.txt · готов");
        assert_eq!(attachment_title(&chip("failed", "boom")), "a.txt · ошибка");
        assert!(attachment_title(&chip("failed", "boom")).contains("ошибка"));
    }

    #[test]
    fn gui_return_allows_expected_peer_detach_but_not_input_or_binding_changes() {
        let expected = TerminalContract {
            input_generation: Some(3), peer_generation: Some(2), connection_seq: Some(1),
            lease_token: Some("token-3".into()), peer_connected: Some(true), detached: false,
        };
        let detached = TerminalContract {
            input_generation: Some(3), peer_generation: Some(0), connection_seq: Some(0),
            lease_token: Some("token-3".into()), peer_connected: Some(false), detached: true,
        };
        assert!(gui_return_contract_agrees(&detached, &expected));
        let wrong_input = TerminalContract { input_generation: Some(4), ..detached.clone() };
        assert!(!gui_return_contract_agrees(&wrong_input, &expected));
        let wrong_token = TerminalContract { lease_token: Some("token-4".into()), ..detached.clone() };
        assert!(!gui_return_contract_agrees(&wrong_token, &expected));
        let stale_peer = TerminalContract { peer_generation: Some(1), ..detached.clone() };
        assert!(!gui_return_contract_agrees(&stale_peer, &expected));
        let new_peer_hello = TerminalContract { peer_generation: Some(3), ..detached.clone() };
        assert!(gui_return_contract_agrees(&new_peer_hello, &expected), "a newer peer hello is not input authority");
        let still_connected = TerminalContract { peer_connected: Some(true), ..detached.clone() };
        assert!(gui_return_contract_agrees(&still_connected, &expected), "transport peer is not input authority");
        let missing_generation = TerminalContract { input_generation: None, ..detached.clone() };
        assert!(!gui_return_contract_agrees(&missing_generation, &expected));
        let zero_generation = TerminalContract { input_generation: Some(0), ..detached.clone() };
        assert!(!gui_return_contract_agrees(&zero_generation, &expected));
        let missing_token = TerminalContract { lease_token: None, ..detached.clone() };
        assert!(!gui_return_contract_agrees(&missing_token, &expected));
        let empty_token = TerminalContract { lease_token: Some(String::new()), ..detached.clone() };
        assert!(!gui_return_contract_agrees(&empty_token, &expected));
        let expected_unknown = TerminalContract { input_generation: None, ..expected.clone() };
        assert!(!gui_return_contract_agrees(&detached, &expected_unknown));
        let expected_empty_token = TerminalContract { lease_token: Some(String::new()), ..expected.clone() };
        assert!(!gui_return_contract_agrees(&detached, &expected_empty_token));

        let binding = binding();
        let view = fractal_execution::presentation::TerminalView {
            endpoint: binding.endpoint.clone(), thread_id: binding.thread_id.clone(),
            lease: "gui".into(), ..Default::default()
        };
        let closed = serde_json::json!({"terminal": {"hosted_alive": false}});
        assert!(hosted_lease_releases_gui(&view, &closed, &binding));
        let mut wrong_endpoint = view.clone(); wrong_endpoint.endpoint = "other".into();
        assert!(!hosted_lease_releases_gui(&wrong_endpoint, &closed, &binding));
        let mut wrong_thread = view.clone(); wrong_thread.thread_id = "other".into();
        assert!(!hosted_lease_releases_gui(&wrong_thread, &closed, &binding));
        let mut wrong_lease = view.clone(); wrong_lease.lease = "terminal".into();
        assert!(!hosted_lease_releases_gui(&wrong_lease, &closed, &binding));
        assert!(!hosted_lease_releases_gui(&view, &serde_json::json!({"terminal": {"hosted_alive": true}}), &binding));
    }

    #[test]
    fn return_failure_latch_is_scoped_to_exact_terminal_identity() {
        let binding = binding();
        let failure = TerminalReturnFailure {
            session_id: "A".into(), terminal_id: "T-A".into(), host_epoch: 1,
            binding: binding.clone(),
        };
        assert!(return_failure_matches(&failure, "A", "T-A", 1, &binding));
        assert!(!return_failure_matches(&failure, "B", "T-A", 1, &binding));
        assert!(!return_failure_matches(&failure, "A", "T-B", 1, &binding));
        assert!(!return_failure_matches(&failure, "A", "T-A", 2, &binding));
        let other = TerminalBinding { endpoint: "other".into(), thread_id: "thread".into() };
        assert!(!return_failure_matches(&failure, "A", "T-A", 1, &other));
    }

    #[test]
    fn lifecycle_freeze_rejects_a_delayed_terminal_and_absent_closed_is_not_false() {
        let binding = binding();
        let terminal = |session: &str, id: &str| RemoteTerminal {
            session_id: session.into(), terminal_id: id.into(), renderer_token: "token".into(),
            binding: binding.clone(), host_epoch: 1, contract: TerminalContract::default(),
            snapshot: terminal::RemoteSnapshot::default(), background: false,
        };
        let a = terminal("A", "T-A");
        let b = terminal("B", "T-B");
        let command = CommandEnvelope {
            protocol: PROTOCOL, kind: "command".into(), request_id: "req".into(),
            op: OP_TERMINAL_BACKGROUND.into(), target: serde_json::json!({"session_id":"A"}),
            payload: serde_json::json!({}), expected_seq: None, expected_epoch: Some(1),
        };
        let mutation = TerminalMutation {
            session_id: "A".into(), terminal_id: "T-A".into(), request_id: "req".into(),
            host_epoch: 1, kind: TerminalMutationKind::Background,
            binding: binding.clone(), contract: TerminalContract::default(),
        };
        assert!(mutation_reply_matches(&mutation, &command, Some(&a), 1));
        assert!(!mutation_reply_matches(&mutation, &command, Some(&b), 1));
        let verify = PendingTerminalVerify {
            session_id: "A".into(), request_id: "req".into(), host_epoch: 1,
            kind: TerminalMutationKind::Background, terminal_id: "T-A".into(),
            binding: binding.clone(), contract: TerminalContract::default(),
        };
        assert!(verify_reply_matches(&verify, &command, Some(&a), 1));
        assert!(!verify_reply_matches(&verify, &command, Some(&b), 1));
        assert!(!explicit_hosted_alive_false(&serde_json::json!({"terminal_id":"T-A"})));
        assert!(!explicit_hosted_alive_false(&serde_json::json!({"terminal":{"hosted_alive":true}})));
        assert!(explicit_hosted_alive_false(&serde_json::json!({"terminal":{"hosted_alive":false}})));
    }

    #[test]
    fn lifetime_payloads_and_bounded_close_are_exact() {
        let payload = terminal_lifecycle_payload("terminal-A", "renderer-7");
        assert_eq!(payload, serde_json::json!({
            "terminal_id": "terminal-A", "renderer_token": "renderer-7"
        }));
        assert_eq!(terminal_resize_payload("terminal-A", "renderer-7", 120, 36), serde_json::json!({
            "terminal_id": "terminal-A", "renderer_token": "renderer-7", "cols": 120, "rows": 36
        }));
        assert!(!window_close_budget_expired(Duration::from_millis(2999)));
        assert!(window_close_budget_expired(WINDOW_CLOSE_GRACE));
        let hosted = HostedView::from_value(&serde_json::json!({
            "terminal": {
                "managed_terminal_id": "terminal-A", "hosted_alive": true,
                "renderer_available": false, "background": true,
                "recovery_deadline_ms": 12000
            }
        }));
        assert_eq!(hosted.terminal_id, "terminal-A");
        assert!(hosted.background);
        assert_eq!(hosted.recovery_deadline_ms, Some(12000));
    }

    #[test]
    fn finished_snapshot_requires_close_but_close_receipt_alone_is_not_unlock() {
        let running = terminal::RemoteSnapshot { finished: false, ..Default::default() };
        let finished = terminal::RemoteSnapshot { finished: true, ..Default::default() };
        assert!(!snapshot_requires_close(&running));
        assert!(snapshot_requires_close(&finished));
        let newer_running = terminal::RemoteSnapshot { revision: 1, ..running.clone() };
        assert!(!remote_snapshot_is_current(&finished, &newer_running));
        let newer_finished = terminal::RemoteSnapshot { revision: 1, ..finished.clone() };
        assert!(remote_snapshot_is_current(&finished, &newer_finished));

        let binding = binding();
        let gui_view = fractal_execution::presentation::TerminalView {
            endpoint: binding.endpoint.clone(),
            thread_id: binding.thread_id.clone(),
            lease: "gui".into(),
            ..Default::default()
        };
        let closed = serde_json::json!({"terminal": {"hosted_alive": false}});
        assert!(hosted_lease_releases_gui(&gui_view, &closed, &binding));
        assert!(!hosted_lease_releases_gui(&gui_view, &serde_json::json!({"terminal": {"hosted_alive": true}}), &binding));
        let terminal_view = fractal_execution::presentation::TerminalView { lease: "terminal".into(), ..gui_view.clone() };
        assert!(!hosted_lease_releases_gui(&terminal_view, &closed, &binding));
    }

    #[test]
    fn write_payload_preserves_exact_data_without_enter() {
        let payload = terminal_write_payload("terminal-a", "renderer-a", "/clear\r");
        assert_eq!(payload["terminal_id"], "terminal-a");
        assert_eq!(payload["renderer_token"], "renderer-a");
        assert_eq!(payload["data"], "/clear\r");
        assert!(!payload["data"].as_str().unwrap().ends_with("\n"));
    }

    #[test]
    fn memory_forget_requires_complete_single_candidate_and_no_old_shape_fallback() {
        let rev = |id: &str, revision: i64| serde_json::json!({
            "source_id": "source", "memory_id": id, "revision": revision
        });
        let one = parse_memory_state(&serde_json::json!({
            "kind": "rule", "candidates_complete": true,
            "candidates": [{"revision": rev("a", 3), "instruction": "A", "condition": "cond A"}]
        })).expect("one candidate");
        assert_eq!(forget_memory_target(&one).unwrap().revision.revision, 3);

        let two = parse_memory_state(&serde_json::json!({
            "kind": "rule", "candidates_complete": true,
            "candidates": [
                {"revision": rev("a", 3), "instruction": "A", "condition": "cond A"},
                {"revision": rev("b", 4), "instruction": "B", "condition": "cond B"}
            ]
        })).expect("two candidates");
        let error = forget_memory_target(&two).unwrap_err();
        assert!(error.contains("2 активных"), "{error}");
        assert!(error.contains("/fractal withdraw"), "{error}");

        let truncated = parse_memory_state(&serde_json::json!({
            "kind": "rule", "candidates_complete": false, "candidates": []
        })).expect("truncated");
        assert!(forget_memory_target(&truncated).is_err());

        let old_shape = parse_memory_state(&serde_json::json!({
            "kind": "rule", "revisions": [rev("a", 3)]
        })).expect("old shape parses");
        assert!(forget_memory_target(&old_shape).is_err(), "old revisions shape is not a candidate fallback");
    }

    #[test]
    fn memory_target_reply_rejects_other_session_or_epoch() {
        let pending = PendingMemoryTarget {
            session_id: "session-a".into(),
            request_id: "request-a".into(),
            host_epoch: 7,
            kind: MemoryTargetKind::Withdraw,
            command_text: "/fractal withdraw A".into(),
            query: "A".into(),
        };
        assert!(memory_target_reply_matches(&pending, "request-a", Some("session-a"), 7));
        assert!(!memory_target_reply_matches(&pending, "request-a", Some("session-b"), 7));
        assert!(!memory_target_reply_matches(&pending, "request-a", Some("session-a"), 8));
        assert!(!memory_target_reply_matches(&pending, "request-b", Some("session-a"), 7));
    }

    #[test]
    fn memory_withdraw_uses_unique_target_and_rejects_ambiguous_none_truncated() {
        let rev = |id: &str, revision: i64| serde_json::json!({
            "source_id": "source", "memory_id": id, "revision": revision
        });
        let unique = parse_memory_state(&serde_json::json!({
            "kind": "rule", "candidates_complete": true,
            "candidates": [
                {"revision": rev("a", 3), "instruction": "Format A", "condition": "cond A"},
                {"revision": rev("b", 4), "instruction": "Format B", "condition": "cond B"}
            ],
            "withdraw_match": "unique", "withdraw_target": rev("b", 4)
        })).expect("unique");
        let selected = withdraw_memory_target(&unique).expect("second rule by content");
        assert_eq!(selected.revision.memory_id, "b");
        assert_eq!(selected.revision.revision, 4);

        let mismatch = parse_memory_state(&serde_json::json!({
            "kind": "rule", "candidates_complete": true,
            "candidates": [{"revision": rev("a", 3), "instruction": "A", "condition": "cond"}],
            "withdraw_match": "unique", "withdraw_target": rev("missing", 9)
        })).expect("mismatch");
        assert!(withdraw_memory_target(&mismatch).is_err());

        for (matched, needle) in [("none", "не содержит"), ("ambiguous", "несколькими"), ("truncated", "envelope")] {
            let state = parse_memory_state(&serde_json::json!({
                "kind": "rule", "candidates_complete": matched != "truncated",
                "candidates": [{"revision": rev("a", 3), "instruction": "A", "condition": "cond"}],
                "withdraw_match": matched
            })).expect("match state");
            let error = withdraw_memory_target(&state).unwrap_err();
            assert!(error.contains(needle), "{matched}: {error}");
        }
    }

    #[test]
    fn stop_notice_clears_only_for_native_terminal_of_its_exact_attempt() {
        let notice = StopNotice {
            session_id: "session-a".into(),
            attempt_id: "attempt-a".into(),
            message: "Stop сессии session-a запрошен. Подтверждение остановки ожидается.".into(),
        };
        let outcome = |attempt: &str, state: &str, source: fractal_execution::model::OutcomeSource|
            fractal_execution::model::ObservedOutcome {
                attempt_id: attempt.into(), state: state.into(), source, observed_at: 1,
                connection_epoch: Some(1), native_session_id: Some("thread-a".into()),
                native_turn_id: Some("turn-a".into()), cause: None,
            };
        let mut session = fractal_execution::Session::default();
        session.id = "session-a".into();
        session.last_outcome = Some(outcome("attempt-a", "cancelled", fractal_execution::model::OutcomeSource::NativeTerminal));
        assert!(stop_notice_terminal(&notice, &session));

        let mut accepted_only = session.clone();
        accepted_only.last_outcome = None;
        assert!(!stop_notice_terminal(&notice, &accepted_only));

        let mut other_attempt = session.clone();
        other_attempt.last_outcome = Some(outcome("attempt-b", "cancelled", fractal_execution::model::OutcomeSource::NativeTerminal));
        assert!(!stop_notice_terminal(&notice, &other_attempt));

        let mut other_source = session.clone();
        other_source.last_outcome = Some(outcome("attempt-a", "failed", fractal_execution::model::OutcomeSource::AdapterRejection));
        assert!(!stop_notice_terminal(&notice, &other_source));

        let mut still_in_flight = session.clone();
        still_in_flight.in_flight = Some("attempt-a".into());
        assert!(!stop_notice_terminal(&notice, &still_in_flight));

        let mut other_session = session.clone();
        other_session.id = "session-b".into();
        assert!(!stop_notice_terminal(&notice, &other_session));
    }
}

#[cfg(test)]
mod after_window_observation_tests {
    use super::*;

    fn permission(session: &str, id: &str, title: &str) -> PermissionView {
        PermissionView {
            session_id: session.into(),
            connection_epoch: 7,
            request: PermissionRequest {
                id: id.into(),
                title: title.into(),
                detail: "{\"command\":\"cargo test\"}".into(),
                options: vec![
                    PermissionOption { id: "allow-once".into(), label: "Разрешить один раз".into(), kind: "allow".into() },
                    PermissionOption { id: "deny".into(), label: "Отклонить".into(), kind: "deny".into() },
                ],
            },
        }
    }

    fn session(id: &str, title: &str) -> fractal_execution::Session {
        let mut session = fractal_execution::Session::new("codex", title);
        session.id = id.into();
        session
    }

    #[test]
    fn known_a_reply_keeps_a_when_composer_is_b() {
        let mut turn = session("S", "A");
        turn.model = "B".into();
        turn.effort = "low".into();
        turn.last_sent = Some(SentTurn {
            attempt_id: "turn-A".into(),
            stage: "terminal".into(),
            model: "A".into(),
            effort: "high".into(),
            ..Default::default()
        });
        let ledger = HashMap::new();
        let line = turn_receipt_line_from("S", Some(&turn), &ledger, Some("turn-A"));
        assert_eq!(line, "A · high");
        assert!(!line.contains('B'), "the newly selected composer must not rewrite the answer receipt");

        // A new B turn gets its own receipt; the old attempt stays A.
        let mut ledger = HashMap::new();
        ledger.insert("S/turn-B".to_string(), ("B".to_string(), "low".to_string()));
        assert_eq!(turn_receipt_line_from("S", Some(&turn), &ledger, Some("turn-B")), "B · low");
        assert_eq!(turn_receipt_line_from("S", Some(&turn), &ledger, Some("turn-A")), "A · high");
    }

    #[test]
    fn missing_model_or_effort_never_inherits_the_composer() {
        let mut turn = session("S", "A");
        turn.model = "B".into();
        turn.effort = "low".into();
        turn.last_sent = Some(SentTurn {
            attempt_id: "turn-A".into(),
            stage: "accepted".into(),
            model: String::new(),
            effort: "high".into(),
            ..Default::default()
        });
        let ledger = HashMap::new();
        assert_eq!(turn_receipt_line_from("S", Some(&turn), &ledger, Some("turn-A")), "модель не получена · high");
        assert_eq!(turn_receipt_line_from("S", Some(&turn), &ledger, None), "модель и усилие не получены");
        assert_eq!(turn_receipt_line_from("S", Some(&turn), &ledger, Some("other-turn")), "модель и усилие не получены");
    }

    #[test]
    fn foreign_permission_is_shown_but_not_actionable_here() {
        let mut state = AppState::fresh();
        let tab1 = state.new_unbound_session("codex");
        let tab2 = state.new_unbound_session("dsh");
        {
            let session = state.session_mut(&tab2).unwrap();
            session.title = "вторая вкладка".into();
            session.work_id = Some("work-2".into());
            session.in_flight = Some("attempt-2".into());
        }
        let permissions = vec![permission(&tab2, "perm-9", "Разрешить запись view/chat.slint?")];
        let decisions = permission_decisions(&permissions, &state, Some(&tab1), None);
        assert_eq!(decisions.len(), 1, "the real question is still shown in the journal");
        let decision = &decisions[0];
        assert_eq!(decision.session, tab2);
        assert_eq!(decision.request, "perm-9");
        assert_eq!(decision.work, "work-2");
        assert_eq!(decision.attempt, "attempt-2");
        assert_eq!(decision.question, "Разрешить запись view/chat.slint?");
        assert!(!decision.here);
        assert!(decision.owner.contains("только в ней"));
        assert!(decision.options.iter().all(|(_, _, _, enabled)| !enabled), "another tab cannot answer this here");

        // In its own tab the same exact request is actionable and offers only
        // the host's own options.
        let own = permission_decisions(&permissions, &state, Some(&tab2), Some("perm-9"));
        assert!(own[0].here);
        assert!(own[0].options.iter().all(|(_, _, _, enabled)| *enabled));
        assert_eq!(own[0].options.iter().map(|(id, _, _, _)| id.as_str()).collect::<Vec<_>>(), vec!["allow-once", "deny"]);

        // A stale request in the same tab is still visible, but it is not the
        // current exact request and cannot be answered.
        let stale = permission_decisions(&permissions, &state, Some(&tab2), Some("perm-newer"));
        assert!(!stale[0].here);
        assert!(stale[0].owner.contains("не текущий"));
        assert!(stale[0].options.iter().all(|(_, _, _, enabled)| !enabled));
    }

    #[test]
    fn empty_permission_text_is_visible_as_unknown_not_hidden() {
        let mut state = AppState::fresh();
        let tab = state.new_unbound_session("codex");
        let mut view = permission(&tab, "perm-empty", "");
        view.request.options.clear();
        let decisions = permission_decisions(&[view], &state, Some(&tab), Some("perm-empty"));
        assert_eq!(decisions.len(), 1, "a real permission is not dropped for missing text");
        assert!(decisions[0].question.contains("host не передал текст вопроса"));
        assert_eq!(decisions[0].attempt, "", "a non-live permission has no invented attempt");
        assert_eq!(decisions[0].operations, "host не предложил ни одного варианта");
    }

    #[test]
    fn unknown_or_absent_continuation_is_not_a_waiting_decision() {
        let mut state = AppState::fresh();
        let tab = state.new_unbound_session("codex");
        {
            let session = state.session_mut(&tab).unwrap();
            session.work_id = Some("work-unknown".into());
            session.recovery_state = "unknown".into();
        }
        let mut work = WorkRecord::default();
        work.work_id = "work-unknown".into();
        work.session_id = tab.clone();
        work.stage = "unknown".into();
        work.needs_human = true;
        state.works.push(work);
        assert!(permission_decisions(&[], &state, Some(&tab), None).is_empty(),
            "needs_human/unknown state is attention, not an addressed user question");
    }

    #[test]
    fn headless_projection_keeps_unknown_context_and_attached_cli_wording() {
        crate::ux_tests::Headless::install();
        let ui = AppWindow::new().expect("headless AppWindow");
        ui.set_context_known(false);
        ui.set_context(54.0);
        crate::r4::project(&ui);
        {
            let cs = ui.global::<ChatState>();
            assert!(!cs.get_context_known(), "unknown context must stay unknown");
            assert_eq!(cs.get_context(), 0.0, "unknown must not look like 54 %");
        }
        ui.set_context_known(true);
        ui.set_context(0.0);
        crate::r4::project(&ui);
        {
            let cs = ui.global::<ChatState>();
            assert!(cs.get_context_known(), "known empty context is a real zero");
            assert_eq!(cs.get_context(), 0.0);
        }

        ui.set_terminal_open(true);
        ui.set_terminal_provider("DeepSeek (dsh)".into());
        crate::r4::project(&ui);
        let status = ui.global::<ChatState>().get_status_live().to_string();
        assert!(status.contains("DeepSeek (dsh)"), "attached CLI identity is used: {status}");
        assert!(status.contains("Команды, клавиши и диалоги"), "full native surface wording: {status}");
        assert!(!status.contains("меню / и /clear"), "terminal is not advertised as only / and /clear");
    }

    #[test]
    fn headless_projection_carries_addressed_decisions_to_the_journal() {
        crate::ux_tests::Headless::install();
        let ui = AppWindow::new().expect("headless AppWindow");
        let item = DecisionItem {
            session: "tab-2".into(),
            work: "work-2".into(),
            attempt: "attempt-2".into(),
            request: "perm-9".into(),
            kind: "permission".into(),
            question: "Разрешить запись view/chat.slint?".into(),
            detail: "Инструмент ждёт решения.".into(),
            owner: "вкладка «вторая» · ответ только в ней".into(),
            operations: "Разрешить один раз · Отклонить".into(),
            here: false,
            options: ModelRc::from(Rc::new(VecModel::from(vec![
                Choice { id: "allow-once".into(), title: "Разрешить один раз".into(), detail: "allow".into(), enabled: false },
                Choice { id: "deny".into(), title: "Отклонить".into(), detail: "deny".into(), enabled: false },
            ]))),
        };
        ui.set_waiting_decisions(ModelRc::from(Rc::new(VecModel::from(vec![item]))));
        crate::r4::project(&ui);
        let decisions = ui.global::<Shell>().get_decisions();
        assert_eq!(decisions.row_count(), 1);
        let row = decisions.row_data(0).expect("decision row");
        assert_eq!(row.request.as_str(), "perm-9");
        assert_eq!(row.session.as_str(), "tab-2");
        assert!(!row.here);
        assert_eq!(row.options.row_count(), 2);
        assert!(!row.options.row_data(0).unwrap().enabled);
    }

    #[test]
    fn busy_tab_is_running_until_its_own_addressed_decision_is_waiting() {
        crate::ux_tests::Headless::install();
        let ui = AppWindow::new().expect("headless AppWindow");
        ui.set_has_session(true);
        ui.set_selected_session("tab-busy".into());
        ui.set_navigation_entries(ModelRc::from(Rc::new(VecModel::from(vec![
            NavigationEntry { id: "tab-busy".into(), title: "Busy".into(), detail: "codex".into(), kind: "session".into(), depth: 0, expanded: false, busy: true, terminal_alive: false, terminal_background: false },
            NavigationEntry { id: "tab-other".into(), title: "Other".into(), detail: "codex".into(), kind: "session".into(), depth: 0, expanded: false, busy: true, terminal_alive: false, terminal_background: false },
        ]))));

        crate::r4::project(&ui);
        let journal = ui.global::<Shell>().get_journal();
        let row = journal.iter().find(|r| r.id == "tab-busy").expect("journal row");
        assert_eq!(row.state.as_str(), "running", "a busy tab with no addressed decision is not waiting");

        // The decision belongs to tab-other, not to tab-busy: a foreign decision
        // must not mark the busy tab as waiting for this user.
        let foreign = DecisionItem {
            session: "tab-other".into(),
            work: "work-9".into(),
            attempt: "attempt-9".into(),
            request: "perm-9".into(),
            kind: "permission".into(),
            question: "Разрешить запись другому табу?".into(),
            detail: String::new().into(),
            owner: "вкладка «Other» · ответ только в ней".into(),
            operations: "Разрешить один раз".into(),
            here: false,
            options: ModelRc::from(Rc::new(VecModel::from(vec![
                Choice { id: "allow-once".into(), title: "Разрешить один раз".into(), detail: "allow".into(), enabled: false },
            ]))),
        };
        ui.set_waiting_decisions(ModelRc::from(Rc::new(VecModel::from(vec![foreign.clone()]))));
        crate::r4::project(&ui);
        let journal = ui.global::<Shell>().get_journal();
        let busy = journal.iter().find(|r| r.id == "tab-busy").expect("journal row");
        assert_eq!(busy.state.as_str(), "running", "a decision addressed to another tab does not make this tab wait");
        let other = journal.iter().find(|r| r.id == "tab-other").expect("journal row");
        assert_eq!(other.state.as_str(), "waiting-user-decision");

        // The same busy tab now owns a real addressed decision.
        let own = DecisionItem {
            session: "tab-busy".into(),
            work: "work-1".into(),
            attempt: "attempt-1".into(),
            request: "perm-1".into(),
            kind: "permission".into(),
            question: "Разрешить запись?".into(),
            detail: "Инструмент ждёт решения.".into(),
            owner: "вы · эта вкладка".into(),
            operations: "Отклонить".into(),
            here: true,
            options: ModelRc::from(Rc::new(VecModel::from(vec![
                Choice { id: "deny".into(), title: "Отклонить".into(), detail: "deny".into(), enabled: true },
            ]))),
        };
        ui.set_waiting_decisions(ModelRc::from(Rc::new(VecModel::from(vec![foreign, own]))));
        crate::r4::project(&ui);
        let journal = ui.global::<Shell>().get_journal();
        let busy = journal.iter().find(|r| r.id == "tab-busy").expect("journal row");
        assert_eq!(busy.state.as_str(), "waiting-user-decision", "the addressed decision is visible in the journal state");
        let nav = ui.global::<Shell>().get_nav();
        let nav_busy = nav.iter().find(|r| r.id == "tab-busy").expect("nav row");
        assert_eq!(nav_busy.state.as_str(), "waiting-user-decision");
    }
}

impl Ui {
    fn attach(home: PathBuf, cwd: Option<String>, smoke: Option<Smoke>) -> Result<Self, String> {
        let client = ensure_host(&home, "window")?;
        if let Some(cwd) = &cwd {
            let req = CommandEnvelope {
                protocol: PROTOCOL,
                kind: "command".into(),
                request_id: new_id("req"),
                op: OP_PROJECT_ENSURE.into(),
                target: Value::Null,
                payload: serde_json::json!({"path": cwd}),
                expected_seq: None,
                expected_epoch: Some(client.host_epoch),
            };
            let reply = client.call(req, Duration::from_secs(20)).map_err(|e| e.to_string())?;
            if reply.receipt.outcome != "accepted" {
                return Err(format!("project open: {}", reply.receipt.message));
            }
        }
        let snapshot = client
            .snapshot()
            .map_err(|e| format!("initial snapshot: {e}"))?
            .snapshot
            .ok_or_else(|| "host returned no initial snapshot".to_string())?;
        Ok(Self::from_snapshot(home, Viewer::start(client)?, snapshot, smoke))
    }

    fn from_snapshot(home: PathBuf, client: Viewer, snapshot: Snapshot, smoke: Option<Smoke>) -> Self {
        let state = snapshot.state.clone();
        let mut ui = Self {
            home,
            client,
            snapshot,
            state,
            all_models: Vec::new(),
            models: Vec::new(),
            disabled_models: HashMap::new(),
            efforts: Vec::new(),
            connected: false,
            busy: false,
            stopping: false,
            status: "Подключено к host".into(),
            process_label: String::new(),
            process_text: String::new(),
            permissions: Vec::new(),
            context_used: 0,
            context_size: 0,
            expanded_work: HashSet::new(),
            navigation_collapsed: HashSet::new(),
            last_session: None,
            draft_dirty: false,
            pending: HashMap::new(),
            provider_switches: HashMap::new(),
            prepared: HashSet::new(),
            inspect_inflight: HashMap::new(),
            activity_inflight: false,
            pending_inputs: HashSet::new(),
            queued_submits: HashMap::new(),
            queued_corrections: HashMap::new(),
            last_inspect_at: HashMap::new(),
            last_activity_at: Instant::now(),
            catalogue_pinned: false,
            view_commands: HashSet::new(),
            view_barrier_seq: 0,
            view_wait_snapshot: false,
            inspected_sessions: HashMap::new(),
            session_projects: HashMap::new(),
            close_requested: None,
            continue_requests: HashMap::new(),
            prepared_contexts: HashMap::new(),
            body_reader: reader::BodyReader::default(),
            native_completions: HashMap::new(),
            archive_report: None,
            archive_dialog_target: None,
            queued_config_changes: HashMap::new(),
            submit_config_basis: HashMap::new(),
            send_receipts: HashMap::new(),
            turn_receipts: HashMap::new(),
            project_requests: HashMap::new(),
            project_selection_wait: None,
            draft_save_at: Instant::now(),
            last_history_refresh: Instant::now(),
            last_feed_sig: 0,
    last_rule: HashMap::new(),
    pending_memory_target: None,
    optional_memory_requests: HashSet::new(),
    pending_corrections: HashMap::new(),
    correction_mode: None,
    terminals: HashMap::new(),
    terminal_open: false,
    terminal_background: false,
    pending_terminal_mutation: None,
    pending_terminal_verify: None,
    journal_refresh_inflight: HashMap::new(),
    pending_journal_terminal: None,
    pending_window_close: None,
    window_close_acked: false,
    terminal_status: String::new(),
    terminal_endpoint: String::new(),
    terminal_thread: String::new(),
    terminal_session: String::new(),
    terminal_host_epoch: 0,
    terminal_contract: TerminalContract::default(),
    pending_terminal_open: None,
    pending_terminal_remote: None,
    pending_terminal_return: None,
    terminal_return_failure: None,
    pending_terminal_retry: None,
    terminal_snapshot_request: None,
    terminal_snapshot_at: Instant::now(),
    terminal_resize_pending: None,
    terminal_size: (0, 0),
    pending_terminal_writes: HashSet::new(),
    terminal_input_queue: HashMap::new(),
    terminal_write_targets: HashMap::new(),
    pending_stop_requests: HashMap::new(),
    release_passport: None,
    release_diagnostics_ready: false,
    stop_notice: None,
    pending_emergency: None,
    emergency: None,
    directory: None,
            suggested_page: None,
            requested_local_page: None,
            force_scroll: false,
            read_history: false,
            catalogue_asked: false,
            startup_session_request: None,
            initial_focus_pending: true,
            desk: desk::Desk::new(),
            smoke,
        };
        ui.apply_snapshot(ui.snapshot.clone());
        ui
    }

    fn active(&self) -> Option<&fractal_execution::Session> {
        let id = self.active_id()?;
        self.state.session(&id).or_else(|| self.inspected_sessions.get(&id))
    }
    fn active_mut(&mut self) -> Option<&mut fractal_execution::Session> {
        let id = self.active_id()?;
        if self.state.session(&id).is_some() { self.state.session_mut(&id) } else { self.inspected_sessions.get_mut(&id) }
    }
    fn provider(&self) -> String {
        self.active().map(|s| s.provider.clone()).filter(|provider| !provider.is_empty()).unwrap_or_else(|| self.state.last_provider.clone())
    }
    fn active_id(&self) -> Option<String> {
        if self.desk.view_is_ready() { self.desk.selected.clone() } else { self.state.active_session.clone() }
    }

    fn missing_native_binding(&self) -> Option<(String, String)> {
        let id = self.active_id()?;
        let session = self.state.session(&id)?;
        if session.provider != "codex" || session.context_lost_reason != "codex_rollout_missing" {
            return None;
        }
        let thread = session.native_session_id.as_ref().filter(|value| !value.is_empty())?;
        Some((id, thread.clone()))
    }

    fn recheck_native(&mut self) {
        let Some((id, thread)) = self.missing_native_binding() else { return; };
        let request = self.command(desk::OP_SESSION_PREPARE, serde_json::json!({"session_id": id}),
            serde_json::json!({"recheck_native_id": thread}));
        self.status = match request {
            Ok(_) => "Запрошена проверка прежнего адреса Codex.".into(),
            Err(reason) => format!("Не удалось запросить проверку: {reason}"),
        };
    }

    fn restart_native(&mut self, session: String, thread: String) {
        if !self.missing_native_binding().is_some_and(|(active, expected)| active == session && expected == thread) {
            self.status = "Вкладка или привязка изменились. Откройте подтверждение в нужной беседе.".into();
            return;
        }
        let command = self.command(fractal_execution::protocol::OP_SESSION_RESTART_NATIVE,
            serde_json::json!({"session_id": session}),
            serde_json::json!({"expected_native_id": thread, "confirm_new_context": true}));
        self.status = match command {
            Ok(_) => "Запрошено новое продолжение в этой вкладке.".into(),
            Err(reason) => format!("Не удалось запросить продолжение: {reason}"),
        };
    }

    fn current_offer(&self, selected: Option<&str>) -> DelegationOffer {
        let Some(session) = selected.and_then(|id| self.state.session(id)) else {
            return DelegationOffer::default();
        };
        let Some(offer) = session.delegation_proposal.as_ref() else {
            return DelegationOffer::default();
        };
        let current = session.provider == "codex"
            && session.native_session_id.as_deref() == Some(offer.native_thread_id.as_str())
            && session.context_generation == offer.context_generation
            && session.config_revision == offer.config_revision
            && self.state.project_of_session(&session.id).is_some_and(|p| p.id == offer.project_id);
        let pending = current && offer.status == "pending";
        let held = self.session_is_busy(&session.id) || self.desk.runtime_face(&session.id, self.client.host_epoch)
            .is_some_and(|runtime| runtime.scope_hold_reason.is_some());
        let stage = match offer.status.as_str() {
            "pending" if !current => "предложение относится к прежней привязке",
            "pending" if held => "выдача ожидает освобождения основного",
            "pending" => "предложение поручения",
            "issuing" => "идёт выдача поручения",
            "issued" => "поручение выдано",
            "declined" => "предложение отклонено",
            "stale" => "условия предложения изменились",
            _ => "исход выдачи не подтверждён",
        };
        DelegationOffer {
            id: offer.id.clone().into(),
            goal: offer.goal.clone().into(),
            criteria: offer.criteria.clone().into(),
            project: offer.project_root.clone().into(),
            stage: stage.into(),
            can_issue: pending && !held,
            can_decline: pending,
        }
    }

    fn decide_proposal(&mut self, proposal_id: &str, decision: &str) {
        let Some(session) = self.active_id() else { return; };
        let offer = self.current_offer(Some(&session));
        let allowed = match decision {
            "issue" => offer.can_issue,
            "decline" => offer.can_decline,
            _ => false,
        };
        if !allowed || offer.id.is_empty() || offer.id != proposal_id {
            self.status = "Условия поручения изменились. Проверьте предложение в исходной беседе.".into();
            return;
        }
        let mut payload = serde_json::json!({"proposal_id": proposal_id, "decision": decision});
        if let Some(passport) = self.issued_passport() {
            payload["passport"] = passport;
        }
        if let Err(reason) = self.command(fractal_execution::protocol::OP_WORK_PROPOSAL_DECIDE, serde_json::json!({"session_id": session}), payload) {
            self.status = reason;
        }
    }

    /// The address the window itself verified in the settings screen. It is part
    /// of the decision, not of any caller's request: a card issued without a
    /// verified passport simply carries no address.
    fn issued_passport(&self) -> Option<serde_json::Value> {
        let address = self.release_passport.as_ref()?;
        Some(serde_json::json!({
            "path": address.path,
            "sha256": address.sha256,
            "source": address.source,
        }))
    }

    fn selected_project_id(&self) -> Option<String> {
        let Some(id) = self.active_id() else { return self.desk.selected_project.clone(); };
        self.session_projects.get(&id).cloned().unwrap_or_else(|| {
            self.state.project_of_session(&id).map(|project| project.id.clone())
        })
    }

    fn session_is_busy(&self, id: &str) -> bool {
        let in_flight = self.state.session(id).or_else(|| self.inspected_sessions.get(id)).is_some_and(|session| session.in_flight.is_some());
        let pending_send = self.pending.iter().any(|(request, source)| {
            self.pending_inputs.contains(request) && source.as_ref().is_some_and(|(session_id, _)| session_id == id)
        });
        let runtime_busy = self.desk.runtime_face(id, self.client.host_epoch).is_some_and(|runtime| runtime.busy);
        in_flight || runtime_busy || pending_send || self.queued_submits.contains_key(id) || self.desk.sends.values().any(|capture| capture.session_id == id)
    }

    fn held_stop_attempt(&self, id: &str) -> Option<&str> {
        let runtime = self.desk.runtime_face(id, self.client.host_epoch)?;
        if runtime.actor_pinned != Some(true)
            || runtime.actor_id.as_deref().is_none_or(str::is_empty) { return None; }
        let connection = runtime.connection_epoch?;
        let outcome = runtime.outcome.as_ref()?;
        if outcome.connection_epoch != Some(connection) || outcome.attempt_id.is_empty() { return None; }
        Some(&outcome.attempt_id)
    }

    fn apply_snapshot(&mut self, mut snapshot: Snapshot) -> bool {
        if snapshot.host_epoch != self.snapshot.host_epoch {
            for switch in self.provider_switches.values_mut().filter(|switch| switch.pending()) {
                *switch = ProviderSwitch::Unconfirmed("Соединение с host сменилось. Исполнитель этой беседы требует сверки.".into());
            }
            self.stop_notice = None;
            self.pending_stop_requests.clear();
            self.pending_memory_target = None;
            self.optional_memory_requests.clear();
            self.pending_terminal_mutation = None;
            self.pending_terminal_verify = None;
            self.pending_terminal_retry = None;
            self.journal_refresh_inflight.clear();
            self.pending_journal_terminal = None;
            if self.pending_terminal_open.is_some() {
                // The prepared request belongs to the previous host epoch. A
                // new host must not receive its late lease or inspect.
                self.abandon_terminal_open("Host epoch сменился; открытие native TUI отменено, draft сохранён");
            }
            if self.pending_window_close.take().is_some() {
                self.window_close_acked = true;
            }
            self.status = "Host epoch сменился; viewer reattach без native replay".into();
            self.connected = false;
            return false;
        }
        if snapshot.seq < self.snapshot.seq {
            return false;
        }
        let follows_host_status = self.status.is_empty() || self.status == self.snapshot.status_line;
        let previous_session = self.last_session.clone();
        self.overlay_observed_sessions(&mut snapshot);
        self.desk.adopt_view(
            snapshot.state.presentation.revision,
            &snapshot.state.presentation.open_sessions,
            snapshot.state.presentation.selected_session.clone(),
            snapshot.state.presentation.selected_project.clone(),
        );
        if let Some((project, edit, seq)) = self.project_selection_wait.clone() {
            if self.desk.view_edit() != edit { self.project_selection_wait = None; }
            else if snapshot.seq >= seq && snapshot.state.active_project.as_ref() == Some(&project) {
                self.desk.selected_project = Some(project.clone());
                self.desk.selected = snapshot.state.active_session.clone().filter(|id| {
                    snapshot.state.project_of_session(id).is_none_or(|owner| owner.id == project)
                });
                if let Some(id) = self.desk.selected.clone() { self.desk.open_tab(&id); }
                self.desk.mark_view_dirty();
                self.project_selection_wait = None;
                self.status = "Проект открыт. Разговор можно выбрать в журнале или создать кнопкой +.".into();
            }
        }
        for session in snapshot.state.iter_sessions() {
            let stop_cleared = self.stop_notice.as_ref()
                .is_some_and(|notice| stop_notice_terminal(notice, session));
            if stop_cleared {
                if let Some(notice) = self.stop_notice.take() {
                    if self.status == notice.message {
                        self.status = if snapshot.status_line.is_empty() {
                            "Stop: native terminal outcome этого attempt получен".into()
                        } else {
                            snapshot.status_line.clone()
                        };
                    }
                }
            }
            let previous = self.snapshot.state.session(&session.id);
            if previous.is_some_and(|prior| prior.provider != session.provider) {
                // Native choices for the previous binding cannot describe the next turn.
                self.desk.model_catalogs.remove(&session.id);
                self.desk.commands.remove(&session.id);
                self.desk.config.remove(&session.id);
                self.desk.note_observed_config(&session.id, session.config_revision, &session.model, &session.effort);
                if let Some(row) = self.desk.sessions.iter_mut().find(|row| row.id == session.id) {
                    row.provider.clone_from(&session.provider);
                }
            }
            let terminal = session.last_outcome.as_ref().map(|outcome| (&outcome.attempt_id, &outcome.state));
            let previous_terminal = previous.and_then(|item| item.last_outcome.as_ref()).map(|outcome| (&outcome.attempt_id, &outcome.state));
            if previous.is_some_and(|item| item.in_flight != session.in_flight) || terminal != previous_terminal {
                self.desk.refresh_history_tail(&session.id);
                if terminal != previous_terminal && terminal.is_some() && self.active_id().as_deref() == Some(session.id.as_str())
                    && (self.status.starts_with("Сохраняю точный черновик перед отправкой")
                        || self.status.starts_with("Ожидаю подтверждение host;")) {
                    self.status.clear();
                }
            }
            self.observe_switch_binding(&session.id, &session.provider, session.native_session_id.is_some());
        }
        self.snapshot = snapshot;
        for (session, runtime) in &self.snapshot.runtime {
            if runtime.host_epoch == self.client.host_epoch {
                self.desk.observe_runtime(session, runtime.clone());
            }
        }
        self.state = self.snapshot.state.clone();
        if self.view_commands.is_empty() && self.snapshot.seq >= self.view_barrier_seq { self.view_wait_snapshot = false; }
        if self.desk.view_is_ready() { self.state.active_session = self.desk.selected.clone(); }
        if self.active_id().is_none() { self.state.active_project = self.desk.selected_project.clone(); }
        let active = self.active_id();
        self.all_models = active
            .as_ref()
            .and_then(|id| self.snapshot.catalogs.get(id))
            .map(|c| c.models.clone())
            .unwrap_or_default();
        self.models = self.active_models_for(active.as_deref());
        let selected_model = active.as_deref().and_then(|id| self.state.session(id)).map(|session| session.model.as_str()).unwrap_or("");
        self.efforts = efforts_for_model(&self.all_models, selected_model);
        let ctx = active.as_ref().and_then(|id| self.snapshot.contexts.get(id)).cloned().unwrap_or_default();
        self.context_used = ctx.used;
        self.context_size = ctx.size;
        self.connected = active.as_ref().map(|id| self.snapshot.connected_sessions.contains(id)).unwrap_or(false);
        self.busy = active.as_deref().is_some_and(|id| self.session_is_busy(id));
        self.permissions = self
            .snapshot
            .permissions
            .iter()
            .filter(|p| Some(&p.session_id) == active.as_ref())
            .cloned()
            .collect();
        self.process_label = self.snapshot.process_label.clone();
        self.process_text = self.snapshot.process_text.clone();
        if active != previous_session {
            self.last_session = active;
            self.draft_dirty = !self.desk.dirty_sessions().is_empty();
        }
        self.stopping = self.active_id().is_some_and(|id| self.desk.stop_pending(&id));
        // Follow observed host status, including its removal, while preserving
        // an independent local consumer notice until its own receipt arrives.
        if follows_host_status || self.status.is_empty() {
            self.status = self.snapshot.status_line.clone();
        }
        true
    }

    fn overlay_observed_sessions(&mut self, snapshot: &mut Snapshot) {
        let ids: Vec<String> = snapshot.state.projects.iter()
            .flat_map(|project| project.sessions.iter().map(|session| session.id.clone()))
            .chain(snapshot.state.unbound_sessions.iter().map(|session| session.id.clone()))
            .collect();
        for id in ids {
            let Some(session) = snapshot.state.session_mut(&id) else { continue; };
            let draft_revision = session.draft_revision;
            let host_draft = session.draft.clone();
            let config_revision = session.config_revision;
            let model = session.model.clone();
            let effort = session.effort.clone();
            self.desk.bind_host_draft(&id, &host_draft, draft_revision);
            self.desk.note_observed_config(&id, config_revision, &model, &effort);
            if let Some(local) = self.desk.composer(&id) {
                if local != session.draft { session.draft = local.to_string(); }
            }
        }
    }

    fn command(&mut self, op: &str, target: Value, mut payload: Value) -> Result<String, String> {
        let source = target.get("session_id").and_then(Value::as_str)
            .or_else(|| payload.get("from_session").and_then(Value::as_str))
            .or(self.state.active_session.as_deref())
            .and_then(|id| self.state.session(id).or_else(|| self.inspected_sessions.get(id))
                .map(|s| (s.id.clone(), self.desk.composer(id).unwrap_or(&s.draft).to_string())));
        let req = CommandEnvelope {
            protocol: PROTOCOL,
            kind: "command".into(),
            request_id: new_id("win"),
            op: op.into(),
            target,
            payload,
            expected_seq: None,
            expected_epoch: Some(self.client.host_epoch),
        };
        let id = req.request_id.clone();
        self.client.send(req)?;
        if matches!(op, OP_SESSION_SELECT | OP_SESSION_CLOSE | OP_SESSION_CREATE | OP_PROJECT_ENSURE | desk::OP_PROJECT_CREATE) {
            self.view_commands.insert(id.clone());
            self.view_wait_snapshot = true;
        }
        if matches!(op, OP_CHAT_SEND | OP_WORK_START) {
            self.pending_inputs.insert(id.clone());
            let target_session = source.as_ref().map(|(session_id, _)| session_id.as_str());
            if target_session.is_some_and(|session_id| Some(session_id) == self.state.active_session.as_deref()) {
                self.busy = true;
            }
        }
        self.pending.insert(id.clone(), source);
        Ok(id)
    }

    fn poll_host(&mut self) -> bool {
        let mut changed = false;
        for event in self.client.replies() {
            // The input can finish after the user has switched tabs. Its receipt
            // still updates the original draft/config, but its label belongs to that tab.
            let background_input = match event.command.op.as_str() {
                OP_CHAT_SEND | OP_CHAT_CONFIG | OP_CHAT_PERMISSION | desk::OP_NATIVE_COMMAND | desk::OP_ATTACHMENT_REMOVE =>
                    event.command.target.get("session_id").or_else(|| event.command.payload.get("session_id"))
                        .and_then(Value::as_str).filter(|id| Some(*id) != self.active_id().as_deref())
                        .map(|session| (session.to_owned(), self.status.clone())),
                _ => None,
            };
            let refused = event.result.as_ref().map_or(true, |r| r.receipt.outcome != "accepted");
            let provider_receipt = event.command.op == OP_SESSION_SWITCH_PROVIDER;
            let optional_memory = self.optional_memory_requests.contains(&event.command.request_id);
            let inactive_attachment = event.command.op == desk::OP_ATTACHMENT_PREPARE
                && event.command.target.get("session_id").and_then(Value::as_str) != self.active_id().as_deref();
            if self.view_commands.remove(&event.command.request_id) {
                if let Ok(reply) = &event.result { self.view_barrier_seq = self.view_barrier_seq.max(reply.receipt.seq); }
            }
            self.pending_inputs.remove(&event.command.request_id);
            let source = self.pending.remove(&event.command.request_id).flatten();
            match event.result {
                Ok(reply) => {
                    if event.command.op == fractal_execution::protocol::OP_HISTORY {
                        if self.body_reader.owns_request(&event.command.request_id) {
                            if reply.receipt.outcome == "accepted" {
                                if let Err(error) = self.body_reader.accept(&event.command.request_id, &reply.receipt.result) { self.status = error; }
                            } else {
                                self.body_reader.fail(&event.command.request_id, &reply.receipt.code, &reply.receipt.message);
                            }
                        } else { let _ = self.desk.observe_history(&contract_reply(&reply)); }
                        self.last_feed_sig = 0;
                    } else {
                        self.route_contract(&event.command, &reply);
                    }
                    let accepted = reply.receipt.outcome == "accepted";
                    if accepted && event.command.op == OP_CHAT_SEND && self.pending_inputs.is_empty()
                        && self.status.starts_with("Ожидаю подтверждение host;") {
                        self.status.clear();
                    }
                    if reply.receipt.outcome == "unknown" && !optional_memory && !inactive_attachment && !provider_receipt {
                        self.status = format!("Исход неизвестен ({}); повтора нет", reply.receipt.code);
                    }
                    let _ = source;
                    if let Some(snapshot) = reply.snapshot { self.apply_snapshot(snapshot); }
                    if optional_memory || inactive_attachment || provider_receipt {
                        self.optional_memory_requests.remove(&event.command.request_id);
                        changed = true;
                        continue;
                    }
                    if !self.desk.last_notice.is_empty() {
                        self.status = self.desk.last_notice.clone();
                        self.desk.last_notice.clear();
                    } else if !accepted {
                        self.status = format!("{}: {}", reply.receipt.code, reply.receipt.message);
                    } else if self.status.is_empty() {
                        self.status = reply.receipt.message.clone();
                    }
                }
                Err(error) => {
                    let mut receipt = fractal_execution::CommandReceipt::rejected(
                        &event.command.request_id, &event.command.op, self.snapshot.seq,
                        "ipc_unknown", "Нет подтверждения host; необходима сверка",
                    );
                    receipt.outcome = "unknown".into();
                    let reply = fractal_execution::protocol::WireReply {
                        protocol: PROTOCOL, kind: "reply".into(), snapshot_seq: self.snapshot.seq,
                        receipt, snapshot: None,
                    };
                    if event.command.op == fractal_execution::protocol::OP_HISTORY {
                        if self.body_reader.owns_request(&event.command.request_id) {
                            self.body_reader.fail(&event.command.request_id, "ipc_unknown", "Чтение не подтверждено; повтор чтения доступен без запроса модели");
                        } else { let _ = self.desk.observe_history(&contract_reply(&reply)); }
                    } else {
                        self.route_contract(&event.command, &reply);
                    }
                    if optional_memory || inactive_attachment || provider_receipt {
                        self.optional_memory_requests.remove(&event.command.request_id);
                        changed = true;
                        continue;
                    }
                    self.status = format!("IPC исход неизвестен; автоматического повтора эффекта нет: {}", short_chars(&error, 260));
                }
            }
            if let Some((origin, previous_status)) = background_input {
                if Some(origin.as_str()) != self.active_id().as_deref() {
                    let notice = std::mem::replace(&mut self.status, previous_status);
                    self.desk.last_notice.clear();
                    if refused && event.command.expected_epoch == Some(self.client.host_epoch) {
                        self.desk.defer_input_notice(&origin, self.client.host_epoch, notice);
                    }
                }
            }
            if self.startup_session_request.as_deref() == Some(event.command.request_id.as_str()) {
                self.startup_session_request = None;
            }
            self.optional_memory_requests.remove(&event.command.request_id);
            changed = true;
        }
        if let Some(snapshot) = self.client.snapshot() {
            changed |= self.apply_snapshot(snapshot);
        }
        self.flush_config_changes();
        self.flush_queued_submits();
        // A refused admission is known-not-sent; retry it in order once the
        // control lane has room. Admitted/unknown bytes are never retried here.
        let queued_sessions: Vec<String> = self.terminal_input_queue.keys().cloned().collect();
        for session in queued_sessions { self.pump_terminal_input(&session); }
        if self.draft_save_at.elapsed() >= Duration::from_millis(450) {
            self.draft_save_at = Instant::now();
            let dirty = self.desk.dirty_sessions();
            for (id, text) in dirty {
                if !self.queued_submits.contains_key(&id) { self.flush_draft(&id, &text); }
            }
            self.draft_dirty = !self.desk.dirty_sessions().is_empty();
        }
        if self.client.is_closed() {
            self.connected = false;
            self.status = "Host endpoint закрыт; viewer больше не attached. Перезапустите окно для reattach.".into();
            changed = true;
        }
        if self.read_history {
            self.pump_history();
            if !self.catalogue_asked {
                self.catalogue_asked = true;
                self.refresh_catalogue();
            }
            self.reconcile_selected();
        }
        self.save_view();
        changed
    }

    fn flush_draft(&mut self, id: &str, text: &str) {
        let intent = match self.desk.draft_intent(id, text) {
            Ok(intent) => intent,
            Err(error) => { self.status = error; return; }
        };
        let req = CommandEnvelope {
            protocol: PROTOCOL,
            kind: "command".into(),
            request_id: new_id("draft"),
            op: intent.op,
            target: intent.target,
            payload: intent.payload,
            expected_seq: None,
            expected_epoch: Some(self.client.host_epoch),
        };
        self.desk.note_draft_send(req.request_id.clone(), id, text);
        match self.client.send(req.clone()) {
            Ok(()) => {
                self.pending.insert(req.request_id, Some((id.to_string(), text.to_string())));
                self.desk.mark_draft_queued(id, text);
            }
            Err(error) => {
                self.desk.draft_enqueue_failed(&req.request_id);
                self.status = format!("Черновик не поставлен в очередь: {error}");
            }
        }
    }

    fn shift_history(&mut self, earlier: bool) {
        let Some(session_id) = self.active_id() else { return; };
        let intent = if earlier { self.desk.read_earlier(&session_id) } else { self.desk.read_later(&session_id) };
        let Some(intent) = intent else {
            self.status = "Для этого диапазона продолжения нет. Ход модели не запрашивается.".into();
            return;
        };
        let request_id = new_id("hist");
        let req = CommandEnvelope {
            protocol: PROTOCOL,
            kind: "command".into(),
            request_id: request_id.clone(),
            op: intent.op,
            target: intent.target,
            payload: intent.payload,
            expected_seq: None,
            expected_epoch: Some(self.client.host_epoch),
        };
        match self.client.send(req) {
            Ok(()) => {
                self.desk.arm_history(&request_id, &session_id);
                self.force_scroll = false;
                self.status = "Читаю соседний диапазон истории. Это не Prompt.".into();
            }
            Err(error) => self.status = format!("Чтение диапазона не поставлено: {}", short_chars(&error, 180)),
        }
    }

    fn open_body_reader(&mut self, ordinal: &str) {
        let Some(session) = self.active_id() else { self.status = "Сначала выберите сессию в журнале".into(); return; };
        let Some(index) = ordinal.trim().parse::<usize>().ok().and_then(|value| value.checked_sub(1)) else {
            self.status = "Номер сообщения должен быть целым числом от 1".into(); return;
        };
        match self.body_reader.open(&session, index) {
            Ok(request) => self.send_reader_request(request),
            Err(error) => self.status = error,
        }
    }

    fn send_reader_request(&mut self, request: reader::ReadRequest) {
        let request_id = new_id("reader");
        let command = CommandEnvelope {
            protocol: PROTOCOL, kind: "command".into(), request_id: request_id.clone(),
            op: fractal_execution::protocol::OP_HISTORY.into(),
            target: serde_json::json!({"session_id":request.session_id}), payload: request.payload.clone(),
            expected_seq: None, expected_epoch: Some(self.client.host_epoch),
        };
        match self.client.send(command) {
            Ok(()) => { if let Err(error) = self.body_reader.bind(request_id, request) { self.status = error; } }
            Err(error) => self.body_reader.queue_failed(&request, &error),
        }
    }

    fn step_reader(&mut self, action: i32) {
        let request = match action {
            -2 => self.body_reader.previous_message(), -1 => self.body_reader.previous_range(),
            1 => self.body_reader.next_range(), 2 => self.body_reader.next_message(),
            _ => self.body_reader.retry(),
        };
        if let Some(request) = request { self.send_reader_request(request); }
    }

    fn pump_history(&mut self) {
        let Some(session_id) = self.active_id() else { return; };
        if self.body_reader.session_id() == Some(session_id.as_str()) { return; }
        if self.session_is_busy(&session_id) && self.last_history_refresh.elapsed() >= Duration::from_millis(400) {
            self.last_history_refresh = Instant::now();
            self.desk.refresh_history_tail(&session_id);
        }
        let Some(intent) = self.desk.next_history(&session_id) else { return; };
        let request_id = new_id("hist");
        let req = CommandEnvelope {
            protocol: PROTOCOL,
            kind: "command".into(),
            request_id: request_id.clone(),
            op: intent.op,
            target: intent.target,
            payload: intent.payload,
            expected_seq: None,
            expected_epoch: Some(self.client.host_epoch),
        };
        match self.client.send(req) {
            Ok(()) => self.desk.arm_history(&request_id, &session_id),
            Err(error) => {
                self.desk.clear_history_inflight(&session_id);
                self.status = format!("Чтение истории не поставлено в очередь: {}", short_chars(&error, 180));
            }
        }
    }

    fn refresh_catalogue(&mut self) {
        self.catalogue_pinned = false;
        self.desk.release_activity_hold();
        self.last_activity_at = Instant::now();
        self.ask_page("sessions", self.desk.list_sessions_intent(None, None), false);
        self.ask_page("projects", self.desk.list_projects_intent(None), false);
        self.ask_page("activity", self.desk.activity_query(None), false);
    }

    fn ask_page(&mut self, kind: &str, intent: desk::Intent, append: bool) {
        self.ask_page_mode(kind, intent, append, false);
    }

    fn ask_page_mode(&mut self, kind: &str, intent: desk::Intent, append: bool, retain: bool) {
        if kind == "activity" {
            let session = intent.payload.get("session_id").and_then(Value::as_str).filter(|session| !session.is_empty()).map(str::to_string);
            self.desk.note_activity_filter(session);
        }
        let generation = self.desk.begin_page(kind);
        match desk::admit(&intent, PROTOCOL) {
            Ok(intent) => match self.command(&intent.op, intent.target.clone(), intent.payload.clone()) {
                Ok(request_id) => {
                    self.desk.note_page_mode(request_id, kind, generation, append, retain);
                    if kind == "activity" { self.activity_inflight = true; }
                }
                Err(error) => self.status = error,
            },
            Err(reason) => {
                match kind {
                    "sessions" => self.desk.fail_session_page("withheld", &reason),
                    "projects" => self.desk.fail_project_page("withheld", &reason),
                    _ => self.desk.fail_activity("withheld", &reason),
                }
                self.status = reason;
            }
        }
    }

    fn continue_catalogue(&mut self) {
        self.catalogue_pinned = true;
        if let Ok(intent) = self.desk.continue_sessions() { self.ask_page("sessions", intent, true); }
        if let Ok(intent) = self.desk.continue_projects() { self.ask_page("projects", intent, true); }
        if let Ok(intent) = self.desk.continue_activity() { self.ask_page("activity", intent, true); }
        self.status = "Запрошено продолжение каталога с сохранённым cursor.".into();
    }

    fn route_contract(&mut self, command: &CommandEnvelope, reply: &fractal_execution::protocol::WireReply) {
        let host = contract_reply(reply);
        let session = command.target.get("session_id").and_then(Value::as_str)
            .or_else(|| command.payload.get("session_id").and_then(Value::as_str))
            .unwrap_or("");
        match command.op.as_str() {
            OP_SESSION_SWITCH_PROVIDER => {
                if !matches!(self.provider_switches.get(session), Some(ProviderSwitch::Requested(id)) if id == &host.request_id)
                    || command.request_id != host.request_id || host.op != command.op
                    || command.expected_epoch != Some(self.client.host_epoch) { return; }
                let accepted = host.outcome == "accepted"
                    && host.result.get("session_id").is_none_or(|id| id.as_str() == Some(session))
                    && host.result.get("provider").is_none_or(|id| id.as_str() == Some("dsh"));
                let reason = if host.message.is_empty() { &host.code } else { &host.message };
                let switch = if accepted {
                    ProviderSwitch::AwaitingBinding
                } else if host.outcome == "rejected" {
                    ProviderSwitch::Notice(format!("Не удалось сменить исполнителя: {}", short_chars(reason, 300)))
                } else {
                    // Reconcile an ambiguous receipt before another ordinary Send.
                    let intent = self.desk.inspect_intent(session);
                    self.inspect_inflight.remove(session);
                    self.last_inspect_at.remove(session);
                    if let Ok(request) = self.dispatch_intent(intent) {
                        self.desk.note_inspect(request.clone(), session, false);
                        self.inspect_inflight.insert(session.to_owned(), request);
                        self.last_inspect_at.insert(session.to_owned(), Instant::now());
                    }
                    ProviderSwitch::Unconfirmed(format!("Смена исполнителя не подтверждена: {}", short_chars(reason, 300)))
                };
                self.provider_switches.insert(session.to_string(), switch);
                if let Some(has_native) = self.state.session(session).filter(|row| accepted && row.provider == "dsh")
                    .map(|row| row.native_session_id.is_some()) {
                    self.observe_switch_binding(session, "dsh", has_native);
                }
            }
            fractal_execution::protocol::OP_SESSION_ARCHIVE_INSPECT => {
                let Some((selected, current)) = self.missing_native_binding() else { return };
                if session != selected || command.request_id != host.request_id || host.op != command.op
                    || command.expected_epoch != Some(self.client.host_epoch)
                    || command.payload["expected_native_id"].as_str() != Some(&current) { return; }
                let result = &host.result;
                let verified = result["previous_native_id"].as_str().filter(|old|
                    self.state.session(&selected).is_some_and(|s| s.native_thread_history.iter().any(|id| id == old)));
                let (body, copy) = match (host.outcome.as_str(), result["status"].as_str(), verified) {
                    ("accepted", Some("found"), Some(old)) if result["session_id"] == selected && result["expected_native_id"] == current =>
                        (format!("В архиве профиля Codex найден предыдущий адрес этой вкладки.\n\n{old}\n\nЭто более ранний контекст. В архиве Codex беседу можно найти по этому адресу."), old.to_string()),
                    ("accepted", Some("not_found"), _) => ("В каталоге архива этого профиля нет файла с предыдущим адресом выбранной вкладки.".into(), String::new()),
                    _ => ("Не удалось проверить каталог архива профиля Codex. Наличие прежней беседы неизвестно.".into(), String::new()),
                };
                self.archive_report = Some((selected, current, body, copy));
            }
            desk::OP_SESSION_LIST => self.take_list("sessions", &command.request_id, &host),
            desk::OP_PROJECT_LIST => self.take_list("projects", &command.request_id, &host),
            desk::OP_ACTIVITY_PAGE => {
                self.activity_inflight = false;
                self.take_list("activity", &command.request_id, &host);
            }
            desk::OP_ATTACHMENT_PREPARE => {
                self.desk.observe_attachment(&host);
                if self.active_id().as_deref() == Some(session)
                    && command.expected_epoch.is_none_or(|epoch| epoch == self.client.host_epoch)
                {
                    let id = host.result.get("id").and_then(Value::as_str).unwrap_or("");
                    if let Some(chip) = self.desk.attachments.get(session).and_then(|chips|
                        chips.iter().find(|chip| !id.is_empty() && chip.id == id))
                    {
                        self.status = if chip.state == "staged" {
                            format!("Файл готов: {} · {} байт", chip.name, chip.size_bytes)
                        } else { chip.note.clone() };
                    } else if host.outcome != "accepted" {
                        self.status = format!("Файл не подготовлен: {}", host.message);
                    }
                }
            },
            desk::OP_ATTACHMENT_REMOVE => self.desk.observe_remove(&host),
            desk::OP_SESSION_INSPECT => {
                if self.pending_terminal_retry.as_ref().is_some_and(|retry| retry.request_id == command.request_id) {
                    self.on_terminal_return_retry(command, &host);
                    return;
                }
                let journal_refresh = self.journal_refresh_inflight.remove(&command.request_id);
                if self.pending_terminal_verify.as_ref().is_some_and(|pending| pending.request_id == command.request_id) {
                    self.on_terminal_verify_reply(command, &host);
                    return;
                }
                let expected_inspect = self.inspect_inflight.get(session) == Some(&command.request_id);
                if expected_inspect { self.inspect_inflight.remove(session); }
                let inspected = matches!(self.desk.observe_inspect(session, &host), Ok(true));
                self.on_terminal_inspect(session, &command.request_id, &host);
                let view = if host.outcome == "accepted" {
                    serde_json::from_value::<fractal_execution::presentation::SessionView>(host.result.clone()).ok()
                } else { None };
                self.emergency_inspected(command, &host, view.as_ref());
                if let Some(refresh_session) = journal_refresh {
                    let summary = host.result.get("summary").unwrap_or(&host.result);
                    let alive = summary.get("terminal_alive").and_then(Value::as_bool);
                    let background = summary.get("terminal_background").and_then(Value::as_bool).unwrap_or(false);
                    let terminal_id = summary.get("terminal_id").and_then(Value::as_str).unwrap_or("");
                    if host.outcome == "accepted" {
                        self.desk.set_terminal_state(&refresh_session, terminal_id, alive.unwrap_or(false), background);
                    } else {
                        self.desk.set_terminal_state(&refresh_session, "", false, false);
                    }
                }
                if let Some(view) = &view {
                    // The owned terminal contract has its own session/epoch/
                    // endpoint/generation fence; update it even if the desk
                    // rejects the same view for an unrelated cached terminal
                    // outcome.
                    self.observe_owned_terminal_view(view, &host.result);
                }
                if inspected {
                    if let Some(view) = view {
                        if view.summary.id == session {
                            if expected_inspect && matches!(self.provider_switches.get(session), Some(ProviderSwitch::Unconfirmed(_))) {
                                if view.summary.provider == "dsh" {
                                    self.provider_switches.insert(session.to_owned(), ProviderSwitch::AwaitingBinding);
                                } else {
                                    self.provider_switches.insert(session.to_owned(), ProviderSwitch::Notice(format!(
                                        "После сверки для этой беседы выбран {}.", r4::provider_label(&view.summary.provider))));
                                }
                            }
                            if self.state.session(session).is_none_or(|row| row.provider == view.summary.provider) {
                                self.observe_switch_binding(session, &view.summary.provider, !view.terminal.thread_id.is_empty());
                            }
                            self.session_projects.insert(session.to_string(), view.summary.project_id.clone());
                            let native_id = self.state.session(session).or_else(|| self.inspected_sessions.get(session)).and_then(|item| item.native_session_id.clone());
                            let mut item = fractal_execution::Session::new(&view.summary.provider, &view.summary.title);
                            item.id = session.to_string(); item.provider = view.summary.provider;
                            item.title = view.summary.title; item.updated_at = view.summary.updated_at;
                            if item.provider == "dsh" { item.dsh_permission = view.config.requested_mode.clone(); }
                            item.model = view.config.requested_model; item.effort = view.config.requested_effort;
                            item.mode = view.summary.mode; item.draft = view.draft; item.draft_revision = view.draft_revision;
                            item.config_revision = view.config.revision;
                            item.last_sent = view.sent;
                            item.work_id = view.summary.work_id;
                            item.native_session_id = native_id;
                            item.in_flight = if view.runtime.busy { view.runtime.attempt_id } else { None };
                            self.inspected_sessions.insert(session.to_string(), item);
                            self.prune_inspected();
                            if let Some((source, view_edit)) = self.prepared_contexts.remove(session) {
                                self.desk.open_tab(session);
                                if self.active_id().as_deref() == Some(source.as_str()) && self.desk.view_edit() <= view_edit.saturating_add(1) {
                                    self.select_session(session);
                                }
                                self.status = "Контекст продолжения подготовлен и открыт. Запрос модели ещё не отправлен.".into();
                            }
                        }
                    }
                }
            }
            OP_TERMINAL_LEASE => self.on_terminal_lease(command, &host),
            OP_TERMINAL_OPEN => self.on_terminal_remote_open(command, &host, RemoteKind::Open),
            OP_TERMINAL_ATTACH => self.on_terminal_remote_open(command, &host, RemoteKind::Attach),
            OP_TERMINAL_SNAPSHOT => self.on_terminal_snapshot_reply(command, &host),
            OP_TERMINAL_RESIZE => self.on_terminal_resize_reply(command, &host),
            OP_TERMINAL_WRITE => self.on_terminal_write_reply(command, &host),
            OP_TERMINAL_CLOSE => self.on_terminal_close_reply(command, &host),
            OP_TERMINAL_BACKGROUND | OP_TERMINAL_TERMINATE => self.on_terminal_mutation_reply(command, &host),
            OP_WINDOW_CLOSE => self.on_window_close_reply(command, &host),
            desk::OP_VIEWER_SAVE => self.desk.observe_viewer_save(&host),
            "draft.set" => { let _ = self.desk.observe_draft_ack(&host); }
            OP_CHAT_SEND => {
                // Bind the immutable send basis to the accepted attempt id. A
                // rejected/unknown reply drops it; it is not reused for another
                // send and the current composer selection never overwrites it.
                if let Some((model, effort)) = self.send_receipts.remove(&command.request_id) {
                    if host.outcome == "accepted" && !session.is_empty() {
                        let attempt = host.result.get("attempt_id").and_then(Value::as_str).unwrap_or("");
                        if !attempt.is_empty() {
                            self.turn_receipts.insert(format!("{session}/{attempt}"), (model, effort));
                        }
                    }
                }
                let _ = self.desk.observe_send(&host);
                let pending = self.pending_corrections.remove(&command.request_id);
                let mut correction_dispatched = false;
                if let Some((session_id, instruction, target)) = pending {
                    if host.outcome == "accepted" {
                        let origin = host.result.get("origin_id").and_then(Value::as_str).unwrap_or("");
                        let attempt = host.result.get("attempt_id").and_then(Value::as_str).unwrap_or("");
                        if origin.is_empty() || attempt.is_empty() {
                            self.status = "Поправка не отправлена: host не вернул accepted origin/attempt".into();
                        } else {
                            let _ = self.command(
                                OP_MEMORY_RULE,
                                serde_json::json!({"session_id": session_id}),
                                serde_json::json!({
                                    "user_text": "",
                                    "origin_id": origin,
                                    "expected_attempt_id": attempt,
                                    "change": {"kind": "correct", "target": target, "instruction": instruction},
                                }),
                            );
                            correction_dispatched = true;
                            self.status = format!(
                                "Поправка привязана к принятой реплике; commit r{} ожидается в этой истории",
                                target.revision
                            );
                        }
                    } else {
                        self.status = "Поправка не применена: Send отклонён; правило не изменено, прежняя реплика не привязана".into();
                    }
                }
                // A tab that received the rule from another source history
                // learns the exact address from the host, not from a guessed row.
                if host.outcome == "accepted" && !correction_dispatched && !session.is_empty() {
                    // Refresh the rule address after each accepted ordinary
                    // reply. The correction transition must address a rule this
                    // history actually received, not a guessed prior row.
                    self.refresh_optional_memory_state(session);
                }
            }
            OP_MEMORY_STATE => {
                if self.pending_memory_target.as_ref().is_some_and(|pending| pending.request_id == command.request_id) {
                    self.on_memory_target_state(command, &host);
                    return;
                }
                if command.expected_epoch.is_some_and(|epoch| epoch != self.client.host_epoch) {
                    return;
                }
                let prior_status = self.optional_memory_requests.contains(&command.request_id).then(|| self.status.clone());
                if prior_status.is_some() && host.outcome != "accepted" { self.last_rule.remove(session); }
                if host.outcome == "accepted" {
                    if host.result.get("kind").and_then(Value::as_str) == Some("rule") {
                        let revisions: Vec<fractal_execution::handoff::E1Revision> = host.result
                            .get("revisions").and_then(Value::as_array).map(|items| {
                                items.iter().filter_map(|item| serde_json::from_value(item.clone()).ok()).collect()
                            }).unwrap_or_default();
                        self.last_rule.remove(session);
                        if let Some(revision) = single_rule_revision(&revisions) {
                            self.status = format!("Правило доступно: r{}", revision.revision);
                            self.last_rule.insert(session.to_string(), revision);
                        } else if revisions.is_empty() {
                            self.status = "Правило в памяти не найдено; /remember <инструкция> | <условие> | <исключения>".into();
                        } else {
                            // The current memory seam returns one combined
                            // packet and exact revisions, not per-rule text.
                            // Do not silently pick revisions[0] when several
                            // rules are active; content selection needs the
                            // explicit memory API from Grok via Sol.
                            self.status = format!(
                                "В этой истории несколько действующих правил ({}). Нужен явный выбор по содержанию; API памяти для текста редакций ожидает стык Sol/Grok.",
                                revisions.len()
                            );
                        }
                    } else {
                        self.status = "Правило в памяти не найдено; /remember <инструкция> | <условие> | <исключения>".into();
                    }
                }
                if let Some(status) = prior_status { self.status = status; }
            }
            OP_MEMORY_RULE => {
                if host.outcome == "accepted" {
                    if let Ok(receipt) = serde_json::from_value::<fractal_execution::handoff::E1RuleReceipt>(host.result.clone()) {
                        self.status = format!(
                            "Память: {} · r{}",
                            receipt.status, receipt.revision.revision
                        );
                        // The receipt names the changed revision, not how many
                        // other active rules exist. Re-read the exact packet
                        // state before enabling a correction target.
                        self.last_rule.remove(session);
                        self.refresh_optional_memory_state(session);
                    }
                } else {
                    self.status = format!("Память: {} ({}); повтор не инициирован", host.message, host.code);
                }
            }
            OP_CHAT_CONFIG => self.desk.observe_config(session, &host),
            OP_CHAT_STOP => {
                if let Some(notice) = self.pending_stop_requests.remove(&command.request_id) {
                    if host.outcome != "accepted"
                        && self.stop_notice.as_ref().is_some_and(|active|
                            active.session_id == notice.session_id && active.attempt_id == notice.attempt_id)
                    {
                        self.stop_notice = None;
                    }
                }
                // An accepted Stop receipt is not a terminal outcome. Keep the
                // exact session/attempt notice until that attempt's native
                // terminal snapshot arrives.
                let _ = self.desk.observe_stop(&host);
            }
            desk::OP_SESSION_PREPARE => self.on_terminal_prepare(command, &host),
            desk::OP_SESSION_CONTINUE => {
                let captured = self.continue_requests.remove(&command.request_id);
                self.desk.last_notice = if host.outcome == "accepted"
                    && host.result.get("kind").and_then(Value::as_str) == Some("new_linked")
                    && host.result.get("outcome").and_then(Value::as_str) == Some("context_prepared")
                    && host.result.get("sent").and_then(Value::as_bool) == Some(false)
                {
                    if let (Some(id), Some((source, edit))) = (host.result.get("session_id").and_then(Value::as_str).filter(|id| !id.is_empty()), captured) {
                        self.prepared_contexts.insert(id.to_string(), (source, edit));
                        let intent = self.desk.inspect_intent(id);
                        if let Ok(request_id) = self.dispatch_intent(intent) {
                            self.desk.note_inspect(request_id.clone(), id, false);
                            self.inspect_inflight.insert(id.to_string(), request_id);
                        }
                        "Контекст продолжения подготовлен. Проверяю существующую сессию; модель не запускалась.".into()
                    } else { "Ответ продолжения не содержит подтверждённого контекста; работа не объявлена продолженной.".into() }
                } else if host.outcome == "accepted" {
                    "Host не вернул подготовленный контекст. Продолжение не подтверждено, повтора нет.".into()
                } else if host.outcome == "unknown" {
                    format!("Исход продолжения неизвестен ({}); повтор не отправлен", host.code)
                } else {
                    format!("Продолжение отклонено ({}); автоматического повтора нет", host.code)
                };
            }
            OP_PROJECT_ENSURE | desk::OP_PROJECT_CREATE => {
                if let Some(edit) = self.project_requests.remove(&command.request_id) {
                    if host.outcome == "accepted" {
                        if let Some(project) = host.result.get("project_id").and_then(Value::as_str) {
                            self.project_selection_wait = Some((project.to_string(), edit, reply.receipt.seq));
                        }
                        self.catalogue_asked = false;
                    }
                }
            }
            "session.create" => {
                if host.outcome == "accepted" {
                    if let Some(id) = host.result.get("session_id").and_then(|value| value.as_str()) {
                        self.desk.select_local(id);
                        self.desk.selected_project = command.payload.get("project_id").and_then(Value::as_str).map(str::to_string);
                        self.session_projects.insert(id.to_string(), self.desk.selected_project.clone());
                        self.desk.mark_view_dirty();
                        self.save_view();
                    }
                }
            }
            _ => {}
        }
        self.last_feed_sig = 0;
    }

    fn take_list(&mut self, kind: &str, request_id: &str, host: &desk::HostReply) {
        let Some((append, retain)) = self.desk.take_page(request_id, kind) else { return; };
        if host.outcome != "accepted" {
            match kind {
                "sessions" => self.desk.fail_session_page(&host.code, &host.message),
                "projects" => self.desk.fail_project_page(&host.code, &host.message),
                _ => self.desk.fail_activity(&host.code, &host.message),
            }
            return;
        }
        let result = match kind {
            "sessions" => self.desk.accept_session_page(&host.result, append),
            "projects" => self.desk.accept_project_page(&host.result, append),
            _ if retain && !append => self.desk.accept_activity_retained(&host.result),
            _ => self.desk.accept_activity_page(&host.result, append),
        };
        if let Err(error) = result { self.status = error; }
    }

    fn dispatch_intent(&mut self, intent: desk::Intent) -> Result<String, String> {
        match desk::admit(&intent, PROTOCOL) {
            Ok(intent) => self.command(&intent.op, intent.target.clone(), intent.payload.clone()),
            Err(reason) => {
                self.status = reason.clone();
                Err(reason)
            }
        }
    }

    fn reconcile_selected(&mut self) {
        let selected = self.active_id();
        let mut wanted = self.desk.drafts_needing_reconcile();
        wanted.extend(self.prepared_contexts.keys().cloned());
        wanted.extend(self.desk.side_session.iter().cloned());
        if let Some(id) = &selected { wanted.push(id.clone()); }
        wanted.sort(); wanted.dedup();
        for id in wanted {
            let elapsed = self.last_inspect_at.get(&id).map(Instant::elapsed);
            if !self.inspect_inflight.contains_key(&id) && elapsed.is_none_or(|age| age >= Duration::from_millis(750)) {
            let intent = self.desk.inspect_intent(&id);
            if let Ok(request_id) = self.dispatch_intent(intent) {
                self.desk.note_inspect(request_id.clone(), &id, false);
                self.inspect_inflight.insert(id.clone(), request_id);
                    self.last_inspect_at.insert(id, Instant::now());
                }
            }
        }
        if let Some(id) = selected.filter(|id| self.prepared.insert(id.clone())) {
            let intent = desk::Desk::prepare_intent(&id, true);
            let _ = self.dispatch_intent(intent);
        }
        if !self.catalogue_pinned && !self.activity_inflight && self.last_activity_at.elapsed() >= Duration::from_secs(2) {
            self.last_activity_at = Instant::now();
            let retain = self.desk.activity_holds();
            self.ask_page_mode("activity", self.desk.activity_query(None), false, retain);
        }
    }

    fn save_view(&mut self) {
        if self.view_wait_snapshot || !self.desk.view_should_save() { return; }
        let project = self.selected_project_id();
        let intent = self.desk.viewer_save_intent(project.as_deref());
        if let Ok(request_id) = self.dispatch_intent(intent) { self.desk.note_view_save(request_id); }
    }

    fn draft_changed(&mut self, text: String) {
        let Some(id) = self.active_id() else { return; };
        if self.native_completions.get(&id).is_some_and(|(_, prefix)| !text.starts_with(prefix)) {
            self.native_completions.remove(&id);
        }
        if self.desk.composer(&id) == Some(text.as_str()) && self.active().is_some_and(|session| session.draft == text) {
            return;
        }
        if let Some(session) = self.active_mut() {
            session.draft = text.clone();
            session.updated_at = now_ms();
        }
        self.desk.set_composer(&id, text);
        self.draft_dirty = true;
        self.draft_save_at = Instant::now();
    }

    fn clear_local_draft(&mut self) {
        self.draft_changed(String::new());
    }

    fn begin_close(&mut self) {
        if self.close_requested.is_none() {
            self.close_requested = Some(Instant::now());
            self.window_close_acked = false;
        }
        self.flush_config_changes();
        self.flush_queued_submits();
        for (id, text) in self.desk.dirty_sessions() {
            if !self.queued_submits.contains_key(&id) { self.flush_draft(&id, &text); }
        }
        self.save_view();
        if self.pending_window_close.is_none() && !self.window_close_acked {
            let epoch = self.client.host_epoch;
            match self.command(OP_WINDOW_CLOSE, Value::Null, serde_json::json!({})) {
                Ok(request_id) => {
                    self.pending_window_close = Some(WindowClosePending { request_id, host_epoch: epoch });
                    self.status = "Подтверждаю normal close host; non-background terminals завершатся без диалога".into();
                }
                Err(error) => {
                    self.window_close_acked = true;
                    self.status = format!("Host close intent не отправлен: {}", short_chars(&error, 240));
                }
            }
        } else if self.pending_window_close.is_some() {
            self.status = "Ожидаю bounded window.close receipt; окно закроется после локального сохранения".into();
        }
    }

    fn close_ready(&self) -> bool {
        !self.desk.has_unsaved_drafts() && self.queued_submits.is_empty()
            && self.pending_inputs.is_empty() && self.desk.view_is_saved()
            && self.view_commands.is_empty() && !self.view_wait_snapshot
            && self.queued_config_changes.is_empty() && !self.desk.config.values().any(|face| face.request_inflight)
            && self.window_close_acked && self.pending_window_close.is_none()
    }

    fn on_window_close_reply(&mut self, command: &CommandEnvelope, host: &desk::HostReply) {
        let matches = self.pending_window_close.as_ref().is_some_and(|pending|
            pending.request_id == command.request_id);
        if !matches { return; }
        let pending = self.pending_window_close.take();
        if pending.is_some_and(|pending| pending.host_epoch != self.client.host_epoch) {
            self.terminal_status = "window.close receipt относится к другому host epoch".into();
        }
        self.window_close_acked = true;
        if host.outcome != "accepted" {
            self.status = format!("Host не подтвердил window.close ({}): {}; закрываю по bounded local completion", host.code, host.message);
        } else {
            self.status = "Host принял normal close; non-background terminals завершаются".into();
        }
    }

    fn finish_close(&mut self, ui: &AppWindow) {
        let Some(started) = self.close_requested else { return; };
        if self.close_ready() {
            self.close_requested = None;
            self.pending_window_close = None;
            let _ = ui.hide();
            let _ = slint::quit_event_loop();
        } else if window_close_budget_expired(started.elapsed()) {
            // Drafts/view were already flushed; a wedged host must not trap
            // the window past a bounded normal close.
            self.close_requested = None;
            self.pending_window_close = None;
            let _ = ui.hide();
            let _ = slint::quit_event_loop();
        }
    }

    fn submit(&mut self, text: String) {
        if text.trim().is_empty() {
            return;
        }
        if let Some(id) = self.active_id() {
            if self.provider_switches.get(&id).is_some_and(ProviderSwitch::pending) { return; }
            self.provider_switches.remove(&id);
        }
        if self.correction_mode.is_some()
            && !correction_mode_matches(self.correction_mode.as_ref(), self.active_id().as_deref()) {
            self.correction_mode = None;
        }
        if text.starts_with('/') {
            // A slash command is a fresh explicit action, never a correction
            // reply; `/correct` remains compatible below.
            self.correction_mode = None;
        }
        if text == "/" {
            self.status = "Выберите команду или явно откройте штатный TUI из меню.".into();
            return;
        }
        // Ordinary correction text continues through the normal draft capture,
        // config fence and Send path. send_captured() attaches the typed rule
        // only when that exact request is accepted.
        if text == "/fractal" { self.fractal_submit("/help"); return; }
        if let Some(command) = text.strip_prefix("/fractal ") {
            self.fractal_submit(&format!("/{}", command.trim_start()));
            return;
        }
        if text.starts_with('/') {
            if let Some(session_id) = self.active_id() {
                let native = if let Some((command_id, prefix)) = self.native_completions.get(&session_id)
                    .filter(|(_, prefix)| text.starts_with(prefix)) {
                    self.desk.native_command_intent(&session_id, command_id, text[prefix.len()..].trim()).map(Some)
                } else { self.desk.native_submit(&session_id, &text) };
                match native {
                    Ok(None) => { self.fractal_submit(&text); return; }
                    Ok(Some(intent)) => {
                        if let Err(error) = self.dispatch_intent(intent) {
                            self.status = error;
                        } else {
                            self.status = "Native-команда отправлена выбранной сессии. Подстановка сама команду не исполняет.".into();
                        }
                        return;
                    }
                    Err(error) => { self.status = error; return; }
                }
            }
            self.fractal_submit(&text);
            return;
        }
        if text.chars().count() > MAX_PROMPT_CHARS {
            self.status = "Слишком длинный ввод; текст сохранён".into();
            return;
        }
        let Some(session) = self.active().cloned() else {
            self.status = "Нет активной сессии".into();
            return;
        };
        if self.session_is_busy(&session.id) {
            self.status = "Эта сессия занята; ввод сохранён. Другие вкладки можно читать.".into();
            return;
        }
        if session.is_work() {
            self.status = "Coordinated session не принимает обычный второй input".into();
            return;
        }
        let config_revision = match self.desk.known_config_revision(&session.id) {
            Some(revision) => revision,
            None => {
                self.status = "Ревизия параметров неизвестна. Отправка не подставляет 0.".into();
                let intent = self.desk.inspect_intent(&session.id);
                if let Ok(request_id) = self.dispatch_intent(intent) {
                    self.desk.note_inspect(request_id.clone(), &session.id, false);
                    self.inspect_inflight.insert(session.id.clone(), request_id);
                }
                return;
            }
        };
        let capture = match self.desk.capture_send(&session.id, &text, config_revision) {
            Ok(capture) => capture,
            Err(error) => { self.status = error; return; }
        };
        let waiting = self.desk.config.get(&session.id).is_some_and(|face| face.request_inflight)
            || self.queued_config_changes.contains_key(&session.id);
        let correction_target = if self.correction_mode.as_ref().is_some_and(|(sid, _)| sid == &session.id) {
            self.correction_mode.take().map(|(_, target)| target)
        } else { None };
        let queued_text = capture.text.clone();
        self.submit_config_basis.insert(session.id.clone(), (self.requested_model(), self.requested_effort(), waiting));
        self.queued_submits.insert(session.id.clone(), capture);
        if let Some(target) = correction_target {
            self.queued_corrections.insert(session.id.clone(), (queued_text, target));
        }
        self.flush_queued_submits();
        self.busy = true;
        self.status = "Сохраняю точный черновик перед отправкой; Stop может отменить ещё не отправленный ввод".into();
    }

    fn flush_queued_submits(&mut self) {
        let pending: Vec<_> = self.queued_submits.values().cloned().collect();
        for mut capture in pending {
            if let Some((model, effort, waiting)) = self.submit_config_basis.get(&capture.session_id).cloned() {
                let Some(face) = self.desk.config.get(&capture.session_id) else { continue; };
                if (!model.is_empty() && face.requested_model != model) || (!effort.is_empty() && face.requested_effort != effort) {
                    self.queued_submits.remove(&capture.session_id); self.submit_config_basis.remove(&capture.session_id);
                    self.queued_corrections.remove(&capture.session_id);
                    self.status = "Параметры изменились после Send. Ввод сохранён; отправка с другим basis не выполнена.".into();
                    continue;
                }
                if face.request_inflight || self.queued_config_changes.contains_key(&capture.session_id) { continue; }
                if waiting {
                    if face.accepted_generation != Some(face.generation) {
                        self.queued_submits.remove(&capture.session_id); self.submit_config_basis.remove(&capture.session_id);
                        self.queued_corrections.remove(&capture.session_id);
                        self.status = "Параметры не подтверждены. Ввод сохранён, модель не вызвана.".into();
                        continue;
                    }
                    let Some(revision) = face.revision else { continue; };
                    capture.config_revision = revision;
                    self.queued_submits.insert(capture.session_id.clone(), capture.clone());
                    self.submit_config_basis.insert(capture.session_id.clone(), (model, effort, false));
                }
            }
            if self.desk.draft_pending(&capture.session_id) { continue; }
            if !self.desk.draft_matches(&capture.session_id, &capture.text) {
                if let Ok(intent) = self.desk.capture_draft_intent(&capture) {
                    if let Ok(request_id) = self.dispatch_intent(intent) {
                        self.desk.note_draft_send_edit(request_id, &capture.session_id, &capture.text, capture.edit_id);
                    }
                }
                continue;
            }
            let Some(revision) = self.desk.draft_revision(&capture.session_id) else { continue; };
            capture.draft_revision = revision;
            self.queued_submits.remove(&capture.session_id);
            self.submit_config_basis.remove(&capture.session_id);
            self.send_captured(capture);
        }
    }

    fn send_captured(&mut self, capture: desk::SendCapture) {
        let session_id = capture.session_id.clone();
        let refs=match serde_json::from_value::<Vec<fractal_execution::presentation::AttachmentRef>>(Value::Array(capture.attachment_refs.clone())) {
            Ok(refs)=>refs,Err(error)=>{self.status=format!("Ссылки вложений не приняты: {error}");return;}
        };
        let request=fractal_execution::presentation::ChatSendRequest{text:capture.text.clone(),expected_draft_revision:capture.draft_revision,
            expected_config_revision:capture.config_revision,client_edit_id:capture.edit_id.to_string(),attachment_refs:refs};
        let payload=match serde_json::to_value(request){Ok(value)=>value,Err(error)=>{self.status=error.to_string();return;}};
        let correction = self.queued_corrections.remove(&session_id)
            .filter(|(queued_text, _)| queued_text == &capture.text);
        // This is the exact basis this send was validated against in
        // flush_queued_submits. It stays immutable for the attempt even if the
        // composer later shows model B.
        let receipt_basis = self.config_basis_for(&session_id);
        match self.command(OP_CHAT_SEND, serde_json::json!({"session_id": session_id.clone()}), payload) {
            Ok(request_id) => {
                self.send_receipts.insert(request_id.clone(), receipt_basis);
                if let Some((_, target)) = correction {
                    self.pending_corrections.insert(
                        request_id.clone(),
                        (session_id.clone(), capture.text.clone(), target),
                    );
                }
                self.desk.remember_send(request_id, capture);
                self.status = "Ожидаю подтверждение host; ввод сохранён".into();
                if self.active_id().as_deref() == Some(session_id.as_str()) {
                    self.suggested_page = Some(1);
                    self.force_scroll = true;
                }
            }
            Err(e) => {
                if let Some((_, target)) = correction {
                    self.correction_mode = Some((session_id.clone(), target));
                }
                eprintln!("fractal-window submit: {e}");
                self.status = format!("Ввод не принят: {}", short_chars(&e, 300));
            }
        }
    }

    fn fractal_submit(&mut self, text: &str) {
        if text.starts_with("/revoke ") {
            if let Some(work) = self.state.live_work().cloned().or_else(|| self.state.works.last().cloned()) {
                let key = text.trim_start_matches("/revoke").trim().to_string();
                if !key.is_empty() && key != work.work_id {
                    self.status = "Revoke target не совпадает с известной work identity".into();
                    return;
                }
                self.revoke_work(&work.work_id);
            } else {
                self.status = "Нет work для revoke".into();
            }
            return;
        }
        self.slash(text);
    }

    fn revoke_work(&mut self, work_id: &str) {
        match self.command(OP_WORK_REVOKE, serde_json::json!({"work_id": work_id}), serde_json::json!({"reason": "viewer /revoke"})) {
            Ok(_) => self.status = "Отзыв запрошен; adoption и native terminal отдельны".into(),
            Err(e) => {
                eprintln!("fractal-window revoke: {e}");
                self.status = format!("Revoke не принят: {}", short_chars(&e, 300));
            }
        }
    }

    fn slash(&mut self, text: &str) {
        let mut parts = text.splitn(2, char::is_whitespace);
        let command = parts.next().unwrap_or("").to_ascii_lowercase();
        let rest = parts.next().unwrap_or("").trim().to_string();
        match command.as_str() {
            "/help" | "/?" => {
                self.requested_local_page = Some(LocalPage::Help);
                self.clear_local_draft();
                self.status = "Справка открыта".into();
            }
            "/status" if rest.is_empty() => {
                self.requested_local_page = Some(LocalPage::Status);
                self.clear_local_draft();
            }
            "/new" => self.new_session(),
            "/project" => {
                if rest.is_empty() {
                    self.status = "Использование: /project <абсолютный путь>".into();
                } else {
                    self.open_project(rest);
                }
            }
            "/provider" => {
                if rest.is_empty() {
                    self.status = "Использование: /provider codex|grok|dsh|mlai".into();
                } else {
                    self.switch_provider(rest.to_ascii_lowercase());
                }
            }
            "/session" => {
                if rest.is_empty() || rest == "new" {
                    self.new_session();
                } else if let Some(id) = self.state.active_project().and_then(|p| {
                    p.sessions.iter().find(|s| s.id == rest || s.id.starts_with(&rest)).map(|s| s.id.clone())
                }) {
                    self.select_session(&id);
                } else {
                    self.status = "Сессия не найдена".into();
                }
            }
            "/sessions" => { self.suggested_page = Some(3); self.status = "Сессии проекта показаны в 03 Границы".into(); }
            "/model" => {
                if rest.is_empty() {
                    self.suggested_page = Some(3);
                } else if let Some(model) = self.models.iter().find(|m| m.id == rest || m.label.eq_ignore_ascii_case(&rest)).map(|m| m.id.clone()) {
                    self.set_config(model, self.requested_effort());
                } else {
                    self.status = "Модель не найдена в реальном каталоге".into();
                }
            }
            "/effort" => {
                if rest.is_empty() {
                    self.suggested_page = Some(3);
                } else if self.efforts.iter().any(|e| e.id == rest) {
                    let model = self.requested_model();
                    self.set_config(model, rest);
                } else {
                    self.status = "Усилие не найдено в реальном каталоге".into();
                }
            }
            "/stop" => self.stop(),
            "/compact" => self.status = "Ручное сжатие не подключено; контекст не изменён".into(),
            "/remember" => self.memory_remember(&rest),
            "/correct" => self.memory_correct(&rest),
            "/forget" => self.memory_forget(),
            "/withdraw" => self.memory_withdraw(&rest),
            "/memory" => self.memory_view(),
            "/tui" => self.open_terminal(),
            _ => self.status = format!("Команда {command} не из списка Fractal и не подтверждена native-каталогом; ввод сохранён"),
        }
    }

    fn memory_remember(&mut self, rest: &str) {
        let Some(session_id) = self.state.active_session.clone() else {
            self.status = "Сначала откройте сессию".into();
            return;
        };
        let mut parts = rest.split('|');
        let instruction = parts.next().unwrap_or("").trim();
        let condition = parts.next().unwrap_or("").trim();
        let exception_text = parts.next().unwrap_or("").trim();
        if instruction.is_empty() || condition.is_empty() {
            self.status = "Использование: /remember <инструкция> | <условие> | <исключения через ;>".into();
            return;
        }
        let exceptions: Vec<String> = exception_text
            .split(';')
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(str::to_string)
            .collect();
        let payload = serde_json::json!({
            "user_text": rest,
            "change": {
                "kind": "confirm",
                "rule": {
                    "instruction": instruction,
                    "condition": condition,
                    "exceptions": exceptions,
                }
            },
        });
        match self.command(OP_MEMORY_RULE, serde_json::json!({"session_id": session_id}), payload) {
            Ok(_) => {
                self.status = "Подтверждение правила отправлено; commit появится в этой истории".into();
                self.clear_local_draft();
            }
            Err(error) => self.status = format!("Правило не отправлено: {}", short_chars(&error, 300)),
        }
    }

    fn begin_correction(&mut self) {
        let Some(session_id) = self.state.active_session.clone() else {
            self.status = "Сначала откройте разговор".into();
            return;
        };
        let Some(target) = self.last_rule.get(&session_id).cloned() else {
            self.status = "Правило этой истории ещё не подтверждено; доступной поправки нет".into();
            return;
        };
        if self.session_is_busy(&session_id) {
            self.status = "Текущий ход ещё идёт; поправку можно отправить после его завершения".into();
            return;
        }
        self.correction_mode = Some((session_id, target.clone()));
        self.clear_local_draft();
        self.status = format!(
            "Поправка к r{}: введите текст обычной репликой. Enter отправит его и привяжет к правилу только после принятого Send.",
            target.revision
        );
    }

    fn cancel_correction(&mut self) {
        self.correction_mode = None;
        self.clear_local_draft();
        self.status = "Поправка отменена; ввод не привязан к правилу".into();
    }

    fn memory_correct(&mut self, rest: &str) {
        let Some(session_id) = self.state.active_session.clone() else {
            self.status = "Сначала откройте сессию".into();
            return;
        };
        let Some(target) = self.last_rule.get(&session_id).cloned() else {
            self.status = "Сначала подтвердите правило через /remember; адрес редакции неизвестен".into();
            return;
        };
        if rest.trim().is_empty() {
            self.status = "Использование: /correct <новая формулировка инструкции>".into();
            return;
        }
        self.send_correction_reply(session_id, rest.to_string(), target);
    }

    fn send_correction_reply(&mut self, session_id: String, text: String, target: fractal_execution::handoff::E1Revision) {
        let Some(session) = self.state.session(&session_id).cloned() else {
            self.status = "Сессия не найдена".into();
            return;
        };
        if self.session_is_busy(&session_id) {
            self.status = "Текущий ход ещё идёт; текст сохранён, поправка не привязана".into();
            return;
        }
        let edit_id = if session.draft_edit_id.len() <= 160 && !session.draft_edit_id.is_empty() {
            session.draft_edit_id.clone()
        } else {
            new_id("mem-edit")
        };
        let request = fractal_execution::presentation::ChatSendRequest {
            text: text.clone(),
            expected_draft_revision: session.draft_revision,
            expected_config_revision: session.config_revision,
            client_edit_id: edit_id,
            attachment_refs: Vec::new(),
        };
        let payload = match serde_json::to_value(request) {
            Ok(value) => value,
            Err(error) => { self.status = error.to_string(); return; }
        };
        // The correction is an ordinary reply in the same native thread. The
        // typed commit is emitted only after this exact request is accepted,
        // bound to the origin/attempt the host returns for it.
        let request_id = match self.command(OP_CHAT_SEND, serde_json::json!({"session_id": session_id.clone()}), payload) {
            Ok(id) => id,
            Err(error) => {
                self.status = format!("Реплика не отправлена: {}", short_chars(&error, 300));
                return;
            }
        };
        self.pending_corrections.insert(request_id, (session_id, text, target.clone()));
        self.status = format!(
            "Отправляю поправку обычной репликой; commit r{} — только после подтверждения принятого Send",
            target.revision
        );
    }

    fn memory_forget(&mut self) {
        self.request_memory_target(MemoryTargetKind::Forget, "", "Отзываю правило памяти");
    }

    fn memory_withdraw(&mut self, rest: &str) {
        let query = rest.trim();
        if query.is_empty() {
            self.status = "Использование: /fractal withdraw <фрагмент instruction или condition>".into();
            return;
        }
        let command_text = format!("/fractal withdraw {query}");
        self.request_memory_target(MemoryTargetKind::Withdraw, query, &command_text);
    }

    fn request_memory_target(&mut self, kind: MemoryTargetKind, query: &str, command_text: &str) {
        if self.pending_memory_target.is_some() {
            self.status = "Уже ожидаю свежий memory.state; дождитесь ответа host".into();
            return;
        }
        let Some(session_id) = self.state.active_session.clone() else {
            self.status = "Сначала откройте сессию".into();
            return;
        };
        let payload = if query.is_empty() {
            serde_json::json!({})
        } else {
            serde_json::json!({"content": query})
        };
        let request_id = match self.command(OP_MEMORY_STATE, serde_json::json!({"session_id": session_id.clone()}), payload) {
            Ok(request_id) => request_id,
            Err(error) => {
                self.status = format!("memory.state не отправлен: {}", short_chars(&error, 300));
                return;
            }
        };
        self.pending_memory_target = Some(PendingMemoryTarget {
            session_id,
            request_id,
            host_epoch: self.client.host_epoch,
            kind,
            command_text: command_text.to_string(),
            query: query.to_string(),
        });
        self.status = match kind {
            MemoryTargetKind::Forget => "Запрашиваю свежий полный список правил для /fractal forget…".into(),
            MemoryTargetKind::Withdraw => "Запрашиваю точный target по content для /fractal withdraw…".into(),
        };
    }

    fn on_memory_target_state(&mut self, command: &CommandEnvelope, host: &desk::HostReply) {
        let Some(pending) = self.pending_memory_target.take() else { return; };
        let reply_session = command.target.get("session_id").and_then(Value::as_str);
        if !memory_target_reply_matches(&pending, &command.request_id, reply_session, self.client.host_epoch) {
            self.status = "Ответ memory.state устарел или относится к другой сессии/epoch; отзыв не отправлен".into();
            return;
        }
        if host.outcome != "accepted" {
            self.status = format!("memory.state не принят ({}): {}", host.code, host.message);
            return;
        }
        let state = match parse_memory_state(&host.result) {
            Ok(state) => state,
            Err(reason) => {
                self.status = reason;
                return;
            }
        };
        let selected = match pending.kind {
            MemoryTargetKind::Forget => forget_memory_target(&state),
            MemoryTargetKind::Withdraw => withdraw_memory_target(&state),
        };
        let candidate = match selected {
            Ok(candidate) => candidate,
            Err(reason) => {
                self.status = reason;
                return;
            }
        };
        let payload = serde_json::json!({
            "user_text": pending.command_text,
            "change": {"kind": "withdraw", "target": candidate.revision.clone()},
        });
        match self.command(OP_MEMORY_RULE, serde_json::json!({"session_id": pending.session_id}), payload) {
            Ok(_) => {
                let fragment = if pending.query.is_empty() {
                    String::new()
                } else {
                    format!(" · фрагмент «{}»", short_chars(&pending.query, 80))
                };
                self.status = format!(
                    "Отзыв правила r{} отправлен: {}{} (host CAS проверит текущую редакцию)",
                    candidate.revision.revision,
                    memory_candidate_label(&candidate),
                    fragment
                );
            }
            Err(error) => {
                self.status = format!("Отзыв не отправлен: {}", short_chars(&error, 300));
            }
        }
    }

    fn current_terminal_draft(&self) -> String {
        self.active_id()
            .and_then(|id| self.desk.composer(&id).map(str::to_string))
            .or_else(|| self.active().map(|session| session.draft.clone()))
            .unwrap_or_default()
    }

    fn open_terminal(&mut self) {
        self.open_terminal_with_input(None);
    }

    fn open_terminal_with_input(&mut self, initial_input: Option<String>) {
        // A return in progress for another tab must not block opening this
        // tab's own terminal.
        if self.pending_terminal_return.as_ref().is_some_and(|pending|
            self.state.active_session.as_deref() == Some(pending.session_id.as_str()))
        {
            self.terminal_open = true;
            self.terminal_status = "Ожидаю accepted terminal.lease owner gui; ввод удерживается".into();
            return;
        }
        // Only this exact session's terminal is reused. A terminal owned by
        // another tab is not a reason to skip B's own inspect/lease/open.
        if self.terminal().is_some() {
            self.terminal_open = true;
            if let Some(input) = initial_input {
                let _ = self.terminal_send_input(&input);
            }
            return;
        }
        if self.pending_terminal_open.is_some() || self.pending_terminal_remote.is_some() {
            self.terminal_open = true;
            self.terminal_status = "Открытие hosted terminal уже ожидает подтверждения host".into();
            return;
        }
        let Some(session_id) = self.state.active_session.clone() else {
            self.status = "Сначала откройте сессию".into();
            return;
        };
        let draft_before = self.current_terminal_draft();
        let expected_thread = self.state.session(&session_id)
            .map(|session| terminal_saved_thread(session.native_session_id.as_deref(), session.native_binding_provisional))
            .unwrap_or_default();
        let request_id = match self.command(
            OP_SESSION_INSPECT,
            serde_json::json!({"session_id": session_id.clone()}),
            serde_json::json!({}),
        ) {
            Ok(id) => id,
            Err(error) => {
                self.status = format!("Native TUI недоступен: {}", short_chars(&error, 300));
                return;
            }
        };
        self.inspect_inflight.insert(session_id.clone(), request_id.clone());
        self.last_inspect_at.insert(session_id.clone(), Instant::now());
        self.pending_terminal_open = Some(TerminalOpen {
            session_id,
            step: TerminalStep::Inspect,
            request_id,
            host_epoch: self.client.host_epoch,
            launch: None,
            initial_input,
            draft_before,
            contract: TerminalContract::default(),
            expected_thread,
            ready_deadline: None,
            next_ready_poll_at: None,
            ready_inspect_inflight: false,
            last_unready_reason: String::new(),
        });
        self.terminal_open = true;
        self.terminal_status = "Запрашиваю native binding; hosted terminal ещё не открыт".into();
        self.status = "Открываю hosted terminal только после accepted terminal.lease".into();
    }

    fn cancel_terminal_open(&mut self, reason: &str) {
        let Some(pending) = self.pending_terminal_open.take() else { return; };
        if pending.step != TerminalStep::Inspect {
            if let Some(launch) = pending.launch {
                self.send_gui_lease_best_effort(&pending.session_id, &launch.binding(), &pending.contract);
            }
        }
        self.terminal_open = false;
        self.terminal_resize_pending = None;
        self.terminal_size = (0, 0);
        self.terminal_status.clear();
        self.status = reason.into();
    }

    fn on_terminal_inspect(&mut self, session: &str, request_id: &str, host: &desk::HostReply) {
        let open = self.pending_terminal_open.as_ref()
            .is_some_and(|pending| pending.session_id == session && pending.request_id == request_id);
        let returning = self.pending_terminal_return.as_ref()
            .is_some_and(|pending| pending.session_id == session && pending.request_id == request_id);
        if !open && !returning { return; }
        let view = if host.outcome == "accepted" {
            serde_json::from_value::<fractal_execution::presentation::SessionView>(host.result.clone()).ok()
        } else { None };
        if open {
            match self.pending_terminal_open.as_ref().map(|pending| pending.step) {
                Some(TerminalStep::Inspect) | Some(TerminalStep::WaitReady) =>
                    self.handle_open_inspect(session, host, view),
                Some(TerminalStep::Confirm) => self.handle_open_confirm(session, host, view),
                _ => {}
            }
        } else if returning {
            if self.pending_terminal_return.as_ref().is_some_and(|pending| pending.step == TerminalStep::Confirm) {
                self.handle_return_confirm(session, host, view);
            }
        }
    }

    fn handle_open_inspect(
        &mut self,
        session: &str,
        host: &desk::HostReply,
        view: Option<fractal_execution::presentation::SessionView>,
    ) {
        if host.outcome != "accepted" {
            self.fail_terminal_open(format!("Host не подтвердил native endpoint ({}): {}", host.code, host.message));
            return;
        }
        let Some(view) = view else {
            self.fail_terminal_open("SessionView не разобран; hosted terminal не открыт".into());
            return;
        };
        if view.summary.id != session || self.state.active_session.as_deref() != Some(session) {
            self.cancel_terminal_open("Вкладка изменилась; открытие native TUI отменено, draft сохранён");
            return;
        }
        let hosted = HostedView::from_value(&host.result);
        let step = self.pending_terminal_open.as_ref().map(|pending| pending.step);
        let busy = view.runtime.busy
            || self.state.session(session).is_some_and(|item| item.in_flight.is_some());
        match terminal_open_readiness(
            step.unwrap_or(TerminalStep::Inspect),
            &view,
            &hosted,
            self.pending_journal_terminal.is_some(),
            busy,
        ) {
            TerminalOpenReadiness::Fail(reason) => {
                self.fail_terminal_open(reason);
                return;
            }
            TerminalOpenReadiness::Prepare | TerminalOpenReadiness::Waiting => {
                self.on_unready_terminal_inspect(session, &view);
                return;
            }
            TerminalOpenReadiness::Attach | TerminalOpenReadiness::Ready => {}
        }
        let existing_attach_possible = terminal_should_attach(&hosted);
        if view.terminal.endpoint.is_empty() {
            self.fail_terminal_open("Native TUI недоступен: host вернул пустой endpoint".into());
            return;
        }
        let expected_thread = self.pending_terminal_open.as_ref()
            .map(|pending| pending.expected_thread.clone()).unwrap_or_default();
        if !existing_attach_possible
            && !terminal_thread_fence_allows(&expected_thread, &view.terminal.thread_id)
        {
            self.fail_terminal_open(
                "Native TUI недоступен: prepare вернул другой native thread; сохранённый thread не заменяется, draft сохранён".into(),
            );
            return;
        }
        if let Some(pending) = self.pending_terminal_open.as_mut() {
            pending.ready_inspect_inflight = false;
            pending.next_ready_poll_at = None;
        }
        if self.pending_journal_terminal.is_some() {
            if !existing_attach_possible {
                self.fail_terminal_open("Терминал из журнала уже не жив; новый PTY не создаётся".into());
                return;
            }
            if hosted.renderer_available {
                self.fail_terminal_open("Терминал занят живым другим renderer; ownership не перехватывается".into());
                return;
            }
        }
        let contract = TerminalContract::from_view(&host.result);
        // Restoring the exact hosted PTY while its native turn/approval is
        // still pending is an attach, not a new lease or a new PTY. The host's
        // attach path validates the current owner/renderer token and returns a
        // fresh token; it does not need the busy-gated terminal-owner lease.
        let existing_attach = terminal_should_attach(&hosted)
            && view.terminal.lease == "terminal"
            && contract.lease_token.as_deref().is_some_and(|token| !token.is_empty());
        if !existing_attach
            && (view.runtime.busy || self.state.session(session).is_some_and(|item| item.in_flight.is_some()))
        {
            self.fail_terminal_open("Native TUI ждёт завершения текущего хода".into());
            return;
        }
        if self.terminal().is_some() {
            self.fail_terminal_open("Hosted terminal уже открыт; второй PTY не создаётся".into());
            return;
        }
        let launch = TerminalLaunch {
            endpoint: view.terminal.endpoint.clone(),
            thread_id: view.terminal.thread_id.clone(),
        };
        if let Some(pending) = self.pending_terminal_open.as_mut() {
            pending.launch = Some(launch);
            pending.contract = contract;
        }
        if existing_attach {
            self.start_hosted_terminal(&hosted);
        } else {
            self.send_terminal_lease_open();
        }
    }

    /// Explicit open found no live endpoint. This is the one deliberate path
    /// that may prepare the exact logical session; ordinary focus/inspect stays
    /// read-only. The saved thread/provider/profile/cwd resume is decided by the
    /// existing host `ensure_backend`, never by a new window-side launcher.
    fn on_unready_terminal_inspect(
        &mut self,
        session: &str,
        view: &fractal_execution::presentation::SessionView,
    ) {
        let reason = terminal_unready_reason(view);
        let step = self.pending_terminal_open.as_ref().map(|pending| pending.step);
        if step == Some(TerminalStep::Inspect) {
            if let Some(pending) = self.pending_terminal_open.as_mut() {
                pending.ready_inspect_inflight = false;
                pending.last_unready_reason = reason;
            }
            self.start_terminal_prepare(session);
            return;
        }
        if step == Some(TerminalStep::WaitReady) {
            self.continue_terminal_ready_wait(session, reason);
            return;
        }
        self.fail_terminal_open(format!("Native TUI недоступен: {reason}"));
    }

    fn start_terminal_prepare(&mut self, session: &str) {
        let epoch = self.client.host_epoch;
        let intent = desk::Desk::prepare_intent(session, false);
        match self.dispatch_intent(intent) {
            Ok(request_id) => {
                if let Some(pending) = self.pending_terminal_open.as_mut()
                    .filter(|pending| pending.session_id == session)
                {
                    pending.step = TerminalStep::Prepare;
                    pending.request_id = request_id;
                    pending.host_epoch = epoch;
                    pending.launch = None;
                    pending.ready_deadline = Some(Instant::now() + TERMINAL_OPEN_READY_TIMEOUT);
                    pending.next_ready_poll_at = None;
                    pending.ready_inspect_inflight = false;
                }
                self.terminal_status = "Native endpoint не был подключён; session.prepare резюмирует точный сохранённый thread".into();
                self.status = "Открываю native TUI через существующий session.prepare; модель не запускается".into();
            }
            Err(error) => self.fail_terminal_open(format!(
                "Native TUI недоступен: session.prepare не отправлен ({}); draft и история сохранены",
                short_chars(&error, 300)
            )),
        }
    }

    fn on_terminal_prepare(&mut self, command: &CommandEnvelope, host: &desk::HostReply) {
        let Some(pending) = self.pending_terminal_open.as_ref() else { return; };
        if pending.step != TerminalStep::Prepare || pending.request_id != command.request_id {
            return;
        }
        let session = pending.session_id.clone();
        let epoch = pending.host_epoch;
        if self.client.host_epoch != epoch
            || command.target.get("session_id").and_then(Value::as_str) != Some(session.as_str())
            || self.state.active_session.as_deref() != Some(session.as_str())
        {
            self.cancel_terminal_open("Ответ session.prepare устарел или вкладка изменилась; native TUI не открыт, draft сохранён");
            return;
        }
        if let Err(reason) = terminal_prepare_result(&session, host) {
            self.fail_terminal_open(reason);
            return;
        }
        let now = Instant::now();
        if let Some(pending) = self.pending_terminal_open.as_mut() {
            pending.step = TerminalStep::WaitReady;
            pending.ready_deadline.get_or_insert(now + TERMINAL_OPEN_READY_TIMEOUT);
            pending.next_ready_poll_at = Some(now);
            pending.ready_inspect_inflight = false;
            pending.last_unready_reason.clear();
        }
        self.terminal_status = "session.prepare принят; жду реальный native endpoint, ACK не считается готовностью".into();
        self.status = "Native TUI: prepare принят; проверяю фактическую готовность без запроса модели".into();
    }

    fn continue_terminal_ready_wait(&mut self, session: &str, reason: String) {
        let now = Instant::now();
        let expired = self.pending_terminal_open.as_ref().is_some_and(|pending|
            pending.step == TerminalStep::WaitReady
                && pending.ready_deadline.is_some_and(|deadline| now >= deadline));
        if expired {
            self.fail_terminal_open(format!(
                "Native TUI недоступен: session.prepare принят, но native endpoint не стал доступен за {} с ({}); native thread не заменялся, draft сохранён",
                TERMINAL_OPEN_READY_TIMEOUT.as_secs(),
                short_chars(&reason, 240)
            ));
            return;
        }
        if let Some(pending) = self.pending_terminal_open.as_mut()
            .filter(|pending| pending.session_id == session && pending.step == TerminalStep::WaitReady)
        {
            pending.ready_inspect_inflight = false;
            pending.next_ready_poll_at = Some(now + TERMINAL_OPEN_READY_POLL);
            pending.last_unready_reason = reason.clone();
        }
        self.terminal_status = format!(
            "session.prepare принят; жду фактический endpoint ({})",
            short_chars(&reason, 160)
        );
    }

    /// Bounded, cancellable wait for the real endpoint after prepare. A reply
    /// from a superseded request id is ignored by the existing exact-id guard;
    /// a host-epoch change abandons the open without writing to the new host.
    fn pump_terminal_open(&mut self) {
        let Some(pending) = self.pending_terminal_open.as_ref() else { return; };
        let (session, epoch, step, inflight, deadline, next_poll, last_reason) = (
            pending.session_id.clone(),
            pending.host_epoch,
            pending.step,
            pending.ready_inspect_inflight,
            pending.ready_deadline,
            pending.next_ready_poll_at,
            pending.last_unready_reason.clone(),
        );
        if epoch != self.client.host_epoch {
            self.abandon_terminal_open("Host epoch сменился; открытие native TUI отменено, draft сохранён");
            return;
        }
        if !matches!(step, TerminalStep::Prepare | TerminalStep::WaitReady) {
            return;
        }
        let now = Instant::now();
        if deadline.is_some_and(|deadline| now >= deadline) {
            let reason = if last_reason.is_empty() {
                "native endpoint is not connected".to_string()
            } else {
                last_reason
            };
            self.fail_terminal_open(format!(
                "Native TUI недоступен: native endpoint не стал доступен за {} с ({}); native thread не заменялся, draft сохранён",
                TERMINAL_OPEN_READY_TIMEOUT.as_secs(),
                short_chars(&reason, 240)
            ));
            return;
        }
        if step == TerminalStep::Prepare || inflight {
            return;
        }
        if next_poll.is_some_and(|next| now < next) {
            return;
        }
        match self.command(
            OP_SESSION_INSPECT,
            serde_json::json!({"session_id": session}),
            serde_json::json!({}),
        ) {
            Ok(request_id) => {
                if let Some(pending) = self.pending_terminal_open.as_mut()
                    .filter(|pending| pending.step == TerminalStep::WaitReady)
                {
                    pending.request_id = request_id;
                    pending.ready_inspect_inflight = true;
                    pending.next_ready_poll_at = Some(now + TERMINAL_OPEN_READY_POLL);
                }
                self.terminal_status = "Проверяю фактическую готовность native endpoint после prepare".into();
            }
            Err(error) => self.fail_terminal_open(format!(
                "Native TUI недоступен: повторный session.inspect не отправлен ({}); draft сохранён",
                short_chars(&error, 300)
            )),
        }
    }

    fn abandon_terminal_open(&mut self, reason: &str) {
        self.pending_terminal_open = None;
        self.terminal_open = false;
        self.terminal_resize_pending = None;
        self.terminal_size = (0, 0);
        self.terminal_status.clear();
        self.status = reason.into();
    }

    fn send_terminal_lease_open(&mut self) {
        let Some(pending) = self.pending_terminal_open.as_ref() else { return; };
        let Some(launch) = pending.launch.as_ref() else { return; };
        let binding = launch.binding();
        let session = pending.session_id.clone();
        let token = pending.contract.token().to_string();
        let payload = terminal_lease_payload("terminal", &binding, &token);
        let epoch = self.client.host_epoch;
        match self.command(OP_TERMINAL_LEASE, serde_json::json!({"session_id": session}), payload) {
            Ok(request_id) => {
                if let Some(pending) = self.pending_terminal_open.as_mut() {
                    pending.step = TerminalStep::Lease;
                    pending.request_id = request_id;
                    pending.host_epoch = epoch;
                }
                self.terminal_status = "Lease terminal запрошен; hosted terminal ещё не открыт".into();
            }
            Err(error) => self.fail_terminal_open(format!("Lease не отправлен: {}", short_chars(&error, 300))),
        }
    }

    fn request_terminal_confirm_open(&mut self) {
        let Some(pending) = self.pending_terminal_open.as_ref() else { return; };
        if pending.step != TerminalStep::Confirm { return; }
        let session = pending.session_id.clone();
        let epoch = self.client.host_epoch;
        match self.command(OP_SESSION_INSPECT, serde_json::json!({"session_id": session}), serde_json::json!({})) {
            Ok(request_id) => {
                if let Some(pending) = self.pending_terminal_open.as_mut() {
                    pending.request_id = request_id;
                    pending.host_epoch = epoch;
                }
                self.terminal_status = "Lease принят; подтверждаю SessionView перед terminal.open/attach".into();
            }
            Err(error) => self.fail_terminal_open(format!("SessionView не запрошен: {}", short_chars(&error, 300))),
        }
    }

    fn handle_open_confirm(
        &mut self,
        session: &str,
        host: &desk::HostReply,
        view: Option<fractal_execution::presentation::SessionView>,
    ) {
        if host.outcome != "accepted" {
            self.fail_terminal_open(format!("Host не подтвердил SessionView ({}): {}", host.code, host.message));
            return;
        }
        let Some(view) = view else {
            self.fail_terminal_open("SessionView после lease не разобран; hosted terminal не открыт".into());
            return;
        };
        let Some(binding) = self.pending_terminal_open.as_ref()
            .and_then(|pending| pending.launch.as_ref())
            .map(TerminalLaunch::binding)
        else {
            self.fail_terminal_open("Lease принят без точной native привязки".into());
            return;
        };
        if view.summary.id != session || self.state.active_session.as_deref() != Some(session) {
            self.cancel_terminal_open("Вкладка изменилась; открытие native TUI отменено, draft сохранён");
            return;
        }
        // The lease view may confirm a newer durable thread than the pre-lease
        // inspect saw (first prepare). Endpoint and lease stay exact; a thread
        // advance is accepted only from a provisional/empty binding and only
        // when no other live tab owns that thread.
        let provisional = self.state.session(session).is_some_and(|item| item.native_binding_provisional);
        let foreign_thread = self.terminals.iter().any(|(id, terminal)|
            id != session
                && normalized_terminal_thread(Some(terminal.binding.thread_id.as_str()))
                    == normalized_terminal_thread(Some(view.terminal.thread_id.as_str())));
        let view_confirms_lease = view.terminal.lease == "terminal"
            && view.terminal.endpoint == binding.endpoint
            && terminal_thread_advance_allowed(
                &binding.thread_id,
                &view.terminal.thread_id,
                provisional,
                foreign_thread,
            );
        if !view_confirms_lease {
            self.fail_terminal_open("SessionView не подтверждает accepted lease terminal для этой привязки".into());
            return;
        }
        let view_contract = TerminalContract::from_view(&host.result);
        let hosted_view = HostedView::from_value(&host.result);
        let restoring = terminal_should_attach(&hosted_view)
            && view.terminal.lease == "terminal"
            && view_contract.lease_token.as_deref().is_some_and(|token| !token.is_empty());
        if !restoring
            && (view.runtime.busy || self.state.session(session).is_some_and(|item| item.in_flight.is_some()))
        {
            self.fail_terminal_open("Native TUI ждёт завершения текущего хода".into());
            return;
        }
        if self.terminal().is_some() {
            self.fail_terminal_open("Hosted terminal уже открыт; второй PTY не создаётся".into());
            return;
        }
        // The confirmed view is the latest word on cwd/history as well as the
        // binding. Start from that exact view, not from the earlier inspect.
        if let Some(pending) = self.pending_terminal_open.as_ref() {
            if !view_contract.is_not_older_than(&pending.contract) {
                self.fail_terminal_open("SessionView после lease откатывает generation; PTY не запущен".into());
                return;
            }
        }
        if let Some(pending) = self.pending_terminal_open.as_mut() {
            pending.launch = Some(TerminalLaunch {
                endpoint: view.terminal.endpoint.clone(),
                thread_id: view.terminal.thread_id.clone(),
            });
            pending.contract.merge(&view_contract);
        }
        self.start_hosted_terminal(&hosted_view);
    }

    fn start_hosted_terminal(&mut self, hosted: &HostedView) {
        let Some(pending) = self.pending_terminal_open.take() else { return; };
        let Some(launch) = pending.launch.clone() else {
            self.terminal_open = false;
            self.terminal_status.clear();
            self.status = "Hosted terminal не открыт: нет точной native привязки".into();
            return;
        };
        let attach = terminal_should_attach(hosted);
        // Opt in to the complete bounded cell transport. A legacy host simply
        // ignores the field and returns its legacy snapshot, which is still
        // rendered from its real text/cells.
        let cell_encoding = serde_json::json!({"cell_encoding": "packed-v1"});
        let (op, payload, terminal_id, kind) = if attach {
            (
                OP_TERMINAL_ATTACH,
                serde_json::json!({"terminal_id": hosted.terminal_id, "cell_encoding": "packed-v1"}),
                hosted.terminal_id.clone(),
                RemoteKind::Attach,
            )
        } else {
            let mut payload = cell_encoding;
            if let Some(initial) = pending.initial_input.as_ref() {
                payload["initial_input"] = Value::String(initial.clone());
            }
            (OP_TERMINAL_OPEN, payload, String::new(), RemoteKind::Open)
        };
        let session = pending.session_id.clone();
        let epoch = self.client.host_epoch;
        match self.command(op, serde_json::json!({"session_id": session.clone()}), payload) {
            Ok(request_id) => {
                self.pending_terminal_remote = Some(RemotePending {
                    session_id: session,
                    terminal_id,
                    kind,
                    request_id,
                    host_epoch: epoch,
                    binding: launch.binding(),
                    contract: pending.contract,
                    initial_input: pending.initial_input,
                    draft_before: pending.draft_before,
                });
                self.terminal_open = true;
                self.terminal_status = if attach {
                    "Attach к существующему hosted terminal; жду renderer token".into()
                } else {
                    "Открываю hosted terminal в host; жду renderer token".into()
                };
            }
            Err(error) => {
                self.send_gui_lease_best_effort(&pending.session_id, &launch.binding(), &pending.contract);
                self.terminal_open = false;
                self.terminal_status.clear();
                self.status = format!("Hosted terminal не открыт: {}", short_chars(&error, 300));
            }
        }
    }

    fn fail_terminal_open(&mut self, reason: String) {
        let Some(pending) = self.pending_terminal_open.take() else { return; };
        if pending.step != TerminalStep::Inspect {
            if let Some(launch) = pending.launch {
                self.send_gui_lease_best_effort(&pending.session_id, &launch.binding(), &pending.contract);
            }
        }
        self.terminal_open = false;
        self.terminal_resize_pending = None;
        self.terminal_size = (0, 0);
        self.terminal_status.clear();
        self.status = reason;
    }

    fn send_gui_lease_best_effort(
        &mut self,
        session_id: &str,
        binding: &TerminalBinding,
        contract: &TerminalContract,
    ) {
        let payload = terminal_lease_payload("gui", binding, contract.token());
        let _ = self.command(OP_TERMINAL_LEASE, serde_json::json!({"session_id": session_id}), payload);
    }

    fn begin_terminal_release(
        &mut self,
        session_id: &str,
        binding: &TerminalBinding,
        contract: &TerminalContract,
        open_failure: Option<String>,
        explicit_retry: bool,
    ) {
        if self.pending_terminal_return.is_some() { return; }
        let current = self.terminals.get(session_id);
        if let Some(failure) = self.terminal_return_failure.as_ref() {
            let same = current.is_some_and(|terminal|
                return_failure_matches(
                    failure,
                    session_id,
                    &terminal.terminal_id,
                    self.client.host_epoch,
                    binding,
                ));
            if same && !explicit_retry {
                self.terminal_open = true;
                self.terminal_status = "Возврат ввода не подтверждён".into();
                self.status = "Возврат ввода не подтверждён".into();
                return;
            }
            if !same || explicit_retry {
                self.terminal_return_failure = None;
            }
        }
        let Some(terminal) = self.terminals.get(session_id) else {
            self.send_gui_lease_best_effort(session_id, binding, contract);
            self.terminal_open = false;
            self.terminal_status.clear();
            self.status = open_failure.unwrap_or_else(|| "Hosted terminal не открыт; ввод возвращён".into());
            return;
        };
        if terminal.renderer_token.is_empty() {
            self.status = "Hosted terminal не имеет renderer token; close не отправлен".into();
            return;
        }
        let terminal_id = terminal.terminal_id.clone();
        let renderer_token = terminal.renderer_token.clone();
        let payload = serde_json::json!({
            "terminal_id": terminal_id,
            "renderer_token": renderer_token,
        });
        let epoch = self.client.host_epoch;
        let failure_status = open_failure.clone();
        match self.command(OP_TERMINAL_CLOSE, serde_json::json!({"session_id": session_id}), payload) {
            Ok(request_id) => {
                self.pending_terminal_return = Some(TerminalReturn {
                    session_id: session_id.to_string(),
                    step: TerminalStep::Close,
                    request_id,
                    host_epoch: epoch,
                    terminal_id,
                    binding: binding.clone(),
                    contract: contract.clone(),
                    open_failure,
                });
                self.terminal_open = true;
                self.terminal_status = "Возвращаю ввод в чат…".into();
            }
            Err(error) => {
                let reason = failure_status.unwrap_or_else(|| "Hosted terminal close не отправлен".into());
                self.terminal_return_failure = Some(TerminalReturnFailure {
                    session_id: session_id.to_string(),
                    terminal_id: terminal_id.clone(),
                    host_epoch: epoch,
                    binding: binding.clone(),
                });
                self.terminal_open = true;
                self.terminal_status = "Возврат ввода не подтверждён".into();
                self.status = "Возврат ввода не подтверждён".into();
                eprintln!("fractal-window native return close not sent ({reason}): {}", short_chars(&error, 300));
            }
        }
    }

    fn release_failed_remote_open(&mut self, pending: &RemotePending) {
        // A failed attach means another/current owner remains in control. Do
        // not steal the lease back to GUI; only a failed new open releases the
        // lease this GUI had just acquired.
        if pending.kind == RemoteKind::Open {
            self.send_gui_lease_best_effort(&pending.session_id, &pending.binding, &pending.contract);
        }
    }

    fn fail_remote_open(&mut self, reason: String) {
        let Some(pending) = self.pending_terminal_remote.take() else { return; };
        self.release_failed_remote_open(&pending);
        if self.pending_journal_terminal.as_ref().is_some_and(|action| action.session_id == pending.session_id) {
            self.pending_journal_terminal = None;
        }
        self.terminal_open = false;
        self.terminal_resize_pending = None;
        self.terminal_size = (0, 0);
        self.terminal_status.clear();
        self.status = reason;
    }

    fn on_terminal_remote_open(
        &mut self,
        command: &CommandEnvelope,
        host: &desk::HostReply,
        kind: RemoteKind,
    ) {
        let matches = self.pending_terminal_remote.as_ref().is_some_and(|pending|
            pending.request_id == command.request_id && pending.kind == kind);
        if !matches { return; }
        if self.pending_terminal_remote.as_ref().is_some_and(|pending|
            self.state.active_session.as_deref() != Some(pending.session_id.as_str()))
        {
            self.fail_remote_open("Активная вкладка изменилась; hosted terminal open не применён".into());
            return;
        }
        if host.outcome != "accepted" {
            self.fail_remote_open(format!("Hosted terminal {} отклонён ({}): {}",
                if kind == RemoteKind::Attach { "attach" } else { "open" }, host.code, host.message));
            return;
        }
        let Some(pending) = self.pending_terminal_remote.take() else { return; };
        let initial_input = pending.initial_input.clone();
        if self.client.host_epoch != pending.host_epoch {
            self.release_failed_remote_open(&pending);
            self.terminal_open = false;
            self.terminal_status.clear();
            self.status = "Host epoch изменился между terminal.open/attach и ответом".into();
            return;
        }
        let open = match terminal::parse_open(&host.result) {
            Ok(open) => open,
            Err(error) => {
                self.release_failed_remote_open(&pending);
                self.terminal_open = false;
                self.terminal_status.clear();
                self.status = error;
                return;
            }
        };
        if open.terminal_id.is_empty() || open.renderer_token.is_empty() {
            self.release_failed_remote_open(&pending);
            self.terminal_open = false;
            self.terminal_status.clear();
            self.status = "Hosted terminal не вернул terminal_id/renderer_token; local fallback не создан".into();
            return;
        }
        if kind == RemoteKind::Attach && !pending.terminal_id.is_empty() && pending.terminal_id != open.terminal_id {
            self.fail_remote_open("Attach вернул другой terminal_id; current terminal не заменён".into());
            return;
        }
        if self.terminal().is_some() {
            self.fail_remote_open("Hosted terminal уже захвачен этим renderer".into());
            return;
        }
        let mut snapshot = open.snapshot.unwrap_or_default();
        if snapshot.terminal_id.is_empty() {
            snapshot.terminal_id = open.terminal_id.clone();
        }
        if snapshot.terminal_id != open.terminal_id {
            self.release_failed_remote_open(&pending);
            self.terminal_open = false;
            self.terminal_status.clear();
            self.status = "Hosted terminal snapshot относится к другому terminal_id".into();
            return;
        }
        let mut contract = pending.contract.clone();
        contract.merge(&TerminalContract::from_lease(&host.result));
        self.terminals.insert(pending.session_id.clone(), RemoteTerminal {
            session_id: pending.session_id.clone(),
            terminal_id: open.terminal_id.clone(),
            renderer_token: open.renderer_token.clone(),
            binding: pending.binding.clone(),
            host_epoch: pending.host_epoch,
            contract: contract.clone(),
            snapshot: snapshot.clone(),
            background: false,
        });
        self.terminal_open = true;
        self.terminal_return_failure = None;
        self.pending_terminal_retry = None;
        let was_background = self.desk.sessions.iter().find(|row| row.id == pending.session_id)
            .is_some_and(|row| row.terminal_background);
        self.terminal_background = was_background;
        if let Some(terminal) = self.terminal_mut() {
            terminal.background = was_background;
        }
        self.desk.set_terminal_state(&pending.session_id, &open.terminal_id, true, was_background);
        self.terminal_session = pending.session_id.clone();
        self.terminal_endpoint = pending.binding.endpoint.clone();
        self.terminal_thread = pending.binding.thread_id.clone();
        self.terminal_host_epoch = pending.host_epoch;
        self.terminal_contract = contract;
        self.terminal_snapshot_request = None;
        self.terminal_snapshot_at = Instant::now();
        self.terminal_resize_pending = None;
        self.terminal_size = (snapshot.cols, snapshot.rows);
        self.terminal_status = format!(
            "Hosted terminal {} · {} · revision {}",
            if kind == RemoteKind::Attach { "attach" } else { "open" },
            open.terminal_id,
            snapshot.revision
        );
        self.status = if kind == RemoteKind::Attach {
            "Hosted terminal подключён к существующему PTY; native questions сохранены".into()
        } else {
            "Hosted terminal открыт; initial input удерживает host".into()
        };
        if let Some(initial) = initial_input {
            // `terminal.open` keeps the initial slash in the host. An attach
            // to an already-hosted PTY has no initial_input field on the wire,
            // so the user's new slash is a normal exact write after attach.
            let consumed = if kind == RemoteKind::Attach {
                self.terminal_send_input(&initial)
            } else {
                true
            };
            if consumed
                && self.state.active_session.as_deref() == Some(pending.session_id.as_str())
                && pending.draft_before == initial
            {
                self.clear_local_draft();
            }
        }
        if let Some(journal) = self.pending_journal_terminal.take() {
            if journal.session_id == pending.session_id && !snapshot.finished {
                if journal.action == "finish" {
                    self.terminal_terminate_action();
                } else {
                    self.status = "Терминал возвращён из журнала в текущую вкладку".into();
                }
            }
        }
        if snapshot.finished {
            let binding = pending.binding;
            let contract = pending.contract;
            self.begin_terminal_release(&pending.session_id, &binding, &contract, None, false);
        }
    }

    fn on_terminal_snapshot_reply(&mut self, command: &CommandEnvelope, host: &desk::HostReply) {
        if self.terminal_snapshot_request.as_deref() != Some(command.request_id.as_str()) { return; }
        self.terminal_snapshot_request = None;
        if host.outcome != "accepted" {
            self.terminal_status = format!("Hosted terminal snapshot: {} ({})", host.message, host.code);
            return;
        }
        let snapshot = match terminal::parse_snapshot(&host.result) {
            Ok(snapshot) => snapshot,
            Err(error) => { self.terminal_status = error; return; }
        };
        let session = command.target.get("session_id").and_then(Value::as_str).unwrap_or("");
        let Some(terminal) = self.terminals.get_mut(session) else { return; };
        if terminal.session_id != session
            || self.state.active_session.as_deref() != Some(terminal.session_id.as_str())
            || terminal.host_epoch != self.client.host_epoch
            || !remote_snapshot_is_current(&terminal.snapshot, &snapshot)
        {
            return;
        }
        terminal.snapshot = snapshot;
        let finished = snapshot_requires_close(&terminal.snapshot);
        let session = terminal.session_id.clone();
        let binding = terminal.binding.clone();
        let contract = terminal.contract.clone();
        if finished && self.pending_terminal_return.is_none() {
            if let Some(queue) = self.terminal_input_queue.remove(&session) {
                if !queue.text.is_empty() {
                    self.status = format!(
                        "{} символов не доставлены: hosted terminal завершился",
                        queue.text.chars().count()
                    );
                }
            }
            self.terminal_status = "Hosted terminal завершился; возвращаю GUI через close/lease/SessionView".into();
            self.begin_terminal_release(&session, &binding, &contract, None, false);
        }
    }

    fn on_terminal_write_reply(&mut self, command: &CommandEnvelope, host: &desk::HostReply) {
        let tracked = self.pending_terminal_writes.remove(&command.request_id);
        if !tracked { return; }
        let target = self.terminal_write_targets.remove(&command.request_id);
        if host.outcome != "accepted" {
            // Admitted bytes are never resent: an accepted-but-rejected or
            // unknown outcome may already have had an effect.
            self.terminal_status = format!(
                "Hosted terminal write {} ({}): {}; автоматического повтора нет",
                host.outcome, host.code, host.message
            );
            if host.outcome == "unknown" {
                self.status = "Судьба отправленных байт неизвестна; повтор не выполняется".into();
                self.desk.last_notice = "Судьба отправленных байт неизвестна; повтор не выполняется".into();
            }
        }
        if let Some(target) = target { self.pump_terminal_input(&target.session_id); }
    }

    fn send_gui_lease_for_return(&mut self) {
        let Some(pending) = self.pending_terminal_return.as_ref() else { return; };
        if pending.step != TerminalStep::Lease { return; }
        let payload = terminal_lease_payload("gui", &pending.binding, pending.contract.token());
        let session = pending.session_id.clone();
        let epoch = self.client.host_epoch;
        match self.command(OP_TERMINAL_LEASE, serde_json::json!({"session_id": session}), payload) {
            Ok(request_id) => {
                if let Some(pending) = self.pending_terminal_return.as_mut() {
                    pending.request_id = request_id;
                    pending.host_epoch = epoch;
                }
                self.terminal_status = "Возвращаю ввод в чат…".into();
            }
            Err(error) => self.fail_terminal_return(format!("terminal.lease gui после lifecycle receipt не отправлен: {}", short_chars(&error, 300))),
        }
    }

    fn on_terminal_close_reply(&mut self, command: &CommandEnvelope, host: &desk::HostReply) {
        let matches = self.pending_terminal_return.as_ref().is_some_and(|pending|
            pending.step == TerminalStep::Close && pending.request_id == command.request_id);
        if !matches { return; }
        if host.outcome != "accepted" {
            self.fail_terminal_return(format!("Hosted terminal close отклонён ({}): {}", host.code, host.message));
            return;
        }
        let Some(pending) = self.pending_terminal_return.as_mut() else { return; };
        if self.client.host_epoch != pending.host_epoch {
            self.fail_terminal_return("Host epoch изменился между close и ответом".into());
            return;
        }
        let result_id = host.result.get("terminal_id").and_then(Value::as_str).unwrap_or("");
        if !result_id.is_empty() && result_id != pending.terminal_id {
            self.fail_terminal_return("Close receipt относится к другому terminal_id".into());
            return;
        }
        // Validate authority before adopting a canonical local binding.
        let receipt_contract = TerminalContract::from_lease(&host.result);
        if !receipt_contract.is_not_older_than(&pending.contract) {
            self.fail_terminal_return("Close receipt откатывает generation".into());
            return;
        }
        let actual_thread = host.result.get("thread_id").and_then(Value::as_str).unwrap_or("").to_string();
        if !actual_thread.is_empty() {
            pending.binding.thread_id = actual_thread.clone();
            self.terminal_thread = actual_thread.clone();
            if let Some(terminal) = self.terminals.get_mut(&pending.session_id).filter(|terminal|
                terminal.session_id == pending.session_id && terminal.terminal_id == pending.terminal_id)
            {
                terminal.binding.thread_id = actual_thread;
            }
        }
        let actual_endpoint = host.result.get("endpoint").and_then(Value::as_str).unwrap_or("").to_string();
        if !actual_endpoint.is_empty() {
            pending.binding.endpoint = actual_endpoint.clone();
            self.terminal_endpoint = actual_endpoint.clone();
            if let Some(terminal) = self.terminals.get_mut(&pending.session_id).filter(|terminal|
                terminal.session_id == pending.session_id && terminal.terminal_id == pending.terminal_id)
            {
                terminal.binding.endpoint = actual_endpoint;
            }
        }
        pending.contract.merge(&receipt_contract);
        pending.step = TerminalStep::Lease;
        self.terminal_contract = pending.contract.clone();
        self.terminal_thread = pending.binding.thread_id.clone();
        self.send_gui_lease_for_return();
    }

    fn on_terminal_lease(&mut self, command: &CommandEnvelope, host: &desk::HostReply) {
        if self.emergency_lease_reply(command, host) { return; }
        let open = self.pending_terminal_open.as_ref()
            .is_some_and(|pending| pending.step == TerminalStep::Lease && pending.request_id == command.request_id);
        if open {
            let Some((binding, epoch)) = self.pending_terminal_open.as_ref()
                .and_then(|pending| pending.launch.as_ref().map(|launch| (launch.binding(), pending.host_epoch)))
            else {
                self.fail_terminal_open("Lease terminal не имеет точной native привязки".into());
                return;
            };
            if host.outcome != "accepted" {
                self.fail_terminal_open(format!("Lease terminal отклонён ({}): {}", host.code, host.message));
                return;
            }
            if self.client.host_epoch != epoch {
                self.fail_terminal_open("Host epoch изменился между запросом lease и ответом; hosted terminal не открыт".into());
                return;
            }
            let receipt_endpoint = host.result.get("endpoint").and_then(Value::as_str).unwrap_or("");
            let receipt_thread = host.result.get("thread_id").and_then(Value::as_str).unwrap_or("");
            let lease_session = self.pending_terminal_open.as_ref()
                .map(|pending| pending.session_id.clone()).unwrap_or_default();
            let provisional = self.state.session(&lease_session)
                .is_some_and(|item| item.native_binding_provisional);
            let foreign_thread = self.terminals.iter().any(|(id, terminal)|
                id != &lease_session
                    && normalized_terminal_thread(Some(terminal.binding.thread_id.as_str()))
                        == normalized_terminal_thread(Some(receipt_thread)));
            let lease_ok = host.result.get("owner").and_then(Value::as_str) == Some("terminal")
                && receipt_endpoint == binding.endpoint
                && terminal_thread_advance_allowed(
                    &binding.thread_id,
                    receipt_thread,
                    provisional,
                    foreign_thread,
                );
            if !lease_ok {
                self.fail_terminal_open("Accepted lease terminal не совпадает с endpoint/thread запроса".into());
                return;
            }
            // The receipt is authoritative for the binding the next confirm
            // inspect must attest; adopt a durable thread advance before it.
            if !receipt_thread.is_empty() {
                if let Some(pending) = self.pending_terminal_open.as_mut() {
                    if let Some(launch) = pending.launch.as_mut() {
                        launch.thread_id = receipt_thread.to_string();
                    }
                }
            }
            let receipt_contract = TerminalContract::from_lease(&host.result);
            let stale = self.pending_terminal_open.as_ref()
                .is_some_and(|pending| !receipt_contract.is_not_older_than(&pending.contract));
            if stale {
                self.fail_terminal_open("Accepted lease terminal откатывает generation; hosted terminal не открыт".into());
                return;
            }
            if let Some(pending) = self.pending_terminal_open.as_mut() {
                pending.contract.merge(&receipt_contract);
                pending.step = TerminalStep::Confirm;
            }
            self.request_terminal_confirm_open();
            return;
        }
        let returning = self.pending_terminal_return.as_ref()
            .is_some_and(|pending| pending.step == TerminalStep::Lease && pending.request_id == command.request_id);
        if !returning { return; }
        let Some((binding, epoch)) = self.pending_terminal_return.as_ref()
            .map(|pending| (pending.binding.clone(), pending.host_epoch))
        else { return; };
        if host.outcome != "accepted" {
            self.fail_terminal_return(format!("Host отклонил возврат ввода ({}): {}", host.code, host.message));
            return;
        }
        if self.client.host_epoch != epoch {
            self.fail_terminal_return("Host epoch изменился между запросом возврата и ответом".into());
            return;
        }
        // A new native thread may have been created inside the TUI after the
        // terminal lease. The host's accepted reply is the current actual
        // thread; reusing the pre-TUI empty thread would make a legitimate
        // return unconfirmable. Endpoint and owner stay exact; an accepted
        // receipt with an empty endpoint is the known producer defect and is
        // rejected below.
        let actual_thread = host.result.get("thread_id").and_then(Value::as_str).unwrap_or("").to_string();
        if !terminal_gui_receipt_matches(host, &binding) {
            self.fail_terminal_return("Accepted lease gui не совпадает с текущим endpoint/owner".into());
            return;
        }
        let receipt_contract = TerminalContract::from_lease(&host.result);
        let stale = self.pending_terminal_return.as_ref()
            .is_some_and(|pending| !receipt_contract.is_not_older_than(&pending.contract));
        if stale {
            self.fail_terminal_return("Accepted lease gui откатывает generation; возврат не подтверждён".into());
            return;
        }
        let actual_binding = TerminalBinding { endpoint: binding.endpoint.clone(), thread_id: actual_thread };
        self.terminal_thread = actual_binding.thread_id.clone();
        self.terminal_contract.merge(&receipt_contract);
        if let Some(pending) = self.pending_terminal_return.as_mut() {
            pending.step = TerminalStep::Confirm;
            pending.binding = actual_binding;
            pending.contract.merge(&receipt_contract);
        }
        self.request_terminal_confirm_return();
    }

    fn request_terminal_confirm_return(&mut self) {
        let Some(pending) = self.pending_terminal_return.as_ref() else { return; };
        if pending.step != TerminalStep::Confirm { return; }
        let session = pending.session_id.clone();
        let epoch = self.client.host_epoch;
        match self.command(OP_SESSION_INSPECT, serde_json::json!({"session_id": session}), serde_json::json!({})) {
            Ok(request_id) => {
                if let Some(pending) = self.pending_terminal_return.as_mut() {
                    pending.request_id = request_id;
                    pending.host_epoch = epoch;
                }
                self.terminal_status = "Возвращаю ввод в чат…".into();
            }
            Err(error) => self.fail_terminal_return(format!("SessionView возврата не запрошен: {}", short_chars(&error, 300))),
        }
    }

    fn handle_return_confirm(
        &mut self,
        session: &str,
        host: &desk::HostReply,
        view: Option<fractal_execution::presentation::SessionView>,
    ) {
        if host.outcome != "accepted" {
            self.fail_terminal_return(format!("Host не подтвердил SessionView возврата ({}): {}", host.code, host.message));
            return;
        }
        let Some(view) = view else {
            self.fail_terminal_return("SessionView возврата не разобран".into());
            return;
        };
        let Some(pending) = self.pending_terminal_return.clone() else { return; };
        let binding = pending.binding.clone();
        let expected = pending.contract.clone();
        let hosted = HostedView::from_value(&host.result);
        if !gui_return_identity_matches(session, &pending, &view, &hosted, self.client.host_epoch)
            || !hosted_lease_releases_gui(&view.terminal, &host.result, &binding)
        {
            self.fail_terminal_return("SessionView не подтверждает exact session/terminal/epoch/endpoint/lease gui".into());
            return;
        }
        let view_contract = TerminalContract::from_view(&host.result);
        if !gui_return_contract_agrees(&view_contract, &expected) {
            self.fail_terminal_return("SessionView возврата не совпадает с exact input generation/token".into());
            return;
        }
        self.terminal_contract.merge(&view_contract);
        self.finish_terminal_return();
    }

    fn fail_terminal_return(&mut self, reason: String) {
        if let Some(pending) = self.pending_terminal_return.as_ref() {
            self.terminal_return_failure = Some(TerminalReturnFailure {
                session_id: pending.session_id.clone(),
                terminal_id: pending.terminal_id.clone(),
                host_epoch: pending.host_epoch,
                binding: pending.binding.clone(),
            });
        }
        self.pending_terminal_return = None;
        self.terminal_open = true;
        self.terminal_status = "Возврат ввода не подтверждён".into();
        self.status = "Возврат ввода не подтверждён".into();
        eprintln!("fractal-window native return: {reason}");
    }

    fn finish_terminal_return(&mut self) {
        let Some(pending) = self.pending_terminal_return.take() else { return; };
        self.terminals.remove(&pending.session_id);
        // A return belongs to its exact session. A late return of another tab
        // must not close or mark the active tab's terminal.
        if self.state.active_session.as_deref() == Some(pending.session_id.as_str()) {
            self.sync_terminal_view_for_active();
            self.pending_terminal_remote = None;
            self.pending_terminal_writes.clear();
            self.terminal_return_failure = None;
            self.pending_terminal_retry = None;
        }
        self.desk.set_terminal_state(&pending.session_id, "", false, false);
        self.status = pending.open_failure.unwrap_or_else(|| "Ввод возвращён в чат".into());
    }

    fn terminal_send_input(&mut self, text: &str) -> bool {
        if self.pending_terminal_return.as_ref().is_some_and(|pending|
            self.state.active_session.as_deref() == Some(pending.session_id.as_str()))
        {
            return false;
        }
        let Some(terminal) = self.terminal() else { return false; };
        if self.state.active_session.as_deref() != Some(terminal.session_id.as_str()) {
            self.terminal_status = "Hosted terminal принадлежит другой вкладке: ввод удерживается".into();
            return false;
        }
        if terminal.renderer_token.is_empty() {
            self.terminal_status = "Hosted terminal без renderer token: ввод недоступен".into();
            return false;
        }
        let target = TerminalInputTarget::of(terminal);
        let session = target.session_id.clone();
        // A replaced PTY must not receive bytes addressed to the old one. Keep
        // the exact old bytes out of the new terminal and say what was lost.
        if let Some(existing) = self.terminal_input_queue.get(&session) {
            if existing.target != target {
                let lost = existing.text.chars().count();
                self.terminal_input_queue.remove(&session);
                self.terminal_status = format!(
                    "{lost} символов не отправлены: PTY этой вкладки заменён; новый PTY не получает старый ввод"
                );
            }
        }
        let queue = self.terminal_input_queue.entry(session.clone())
            .or_insert_with(|| DeferredTerminalInput { target: target.clone(), text: String::new() });
        queue.text.push_str(text);
        self.pump_terminal_input(&session);
        true
    }

    /// Admit at most one write per PTY. Bytes wait in their exact-receipt order
    /// for an admitted write's reply, so the bounded control lane is never
    /// flooded and no tail is dropped by a late `lane full` refusal.
    fn pump_terminal_input(&mut self, session: &str) {
        if self.terminal_write_targets.values().any(|target| target.session_id == session) {
            return;
        }
        let Some(queue) = self.terminal_input_queue.get(session) else { return; };
        if queue.text.is_empty() { self.terminal_input_queue.remove(session); return; }
        let target = queue.target.clone();
        let current = self.terminals.get(session).map(TerminalInputTarget::of);
        if current.as_ref() != Some(&target) {
            let lost = self.terminal_input_queue.remove(session)
                .map(|queue| queue.text.chars().count()).unwrap_or(0);
            if lost > 0 {
                self.terminal_status = format!(
                    "{lost} символов не отправлены: терминал этой вкладки уже заменён"
                );
            }
            return;
        }
        let text = self.terminal_input_queue.remove(session).map(|queue| queue.text).unwrap_or_default();
        let payload = terminal_write_payload(&target.terminal_id, &target.renderer_token, &text);
        match self.command(OP_TERMINAL_WRITE, serde_json::json!({"session_id": target.session_id.clone()}), payload) {
            Ok(request_id) => {
                self.pending_terminal_writes.insert(request_id.clone());
                self.terminal_write_targets.insert(request_id, target);
                if !self.terminal_input_queue.contains_key(session) {
                    self.terminal_status = "Hosted terminal write отправлен".into();
                }
            }
            Err(error) => {
                // `send` returns Err only before admission. These exact bytes
                // were never sent, so retaining them in order is safe.
                let pending = self.terminal_input_queue.entry(session.to_string())
                    .or_insert_with(|| DeferredTerminalInput { target: target.clone(), text: String::new() });
                pending.text = format!("{text}{}", pending.text);
                self.terminal_status = format!(
                    "Ввод удержан: {} байт не допущены control lane; повтор только после отказа до допуска ({})",
                    pending.text.len(), short_chars(&error, 160)
                );
            }
        }
    }

    /// Propose the view's real grid to the owned PTY exactly once per distinct
    /// size. A poll at the same size does not send another resize.
    fn maybe_resize_terminal(&mut self, ui: &AppWindow) {
        if self.terminal().is_none()
            || self.pending_terminal_return.is_some()
            || self.pending_terminal_remote.is_some()
            || self.terminal_resize_pending.is_some()
        {
            return;
        }
        let Some(terminal) = self.terminal() else { return; };
        if self.state.active_session.as_deref() != Some(terminal.session_id.as_str()) || terminal.renderer_token.is_empty() {
            return;
        }
        let cs = ui.global::<crate::ChatState>();
        let Some((cols, rows)) = terminal_resize_target(
            self.terminal_size,
            cs.get_term_geometry_cols(),
            cs.get_term_geometry_rows(),
        ) else {
            return;
        };
        let terminal_id = terminal.terminal_id.clone();
        let renderer_token = terminal.renderer_token.clone();
        let session = terminal.session_id.clone();
        let payload = terminal_resize_payload(&terminal_id, &renderer_token, cols, rows);
        match self.command(OP_TERMINAL_RESIZE, serde_json::json!({"session_id": session}), payload) {
            Ok(request_id) => {
                self.terminal_resize_pending = Some(TerminalResizePending {
                    request_id,
                    terminal_id,
                    cols,
                    rows,
                });
            }
            Err(error) => {
                // Suppress a tight retry loop at the same geometry; a later
                // window size change or a new terminal can try again.
                self.terminal_size = (cols, rows);
                self.terminal_status = format!("Hosted terminal resize не отправлен: {}", short_chars(&error, 300));
            }
        }
    }

    fn on_terminal_resize_reply(&mut self, command: &CommandEnvelope, host: &desk::HostReply) {
        let matches = self.terminal_resize_pending.as_ref().is_some_and(|pending|
            pending.request_id == command.request_id);
        if !matches { return; }
        let Some(pending) = self.terminal_resize_pending.take() else { return; };
        if self.terminal().is_none_or(|terminal| terminal.terminal_id != pending.terminal_id) {
            return;
        }
        if host.outcome != "accepted" {
            self.terminal_size = (pending.cols, pending.rows);
            self.terminal_status = format!("Hosted terminal resize отклонён ({}): {}", host.code, host.message);
            return;
        }
        let cols = host.result.get("cols").and_then(Value::as_u64);
        let rows = host.result.get("rows").and_then(Value::as_u64);
        if cols == Some(u64::from(pending.cols)) && rows == Some(u64::from(pending.rows)) {
            self.terminal_size = (pending.cols, pending.rows);
            self.terminal_status = format!("Hosted terminal · сетка {}×{}", pending.cols, pending.rows);
        } else {
            // Do not repeat an accepted size the receipt did not confirm.
            self.terminal_size = (pending.cols, pending.rows);
            self.terminal_status = "Hosted terminal resize receipt не подтвердил запрошенную сетку".into();
        }
    }

    fn poll_terminal(&mut self, ui: &AppWindow) {
        self.pump_terminal_open();
        self.maybe_resize_terminal(ui);
        if self.terminal().is_none()
            || self.pending_terminal_return.is_some()
            || self.pending_terminal_remote.is_some()
            || self.terminal_snapshot_request.is_some()
            || self.terminal_snapshot_at.elapsed() < Duration::from_millis(100)
        {
            return;
        }
        let Some(terminal) = self.terminal() else { return; };
        if self.state.active_session.as_deref() != Some(terminal.session_id.as_str()) { return; }
        let terminal_id = terminal.terminal_id.clone();
        let session = terminal.session_id.clone();
        self.terminal_snapshot_at = Instant::now();
        match self.command(
            OP_TERMINAL_SNAPSHOT,
            serde_json::json!({"session_id": session}),
            serde_json::json!({"terminal_id": terminal_id, "cell_encoding": "packed-v1"}),
        ) {
            Ok(request_id) => self.terminal_snapshot_request = Some(request_id),
            Err(error) => self.terminal_status = format!("Hosted terminal snapshot не отправлен: {}", short_chars(&error, 300)),
        }
    }

    /// Consume the optional contract fields only from the owned terminal's
    /// accepted view. This refreshes the captured thread/token/generation after
    /// `/clear` and after peer attach; a stale or other-tab view is ignored.
    fn observe_owned_terminal_view(
        &mut self,
        view: &fractal_execution::presentation::SessionView,
        raw: &Value,
    ) {
        if self.terminal().is_none()
            || view.summary.id != self.terminal_session
            || self.client.host_epoch != self.terminal_host_epoch
            || view.terminal.lease != "terminal"
            || view.terminal.endpoint != self.terminal_endpoint
        {
            return;
        }
        let hosted = HostedView::from_value(raw);
        if let Some(terminal) = self.terminal() {
            if !hosted.terminal_id.is_empty() && hosted.terminal_id != terminal.terminal_id {
                return;
            }
        }
        if let Some(terminal) = self.terminal_mut() {
            terminal.background = hosted.background;
        }
        self.terminal_background = hosted.background;
        self.desk.set_terminal_state(&view.summary.id, &hosted.terminal_id, hosted.hosted_alive, hosted.background);
        let incoming = TerminalContract::from_view(raw);
        if !has_nonzero_generation(incoming.input_generation, incoming.peer_generation, incoming.connection_seq) {
            // 0/absence is a current detach (not a stale rollback). Do not
            // move the thread from an unversioned view; only capture the
            // explicit no-current-peer state.
            self.terminal_contract.merge(&incoming);
            return;
        }
        if !incoming.is_not_older_than(&self.terminal_contract) { return; }
        let previous_thread = self.terminal_thread.clone();
        let previous_seq = self.terminal_contract.connection_seq;
        self.terminal_thread = refreshed_terminal_thread(&self.terminal_thread, &view.terminal.thread_id).to_string();
        self.terminal_contract.merge(&incoming);
        if previous_thread != self.terminal_thread {
            self.terminal_status = format!(
                "Native thread подтверждён host · thread {} · generation {}",
                self.terminal_thread,
                self.terminal_contract.input_generation.map(|value| value.to_string()).unwrap_or_else(|| "unknown".into())
            );
        } else if previous_seq != self.terminal_contract.connection_seq {
            self.terminal_status = format!(
                "Native connection обновлён · seq {} · peer {}",
                self.terminal_contract.connection_seq.map(|value| value.to_string()).unwrap_or_else(|| "unknown".into()),
                self.terminal_contract.peer_generation.map(|value| value.to_string()).unwrap_or_else(|| "unknown".into())
            );
        }
    }

    fn terminal_reclaim(&mut self) {
        if self.emergency.is_some() { self.reclaim_emergency(); }
        else if self.terminal_open || self.terminal().is_some() { self.terminal_close(); }
    }

    fn terminal_send(&mut self, text: &str) {
        if self.pending_terminal_return.is_some() {
            self.terminal_status = "Ввод удерживается до accepted terminal.lease owner gui".into();
            return;
        }
        if self.terminal().is_none() {
            self.terminal_status = "Ввод удерживается: hosted terminal ещё не привязан".into();
            return;
        }
        let _ = self.terminal_send_input(text);
    }

    fn terminal_key(&mut self, text: &str, control: bool, alt: bool, shift: bool, meta: bool) {
        let lower = text.to_lowercase();
        if control && shift && (lower == "v" || lower == "м") {
            self.terminal_paste();
            return;
        }
        if control && shift && (lower == "c" || lower == "с") {
            self.terminal_copy();
            return;
        }
        if shift && text == "\u{f727}" {
            self.terminal_paste();
            return;
        }
        if let Some(sequence) = terminal_key_sequence(text, control, alt, shift, meta) {
            self.terminal_send(&sequence);
        }
    }

    fn terminal_key_name(&mut self, name: &str, control: bool, alt: bool, shift: bool, meta: bool) {
        if name == "insert" && shift {
            self.terminal_paste();
            return;
        }
        if let Some(sequence) = terminal_named_key_sequence(name, control, alt, shift, meta) {
            self.terminal_send(&sequence);
        }
    }

    fn terminal_paste(&mut self) {
        if self.pending_terminal_return.is_some() || self.terminal().is_none() {
            self.terminal_send("");
            return;
        }
        let Some(text) = clipboard::read_text() else {
            self.terminal_status = "Буфер обмена недоступен или пуст".into();
            return;
        };
        match terminal_paste_sequence(&text) {
            Some(sequence) => { let _ = self.terminal_send(&sequence); }
            None => { self.terminal_status = "Буфер обмена пуст".into(); }
        }
    }

    fn terminal_copy(&mut self) {
        let text = self.terminal()
            .filter(|terminal| self.state.active_session.as_deref() == Some(terminal.session_id.as_str()))
            .and_then(|terminal| r4::selected_terminal_text(&terminal.terminal_id)
                .or_else(|| terminal.snapshot.selection_text()));
        let Some(text) = text else {
            self.terminal_status = "В терминале нет выделения".into();
            return;
        };
        if clipboard::write_text(&text) {
            self.terminal_status = format!("Выделение скопировано · {} символов", text.chars().count());
        } else {
            self.terminal_status = "Буфер обмена недоступен для записи".into();
        }
    }

    fn terminal_enter(&mut self) {
        if self.pending_terminal_return.is_some() {
            self.terminal_status = "Ввод удерживается до accepted terminal.lease owner gui".into();
            return;
        }
        if self.terminal().is_none() {
            self.terminal_status = "Enter удерживается: hosted terminal ещё не привязан".into();
            return;
        }
        let _ = self.terminal_send_input("\r");
    }

    fn terminal_close(&mut self) {
        // Never hand the lease back while accepted user bytes are still only
        // queued locally: that would drop the tail without telling anyone.
        if let Some(session) = self.state.active_session.clone() {
            let queued = self.terminal_input_queue.get(&session)
                .map(|queue| queue.text.chars().count()).unwrap_or(0);
            if queued > 0 {
                self.terminal_status = format!(
                    "Возврат ввода отложен: {queued} символов ещё не допущены control lane"
                );
                self.status = self.terminal_status.clone();
                return;
            }
        }
        if self.pending_terminal_return.is_some() {
            self.terminal_status = "Ожидаю accepted terminal.lease owner gui; ввод удерживается".into();
            return;
        }
        if self.pending_terminal_remote.is_some() {
            self.fail_remote_open("Открытие hosted terminal отменено; draft сохранён".into());
            return;
        }
        if let Some(pending) = self.pending_terminal_open.take() {
            if pending.step != TerminalStep::Inspect {
                if let Some(launch) = pending.launch {
                    self.begin_terminal_release(
                        &pending.session_id,
                        &launch.binding(),
                        &pending.contract,
                        Some("Открытие native TUI отменено; draft сохранён".into()),
                        true,
                    );
                    return;
                }
            }
            self.terminal_open = false;
            self.terminal_status.clear();
            self.status = "Открытие native TUI отменено; draft сохранён".into();
            return;
        }
        if self.terminal().is_none() {
            self.terminal_open = false;
            self.terminal_status.clear();
            return;
        }
        let session_id = self.terminal_session.clone();
        let binding = TerminalBinding {
            endpoint: self.terminal_endpoint.clone(),
            thread_id: self.terminal_thread.clone(),
        };
        let contract = self.terminal_contract.clone();
        let terminal_id = self.terminal().expect("checked terminal").terminal_id.clone();
        let failed = self.terminal_return_failure.as_ref().is_some_and(|failure|
            return_failure_matches(failure, &session_id, &terminal_id, self.client.host_epoch, &binding));
        if failed {
            if self.pending_terminal_retry.is_some() {
                self.terminal_status = "Проверяю возврат ввода…".into();
                return;
            }
            match self.command(OP_SESSION_INSPECT, serde_json::json!({"session_id": session_id.clone()}), Value::Null) {
                Ok(request_id) => {
                    self.pending_terminal_retry = Some(TerminalReturnRetry {
                        session_id,
                        request_id,
                        host_epoch: self.client.host_epoch,
                        terminal_id: terminal_id.clone(),
                        binding,
                        contract,
                    });
                    self.terminal_open = true;
                    self.terminal_status = "Проверяю возврат ввода…".into();
                }
                Err(error) => {
                    self.terminal_open = true;
                    self.terminal_status = "Возврат ввода не подтверждён".into();
                    eprintln!("fractal-window native return reconcile not sent: {}", short_chars(&error, 300));
                }
            }
            return;
        }
        self.begin_terminal_release(&session_id, &binding, &contract, None, true);
    }

    fn on_terminal_return_retry(&mut self, command: &CommandEnvelope, host: &desk::HostReply) {
        let Some(retry) = self.pending_terminal_retry.take() else { return; };
        if self.client.host_epoch != retry.host_epoch
            || command.target.get("session_id").and_then(Value::as_str) != Some(retry.session_id.as_str())
            || self.state.active_session.as_deref() != Some(retry.session_id.as_str())
        {
            self.terminal_status = "Проверка возврата устарела".into();
            return;
        }
        let Some(current) = self.terminal() else {
            self.terminal_status = "Возврат ввода не подтверждён".into();
            return;
        };
        if current.session_id != retry.session_id || current.terminal_id != retry.terminal_id {
            self.terminal_return_failure = None;
            self.terminal_status = "Возврат ввода не подтверждён".into();
            return;
        }
        if host.outcome != "accepted" {
            self.terminal_status = "Возврат ввода не подтверждён".into();
            return;
        }
        let view = match serde_json::from_value::<fractal_execution::presentation::SessionView>(host.result.clone()) {
            Ok(view) if view.summary.id == retry.session_id => view,
            _ => {
                self.terminal_status = "Возврат ввода не подтверждён".into();
                return;
            }
        };
        let hosted = HostedView::from_value(&host.result);
        if hosted.terminal_id != retry.terminal_id
            || view.terminal.endpoint.is_empty()
            || normalized_terminal_thread(Some(view.terminal.thread_id.as_str()))
                != normalized_terminal_thread(Some(retry.binding.thread_id.as_str()))
        {
            self.terminal_status = "Возврат ввода не подтверждён".into();
            return;
        }
        let view_contract = TerminalContract::from_view(&host.result);
        if !view_contract.is_not_older_than(&retry.contract) {
            self.terminal_status = "Возврат ввода не подтверждён".into();
            return;
        }
        let binding = TerminalBinding {
            endpoint: view.terminal.endpoint.clone(),
            thread_id: view.terminal.thread_id.clone(),
        };
        let mut contract = retry.contract.clone();
        contract.merge(&view_contract);
        self.terminal_endpoint = binding.endpoint.clone();
        self.terminal_thread = binding.thread_id.clone();
        self.terminal_contract.merge(&view_contract);
        if let Some(current) = self.terminal_mut() {
            current.binding = binding.clone();
            current.contract.merge(&view_contract);
        }
        self.begin_terminal_release(&retry.session_id, &binding, &contract, None, true);
    }

    fn terminal_background_action(&mut self) {
        if self.pending_terminal_mutation.is_some() {
            self.terminal_status = "Ожидаю ответ host по предыдущему terminal lifecycle action".into();
            return;
        }
        let Some(terminal) = self.terminal() else {
            self.terminal_status = "Нет текущего hosted terminal для фона".into();
            return;
        };
        let payload = terminal_lifecycle_payload(&terminal.terminal_id, &terminal.renderer_token);
        let session_id = terminal.session_id.clone();
        let terminal_id = terminal.terminal_id.clone();
        let binding = terminal.binding.clone();
        let contract = terminal.contract.clone();
        let epoch = self.client.host_epoch;
        match self.command(OP_TERMINAL_BACKGROUND, serde_json::json!({"session_id": session_id.clone()}), payload) {
            Ok(request_id) => {
                self.pending_terminal_mutation = Some(TerminalMutation {
                    session_id,
                    terminal_id,
                    request_id,
                    host_epoch: epoch,
                    kind: TerminalMutationKind::Background,
                    binding,
                    contract,
                });
                self.terminal_status = "Оставляю точный hosted terminal в фоне; жду canonical view".into();
            }
            Err(error) => self.terminal_status = format!("Фон не запрошен: {}", short_chars(&error, 300)),
        }
    }

    fn terminal_terminate_action(&mut self) {
        if self.pending_terminal_mutation.is_some() {
            self.terminal_status = "Ожидаю ответ host по предыдущему terminal lifecycle action".into();
            return;
        }
        let Some(terminal) = self.terminal() else {
            self.terminal_status = "Нет текущего hosted terminal для завершения".into();
            return;
        };
        let payload = terminal_lifecycle_payload(&terminal.terminal_id, &terminal.renderer_token);
        let session_id = terminal.session_id.clone();
        let terminal_id = terminal.terminal_id.clone();
        let binding = terminal.binding.clone();
        let contract = terminal.contract.clone();
        let epoch = self.client.host_epoch;
        match self.command(OP_TERMINAL_TERMINATE, serde_json::json!({"session_id": session_id.clone()}), payload) {
            Ok(request_id) => {
                self.pending_terminal_mutation = Some(TerminalMutation {
                    session_id,
                    terminal_id,
                    request_id,
                    host_epoch: epoch,
                    kind: TerminalMutationKind::Terminate,
                    binding,
                    contract,
                });
                self.terminal_status = "Завершаю точный hosted terminal; жду actual closed".into();
            }
            Err(error) => self.terminal_status = format!("Завершение не запрошено: {}", short_chars(&error, 300)),
        }
    }

    fn request_terminal_verify(&mut self, pending: &TerminalMutation) {
        match self.command(OP_SESSION_INSPECT, serde_json::json!({"session_id": pending.session_id}), Value::Null) {
            Ok(request_id) => {
                self.pending_terminal_verify = Some(PendingTerminalVerify {
                    session_id: pending.session_id.clone(),
                    request_id,
                    host_epoch: pending.host_epoch,
                    kind: pending.kind,
                    terminal_id: pending.terminal_id.clone(),
                    binding: pending.binding.clone(),
                    contract: pending.contract.clone(),
                });
                self.terminal_status = "Wait actual SessionView lifecycle state before success".into();
            }
            Err(error) => self.terminal_status = format!("Lifecycle view не запрошен: {}", short_chars(&error, 300)),
        }
    }

    fn on_terminal_mutation_reply(&mut self, command: &CommandEnvelope, host: &desk::HostReply) {
        let matches = self.pending_terminal_mutation.as_ref().is_some_and(|pending|
            pending.request_id == command.request_id);
        if !matches { return; }
        let Some(mut pending) = self.pending_terminal_mutation.take() else { return; };
        if !mutation_reply_matches(&pending, command, self.terminals.get(&pending.session_id), self.client.host_epoch) {
            self.terminal_status = "Lifecycle reply не совпадает с frozen session/terminal/epoch/binding; current view не изменён".into();
            return;
        }
        if host.outcome != "accepted" {
            self.terminal_status = format!("Host lifecycle action отклонён ({}): {}", host.code, host.message);
            return;
        }
        let receipt_contract = TerminalContract::from_lease(&host.result);
        pending.contract.merge(&receipt_contract);
        if let Some(terminal) = self.terminal_mut() { terminal.contract.merge(&receipt_contract); }
        self.terminal_contract.merge(&receipt_contract);
        match pending.kind {
            TerminalMutationKind::Background => {
                // Receipt alone is not success: require canonical SessionView
                // with the same terminal, background=true and terminal owner.
                self.request_terminal_verify(&pending);
            }
            TerminalMutationKind::Terminate => {
                // An accepted or closing-only receipt is not completion. Wait
                // for an explicit canonical hosted_alive=false, then reuse the
                // existing GUI-lease/SessionView handback guard.
                self.request_terminal_verify(&pending);
            }
        }
    }

    fn on_terminal_verify_reply(&mut self, command: &CommandEnvelope, host: &desk::HostReply) {
        let matches = self.pending_terminal_verify.as_ref().is_some_and(|pending|
            pending.request_id == command.request_id);
        if !matches { return; }
        let Some(pending) = self.pending_terminal_verify.take() else { return; };
        if !verify_reply_matches(&pending, command, self.terminals.get(&pending.session_id), self.client.host_epoch) {
            self.terminal_status = "Lifecycle verify reply устарел и не изменяет current view".into();
            return;
        }
        if host.outcome != "accepted" {
            self.terminal_status = format!("Lifecycle view не принят ({}): {}", host.code, host.message);
            return;
        }
        let view = match serde_json::from_value::<fractal_execution::presentation::SessionView>(host.result.clone()) {
            Ok(view) => view,
            Err(_) => {
                self.terminal_status = "Lifecycle SessionView не разобран; current view не изменён".into();
                return;
            }
        };
        let hosted = HostedView::from_value(&host.result);
        let view_contract = TerminalContract::from_view(&host.result);
        if view.summary.id != pending.session_id
            || hosted.terminal_id != pending.terminal_id
            || view.terminal.endpoint != pending.binding.endpoint
            || normalized_terminal_thread(Some(view.terminal.thread_id.as_str()))
                != normalized_terminal_thread(Some(pending.binding.thread_id.as_str()))
            || !view_contract.is_not_older_than(&pending.contract)
            || !view_contract.agrees_with(&pending.contract)
        {
            self.terminal_status = "Lifecycle view не совпадает с frozen session/terminal/binding/contract; current view не изменён".into();
            return;
        }
        match pending.kind {
            TerminalMutationKind::Background => {
                if hosted.hosted_alive && hosted.background && view.terminal.lease == "terminal" {
                    self.apply_terminal_background(&pending.session_id, &pending.terminal_id, &pending.binding, true);
                } else {
                    self.terminal_status = "Host не подтвердил canonical background=true с текущим input ownership; фон не показан как успех".into();
                }
            }
            TerminalMutationKind::Terminate => {
                if !explicit_hosted_alive_false(&host.result) {
                    self.terminal_status = "Terminate receipt не содержит observed hosted_alive=false; композер остаётся заблокирован".into();
                    return;
                }
                // A confirmed dead terminal cannot become live again under
                // the same ID. Keep its renderer only for guarded handback.
                if let Some(terminal) = self.terminal_mut() {
                    terminal.snapshot.finished = true;
                }
                self.desk.set_terminal_state(&pending.session_id, &pending.terminal_id, false, false);
                let mut contract = pending.contract.clone();
                contract.merge(&view_contract);
                self.begin_terminate_handback(&pending, contract);
            }
        }
    }

    fn apply_terminal_background(
        &mut self,
        session_id: &str,
        terminal_id: &str,
        binding: &TerminalBinding,
        background: bool,
    ) {
        let Some(terminal) = self.terminals.get_mut(session_id).filter(|terminal|
            terminal.session_id == session_id
                && terminal.terminal_id == terminal_id
                && terminal.binding == *binding)
        else { return; };
        terminal.background = background;
        self.terminal_background = background;
        self.desk.set_terminal_state(session_id, terminal_id, true, background);
        self.terminal_status = "Терминал оставлен в фоне; input lease не передан другому GUI".into();
    }

    fn begin_terminate_handback(&mut self, pending: &PendingTerminalVerify, contract: TerminalContract) {
        if self.pending_terminal_return.is_some() {
            self.terminal_status = "Уже ожидаю existing GUI handback; новый terminate lease не отправлен".into();
            return;
        }
        self.pending_terminal_return = Some(TerminalReturn {
            session_id: pending.session_id.clone(),
            step: TerminalStep::Lease,
            request_id: String::new(),
            host_epoch: pending.host_epoch,
            terminal_id: pending.terminal_id.clone(),
            binding: pending.binding.clone(),
            contract,
            open_failure: None,
        });
        self.terminal_open = true;
        self.terminal_status = "Actual terminal closed; подтверждаю matching GUI lease/SessionView".into();
        self.send_gui_lease_for_return();
    }

    fn journal_terminal_action(&mut self, session_id: &str, action: &str) {
        if action != "return" && action != "finish" {
            self.status = "Неизвестное действие терминала в журнале".into();
            return;
        }
        if self.terminals.contains_key(session_id) {
            if action == "finish" {
                self.terminal_terminate_action();
            } else {
                self.status = "Терминал уже открыт в этой вкладке".into();
            }
            return;
        }
        if self.terminal().is_some() {
            self.status = "Сначала верните управление текущему hosted terminal; чужой renderer не перехватывается".into();
            return;
        }
        if self.pending_terminal_return.is_some() || self.pending_terminal_open.is_some()
            || self.pending_terminal_remote.is_some()
        {
            self.status = "Журнал ждёт завершения текущего terminal transition".into();
            return;
        }
        self.pending_journal_terminal = Some(JournalTerminalAction {
            session_id: session_id.to_string(),
            action: action.to_string(),
        });
        self.select_session(session_id);
        self.open_terminal_with_input(None);
    }

    fn refresh_optional_memory_state(&mut self, session: &str) {
        match self.command(OP_MEMORY_STATE, serde_json::json!({"session_id": session}), Value::Null) {
            Ok(request) => { self.optional_memory_requests.insert(request); }
            Err(error) => {
                self.last_rule.remove(session);
                eprintln!("fractal-window optional memory refresh unavailable: {error}");
            }
        }
    }

    fn memory_view(&mut self) {
        let Some(session_id) = self.state.active_session.clone() else {
            self.status = "Сначала откройте сессию".into();
            return;
        };
        // Ask the host for the actual current address; a verification tab may
        // have received the rule from a different source history.
        let _ = self.command(OP_MEMORY_STATE, serde_json::json!({"session_id": session_id.clone()}), Value::Null);
        self.status = match self.last_rule.get(&session_id) {
            Some(revision) => format!(
                "Запрашиваю актуальный адрес; известно r{} · {}/{}",
                revision.revision, revision.memory_id, revision.source_id
            ),
            None => "Запрашиваю адрес правила у host…".into(),
        };
    }

    fn start_unbound(&mut self) {
        if self.pending_terminal_open.is_some() {
            self.cancel_terminal_open("Создание нового разговора отменило открытие hosted terminal; draft сохранён");
        }
        if self.pending_terminal_remote.is_some() {
            self.fail_remote_open("Создание нового разговора отменило hosted terminal open; draft сохранён".into());
        }
        let intent = desk::Desk::unbound_session_intent(&self.provider());
        if let Err(error) = self.dispatch_intent(intent) {
            self.status = error;
        }
    }

    fn create_project(&mut self, parent: String, name: String) {
        match desk::Desk::create_project_intent(&parent, &name) {
            Err(error) => self.status = error,
            Ok(intent) => {
                let edit=self.desk.view_edit();
                match self.dispatch_intent(intent) {
                    Ok(request) => {
                        self.project_requests.insert(request,edit);
                        self.status = "Создание каталога отправлено host. Имя сохранено до ответа.".into();
                    }
                    Err(error) => self.status=error,
                }
            }
        }
    }

    fn attach_file(&mut self, path: String) {
        let Some(session_id) = self.active_id() else {
            self.status = "Нет сессии для вложения".into();
            return;
        };
        self.attach_file_to(&session_id, path);
    }

    fn attach_file_to(&mut self, session_id: &str, path: String) {
        match self.desk.stage_attachment(session_id, &path) {
            Err(error) => self.status = error,
            Ok((local_id, intent)) => match self.dispatch_intent(intent) {
                Ok(request_id) => {
                    if let Err(error) = self.desk.bind_prepare(request_id, session_id, &local_id) {
                        self.status = error;
                    } else {
                        self.status = "Файл выбран. Жду prepare. Исходный файл не читается соседним каталогом.".into();
                    }
                }
                Err(error) => self.status = error,
            },
        }
    }

    fn insert_native(&mut self, command_id: String) {
        let Some(session_id) = self.active_id() else { return; };
        let Some(text) = self.desk.completion_insert(&session_id, &command_id) else {
            self.status = "Команда не подставляется: её нет в доступном native-каталоге.".into();
            return;
        };
        self.draft_changed(text.clone());
        self.native_completions.insert(session_id, (command_id, text));
        self.status = "Команда подставлена в черновик и не отправлена.".into();
    }

    fn continue_selected(&mut self) {
        let Some(session_id) = self.active_id() else { return; };
        if self.continue_requests.values().any(|(source, _)| source == &session_id) {
            self.status = "Подготовка продолжения уже ожидает подтверждения".into();
            return;
        }
        match self.desk.confirm_continue(&session_id) {
            Err(error) => self.status = error,
            Ok(intent) => {
                let edit = self.desk.view_edit();
                match self.dispatch_intent(intent) {
                    Ok(request) => { self.continue_requests.insert(request, (session_id, edit)); }
                    Err(error) => self.status = error,
                }
            }
        }
    }

    fn answer_permission_id(&mut self, option_id: String) {
        let Some(face) = self.current_permission_face() else {
            self.status = "Нет активного запроса разрешения".into();
            return;
        };
        if desk::Desk::permission_choice(
            &face.options.iter().map(|(id, kind, _)| (id.clone(), kind.clone())).collect::<Vec<_>>(),
            &option_id,
        ).is_err() {
            self.status = "Вариант не предлагался этим запросом. Подпись и порядок не выбирают ответ.".into();
            return;
        }
        let payload = serde_json::json!({
            "session_id": face.session_id,
            "connection_epoch": face.connection_epoch,
            "permission_id": face.permission_id,
            "option": option_id,
        });
        match self.command(OP_CHAT_PERMISSION, Value::Null, payload) {
            Ok(_) => self.status = "Ответ на exact native permission отправлен".into(),
            Err(error) => self.status = short_chars(&error, 300),
        }
    }

    fn activity_row(&self, row_id: &str) -> Option<desk::ActivityRow> {
        if let Some(row) = self.desk.activity.iter().find(|row| row.id == row_id).cloned() {
            return Some(row);
        }
        if self.desk.activity_was_loaded() {
            return None;
        }
        self.state.works.iter().find_map(|work| {
            let mut row = desk::ActivityRow::from_activity(&fractal_execution::presentation::work_activity_view(work));
            row.id = desk::activity_public_id(&row);
            (row.id == row_id).then_some(row)
        })
    }

    fn open_activity(&mut self, row_id: String) {
        let primary = self.active_id();
        if let Some(row) = self.activity_row(&row_id) {
            self.desk.present_activity(&row);
            self.status = format!(
                "Фон справа. Основная вкладка {} не сменена, черновик сохранён, новых прав нет. {}",
                primary.unwrap_or_else(|| "—".into()),
                self.desk.side_reason
            );
        } else {
            self.status = "Запись не найдена в снимке и на загруженных страницах activity.".into();
        }
    }

    fn close_activity_view(&mut self) {
        self.desk.close_activity_detail();
        self.status = "Панель работы закрыта. Основная беседа и черновик на месте.".into();
    }

    fn continue_activity_page(&mut self) {
        match self.desk.continue_activity() {
            Ok(intent) => {
                self.ask_page("activity", intent, true);
                self.status = "Запрошено продолжение списка работ.".into();
            }
            Err(error) => self.status = error,
        }
    }

    /// A fresh E1 home opens on an ordinary composer without asking the user
    /// to find the New-session control first. Projects and existing history
    /// keep their own selection; only a truly empty home gets this one tab.
    fn ensure_clean_tab(&mut self) {
        if self.active_id().is_some() || self.startup_session_request.is_some() {
            return;
        }
        let Some(payload) = clean_tab_payload(&self.state) else { return; };
        match self.command(OP_SESSION_CREATE, Value::Null, payload) {
            Ok(request_id) => {
                self.startup_session_request = Some(request_id);
                self.status = "Открываю чистый разговор в композере.".into();
            }
            Err(error) => {
                self.status = format!("Чистый разговор не создан: {}", short_chars(&error, 300));
            }
        }
    }

    fn new_session(&mut self) {
        self.correction_mode = None;
        if self.selected_project_id().is_none() {
            self.start_unbound();
            return;
        }
        let project = self.selected_project_id();
        match self.command(OP_SESSION_CREATE, Value::Null, serde_json::json!({"provider": self.provider(), "project_id": project})) {
            Ok(_) => self.status = "Разговор создан".into(),
            Err(e) => { eprintln!("fractal-window new session: {e}"); self.status = short_chars(&e, 300); }
        }
    }

    fn select_session(&mut self, id: &str) {
        if self.pending_terminal_open.as_ref().is_some_and(|pending| pending.session_id != id) {
            self.cancel_terminal_open("Вкладка изменилась; открытие hosted terminal отменено, draft сохранён");
        }
        if self.pending_terminal_remote.as_ref().is_some_and(|pending| pending.session_id != id) {
            self.fail_remote_open("Вкладка изменилась; hosted terminal open отменён, draft сохранён".into());
        }
        if self.correction_mode.is_some() && !correction_mode_matches(self.correction_mode.as_ref(), Some(id)) {
            self.correction_mode = None;
        }
        if let Some(previous) = self.active_id() {
            if previous != id {
                self.force_scroll = false;
                self.suggested_page = None;
                if let Some(text) = self.desk.composer(&previous).map(str::to_string) {
                    if self.desk.dirty_sessions().iter().any(|(session, _)| session == &previous) {
                        self.flush_draft(&previous, &text);
                    }
                }
            }
        }
        self.desk.select_local(id);
        self.desk.mark_view_dirty();
        self.state.active_session = Some(id.to_string());
        self.state.active_project = self.session_projects.get(id).cloned().unwrap_or_else(|| {
            self.state.project_of_session(id).map(|project| project.id.clone())
        });
        self.desk.selected_project = self.state.active_project.clone();
        self.inspect_inflight.remove(id);
        self.desk.runtime_lines.remove(id);
        match self.command(OP_SESSION_SELECT, serde_json::json!({"session_id": id}), Value::Null) {
            Ok(_) => self.status = self.desk.take_input_notice(id, self.client.host_epoch)
                .unwrap_or_else(|| "Разговор открыт".into()),
            Err(e) => { eprintln!("fractal-window select session: {e}"); self.status = short_chars(&e, 300); }
        }
        self.save_view();
        self.reconcile_selected();
        // Show this exact tab's own terminal and pending question, or none.
        // Another tab's live PTY/question is not adopted and is not closed here.
        self.sync_terminal_view_for_active();
        self.refresh_permissions_for_active();
    }

    fn ensure_selected_header(&mut self) {
        let Some(id) = self.active_id() else { return; };
        if self.state.session(&id).is_some() || self.inspected_sessions.contains_key(&id) { return; }
        let row = self.desk.sessions.iter().find(|row| row.id == id);
        let mut item = fractal_execution::Session::new(row.map(|row| row.provider.as_str()).unwrap_or(""),
            row.map(|row| row.title.as_str()).unwrap_or("Загрузка сессии"));
        item.id = id.clone();
        if let Some(row) = row { self.session_projects.insert(id.clone(), row.project_id.clone()); }
        self.inspected_sessions.insert(id, item);
        self.prune_inspected();
    }

    fn prune_inspected(&mut self) {
        while self.inspected_sessions.len() > 64 {
            let victim = self.inspected_sessions.iter().filter(|(id, _)| {
                let id = id.as_str();
                !self.desk.open_tabs.iter().any(|open| open == id) && self.active_id().as_deref() != Some(id)
                    && self.desk.side_session.as_deref() != Some(id) && self.body_reader.session_id() != Some(id)
                    && !self.queued_submits.contains_key(id) && !self.desk.sends.values().any(|capture| capture.session_id == id)
            }).min_by_key(|(_, item)| item.updated_at).map(|(id, _)| id.clone());
            let Some(id) = victim else { break; };
            self.inspected_sessions.remove(&id); self.session_projects.remove(&id);
        }
    }

    fn close_local_view(&mut self, id: &str) {
        self.provider_switches.remove(id);
        if self.pending_terminal_open.as_ref().is_some_and(|pending| pending.session_id == id) {
            self.cancel_terminal_open("Вкладка закрыта; открытие hosted terminal отменено, draft сохранён");
        }
        if self.pending_terminal_remote.as_ref().is_some_and(|pending| pending.session_id == id) {
            self.fail_remote_open("Вкладка закрыта; hosted terminal open отменён, draft сохранён".into());
        }
        if self.correction_mode.as_ref().is_some_and(|(session, _)| session == id) {
            self.correction_mode = None;
        }
        self.desk.close_local(id);
        if self.desk.side_session.as_deref() != Some(id) && self.body_reader.session_id() != Some(id) {
            self.inspected_sessions.remove(id); self.session_projects.remove(id);
        }
    }

    fn requested_model(&self) -> String {
        self.active_id().as_ref().and_then(|id| self.desk.config.get(id)).map(|face| face.requested_model.clone())
            .filter(|value| !value.is_empty()).or_else(|| self.active().map(|session| session.model.clone())).unwrap_or_default()
    }

    fn requested_effort(&self) -> String {
        self.active_id().as_ref().and_then(|id| self.desk.config.get(id)).map(|face| face.requested_effort.clone())
            .or_else(|| self.active().map(|session| session.effort.clone())).unwrap_or_default()
    }

    /// Exact model/effort basis for this session's next ordinary send. It is
    /// captured before the request and never re-read from another tab.
    fn config_basis_for(&self, session: &str) -> (String, String) {
        let face = self.desk.config.get(session);
        let model = face.map(|face| face.requested_model.clone()).filter(|value| !value.is_empty())
            .or_else(|| self.state.session(session).map(|session| session.model.clone())).unwrap_or_default();
        let effort = face.map(|face| face.requested_effort.clone()).filter(|value| !value.is_empty())
            .or_else(|| self.state.session(session).map(|session| session.effort.clone())).unwrap_or_default();
        (model, effort)
    }

    /// Head line for one exact turn. Only an accepted receipt for this attempt
    /// (in-process ledger) or the durable `last_sent` for the same attempt is
    /// used. A later composer selection is never consulted.
    fn turn_receipt_line(&self, session_id: &str, attempt: Option<&str>) -> String {
        let session = self.state.session(session_id).or_else(|| self.inspected_sessions.get(session_id));
        turn_receipt_line_from(session_id, session, &self.turn_receipts, attempt)
    }

    /// Exact addressed decisions shown to this user. Permissions are real host
    /// requests; continuation appears only when the host recovery offer is
    /// explicitly Continue. Unknown/failed/needs-human without a supported
    /// operation is deliberately absent.
    fn waiting_decisions(&self) -> Vec<DecisionItem> {
        let active = self.active_id();
        let current_request = self.current_permission_face().map(|face| face.permission_id);
        let mut decisions = permission_decisions(&self.permissions, &self.state, active.as_deref(), current_request.as_deref());
        if let Some(session) = self.active() {
            let unknown_message = session.messages.iter().any(|message| message.status == "unknown");
            if self.desk.recovery_offer(&session.id, session.in_flight.as_deref(), unknown_message) == desk::RecoveryOffer::Continue {
                let attempt = session.in_flight.clone()
                    .or_else(|| session.last_sent.as_ref().map(|sent| sent.attempt_id.clone()))
                    .unwrap_or_default();
                decisions.push(WaitingDecision {
                    session: session.id.clone(),
                    work: session.work_id.clone().unwrap_or_default(),
                    attempt,
                    request: format!("recovery-{}", session.recovery_basis),
                    kind: "recovery".into(),
                    question: "Работа прервана. Продолжение только явной кнопкой, без слепого повтора.".into(),
                    detail: "Это отдельное предложение продолжения, а не автоматический повтор.".into(),
                    owner: "вы · эта вкладка".into(),
                    operations: "Продолжить".into(),
                    here: true,
                    options: vec![("continue".into(), "Продолжить".into(), "явное продолжение".into(), true)],
                });
            }
        }
        decisions.into_iter().map(|decision| DecisionItem {
            session: decision.session.into(),
            work: decision.work.into(),
            attempt: decision.attempt.into(),
            request: decision.request.into(),
            kind: decision.kind.into(),
            question: decision.question.into(),
            detail: decision.detail.into(),
            owner: decision.owner.into(),
            operations: decision.operations.into(),
            here: decision.here,
            options: ModelRc::from(Rc::new(VecModel::from(decision.options.into_iter().map(|(id, title, detail, enabled)| Choice {
                id: id.into(), title: title.into(), detail: detail.into(), enabled,
            }).collect::<Vec<_>>()))),
        }).collect()
    }

    fn active_models_for(&self, session: Option<&str>) -> Vec<ModelChoice> {
        enabled_models(&self.all_models, session.and_then(|id| self.disabled_models.get(id)))
    }

    fn model_is_active(&self, session: &str, model: &str) -> bool {
        !self.disabled_models.get(session).is_some_and(|set| set.contains(model))
    }

    fn toggle_model_activation(&mut self, model: String) {
        let Some(session) = self.active_id() else {
            self.status = "Сначала откройте разговор".into();
            return;
        };
        if !self.all_models.iter().any(|choice| choice.id == model) {
            self.status = "Модель больше не предложена проверенным каталогом".into();
            return;
        }
        let active = self.model_is_active(&session, &model);
        if active && self.requested_model() == model {
            self.status = "Сначала выберите другую модель; действующую модель нельзя выключить из-под текущего Send".into();
            return;
        }
        let disabled = self.disabled_models.entry(session.clone()).or_default();
        if active { disabled.insert(model.clone()); } else { disabled.remove(&model); }
        self.models = self.active_models_for(Some(&session));
        self.status = if active {
            format!("Модель {model} выключена в параметрах разговора")
        } else {
            format!("Модель {model} включена в параметрах разговора")
        };
    }

    fn observe_switch_binding(&mut self, session: &str, provider: &str, has_native: bool) {
        match self.provider_switches.get(session) {
            Some(ProviderSwitch::AwaitingBinding | ProviderSwitch::Unconfirmed(_)) if provider == "dsh" && !has_native => {
                self.provider_switches.insert(session.to_owned(), ProviderSwitch::Prepared);
            }
            Some(ProviderSwitch::AwaitingBinding | ProviderSwitch::Unconfirmed(_) | ProviderSwitch::Prepared)
                if provider == "dsh" && has_native => { self.provider_switches.remove(session); }
            Some(ProviderSwitch::Prepared) if provider != "dsh" => { self.provider_switches.remove(session); }
            _ => {}
        }
    }

    fn switch_provider(&mut self, provider: String) {
        if !fractal_execution::model::PROVIDERS.contains(&provider.as_str()) {
            self.status = "Неизвестный CLI".into();
            return;
        }
        if let Some(session) = self.active() {
            let id = session.id.clone();
            if self.provider_switches.get(&id).is_some_and(ProviderSwitch::pending) { return; }
            if session.provider == provider && (provider == "dsh" || self.provider_switches.contains_key(&id)) {
                self.provider_switches.remove(&id);
                return;
            }
            if session.provider == "codex" && provider == "dsh" {
                if self.session_is_busy(&id) || self.desk.stop_pending(&id) {
                    self.status = "Идёт ход — дождитесь окончания или нажмите «Стоп».".into();
                    return;
                }
                if self.terminal_owned_by_active() {
                    self.status = "Ввод этой вкладки передан терминалу.".into();
                    return;
                }
                let switch = match self.command(OP_SESSION_SWITCH_PROVIDER, serde_json::json!({"session_id": id}), serde_json::json!({"provider": provider})) {
                    Ok(request) => ProviderSwitch::Requested(request),
                    Err(error) => ProviderSwitch::Notice(format!("Не удалось запросить смену исполнителя: {}", short_chars(&error, 200))),
                };
                self.provider_switches.insert(id, switch);
                return;
            }
        }
        self.correction_mode = None;
        let existing = self.state.active_project().and_then(|p| {
            p.sessions.iter().filter(|s| s.provider == provider && !s.is_work())
                .max_by_key(|s| s.updated_at).map(|s| s.id.clone())
        });
        if let Some(id) = existing {
            self.select_session(&id);
        } else {
            match self.command(OP_SESSION_CREATE, Value::Null, serde_json::json!({"provider": provider, "project_id": self.state.active_project})) {
                Ok(_) => self.status = format!("Выбран {provider}"),
                Err(e) => { eprintln!("fractal-window provider: {e}"); self.status = short_chars(&e, 300); }
            }
        }
    }

    fn open_project(&mut self, path: String) {
        let p = PathBuf::from(path.trim().trim_matches('"').trim_matches('\''));
        if !p.is_dir() {
            self.status = format!("Каталог не найден: {}", p.display());
            return;
        }
        let edit=self.desk.view_edit();
        match self.command(OP_PROJECT_ENSURE, Value::Null, serde_json::json!({"path": p.display().to_string()})) {
            Ok(request) => {
                self.project_requests.insert(request,edit);
                self.status = "Открываю выбранный каталог; ожидаю подтверждение host".into();
            }
            Err(e) => { eprintln!("fractal-window project: {e}"); self.status = short_chars(&e, 300); }
        }
    }

    fn set_config(&mut self, model: String, effort: String) {
        let Some(session_id) = self.active_id() else { return; };
        self.set_session_config(session_id, model, effort);
    }

    fn set_model_selected(&mut self, model: String) {
        let mut effort = self.requested_effort();
        if let Some(choice) = self.all_models.iter().find(|choice| choice.id == model) {
            if choice.efforts.is_empty() {
                effort.clear();
            } else if !choice.efforts.iter().any(|offered| offered.id == effort) {
                effort = if choice.efforts.iter().any(|offered| offered.id == choice.default_effort) {
                    choice.default_effort.clone()
                } else { String::new() };
            }
        }
        self.set_config(model, effort);
    }

    fn set_mode_selected(&mut self,mode:String) {
        let Some(id)=self.active_id() else{return;};
        if self.session_is_busy(&id) || self.active().is_some_and(|session|session.is_work())
            || self.queued_config_changes.contains_key(&id) {
            self.status="Режим CLI меняется после завершения текущего хода и подтверждения параметров".into();return;
        }
        match self.desk.request_mode(&id,&mode) {
            Err(error)=>self.status=error,
            Ok(intent)=>match self.dispatch_intent(intent) {
                Ok(request)=>{self.desk.note_config(request,&id);self.status="Режим запрошен; effective изменится после native подтверждения".into();}
                Err(error)=>{self.desk.config_enqueue_failed(&id);self.status=error;}
            }
        }
    }

    fn flush_config_changes(&mut self) {
        let changes: Vec<_> = self.queued_config_changes.iter().map(|(id, pair)| (id.clone(), pair.clone())).collect();
        for (id, (model, effort)) in changes {
            if !self.desk.config.get(&id).is_some_and(|face| !face.request_inflight && face.revision.is_some()) { continue; }
            self.queued_config_changes.remove(&id);
            self.set_session_config(id, model, effort);
        }
    }

    fn set_session_config(&mut self, session_id: String, model: String, effort: String) {
        if self.desk.config.get(&session_id).is_some_and(|face| face.request_inflight) {
            match self.desk.queue_model_choice(&session_id, &model, &effort) {
                Ok(()) => {
                    self.queued_config_changes.insert(session_id, (model, effort));
                    self.status = "Новые параметры ждут подтверждения предыдущего изменения.".into();
                }
                Err(error) => self.status = error,
            }
            return;
        }
        if self.session_is_busy(&session_id) {
            self.status = "Эта сессия занята. Параметры другого окна можно менять; этот ход сохраняет свои.".into();
        }
        match self.desk.request_model(&session_id, &model, &effort) {
            Err(error) => self.status = error,
            Ok(intent) => match self.dispatch_intent(intent) {
                Ok(request_id) => {
                    self.desk.note_config(request_id, &session_id);
                    self.status = "Параметры отправлены. Жду подтверждение host; прошлый ход не переписан.".into();
                }
                Err(error) => {
                    self.desk.config_enqueue_failed(&session_id);
                    self.status = short_chars(&error, 300);
                }
            },
        }
    }

    fn stop(&mut self) {
        let Some(session) = self.active().cloned() else { return; };
        if self.queued_submits.remove(&session.id).is_some() {
            self.submit_config_basis.remove(&session.id);
            self.queued_corrections.remove(&session.id);
            self.status = "Ввод отменён до отправки модели. Черновик сохраняется.".into();
            self.busy = self.session_is_busy(&session.id);
            return;
        }
        if session.is_work() {
            // The window stops the attempt it observed. If the host has already
            // moved to a newer attempt generation, the stale Stop is refused
            // instead of stopping the new worker.
            let attempt = session.in_flight.clone().or_else(|| {
                self.desk.runtime_face(&session.id, self.client.host_epoch)
                    .filter(|runtime| runtime.busy).and_then(|runtime| runtime.attempt_id.clone())
            });
            let payload = attempt.as_ref().map(|id| serde_json::json!({"attempt_id": id})).unwrap_or_else(|| serde_json::json!({}));
            match self.command(OP_CHAT_STOP, serde_json::json!({"session_id": session.id}), payload) {
                Ok(request_id) => {
                    self.desk.note_stop(request_id, &session.id, attempt.as_deref().unwrap_or(""));
                    self.status = "Stop coordinated native attempt запрошен; revoke отдельно".into();
                }
                Err(e) => self.status = short_chars(&e, 300),
            }
            return;
        }
        let pending_send = self.desk.sends.values().any(|capture| capture.session_id == session.id);
        let attempt = session.in_flight.clone().or_else(|| {
            self.desk.runtime_face(&session.id, self.client.host_epoch)
                .filter(|runtime| runtime.busy).and_then(|runtime| runtime.attempt_id.clone())
        }).or_else(|| if pending_send { None } else { self.held_stop_attempt(&session.id).map(str::to_string) });
        if attempt.is_none() && !pending_send {
            self.status = "Нет активного хода".into();
            return;
        }
        let payload = attempt.as_ref().map(|id| serde_json::json!({"attempt_id": id})).unwrap_or_else(|| serde_json::json!({}));
        match self.command(OP_CHAT_STOP, serde_json::json!({"session_id": session.id}), payload) {
            Ok(request_id) => {
                self.desk.note_stop(request_id.clone(), &session.id, attempt.as_deref().unwrap_or(""));
                self.stopping = true;
                let message = format!("Stop сессии {} запрошен. Подтверждение остановки ожидается.", session.id);
                if let Some(attempt_id) = attempt.filter(|attempt| !attempt.is_empty()) {
                    let notice = StopNotice {
                        session_id: session.id.clone(),
                        attempt_id,
                        message: message.clone(),
                    };
                    self.pending_stop_requests.insert(request_id, notice.clone());
                    self.stop_notice = Some(notice);
                } else {
                    self.stop_notice = None;
                }
                self.status = message;
            }
            Err(e) => self.status = short_chars(&e, 300),
        }
    }

    fn answer_permission(&mut self, action: String) {
        let Some(p) = self.current_permission() else {
            self.status = "Нет активного запроса разрешения".into();
            return;
        };
        let Some(option) = pick_permission_option(&p, &action) else {
            self.status = "У CLI нет подходящего варианта разрешения".into();
            return;
        };
        let Some(face) = self.current_permission_face() else { return; };
        let payload = serde_json::json!({"session_id": face.session_id, "connection_epoch": face.connection_epoch, "permission_id": face.permission_id, "option": option});
        match self.command(OP_CHAT_PERMISSION, Value::Null, payload) {
            Ok(_) => self.status = "Ответ на exact native permission отправлен".into(),
            Err(e) => { eprintln!("fractal-window permission: {e}"); self.status = short_chars(&e, 300); }
        }
    }

    fn current_permission(&self) -> Option<PermissionRequest> {
        let face = self.current_permission_face()?;
        Some(PermissionRequest {
            id: face.permission_id,
            title: face.title,
            detail: face.detail,
            options: face.options.into_iter().map(|(id, kind, label)| PermissionOption { id, kind, label }).collect(),
        })
    }

    fn context_text(&self) -> String {
        if self.context_size > 0 {
            format!("{} / {}", self.context_used, self.context_size)
        } else if self.context_used > 0 {
            format!("{} (размер окна неизвестен)", self.context_used)
        } else {
            "неизвестен".into()
        }
    }

    fn native_note(&self) -> String {
        let Some(id) = self.active_id() else { return "Нет выбранной сессии".into(); };
        if let Some(line) = self.desk.runtime_lines.get(&id) {
            return line.clone();
        }
        let mode = self.desk.config.get(&id).and_then(|face| face.modes.first()).map(|mode| {
            format!("{} · {} · {}", mode.id, mode.enforcement, if mode.reason.is_empty() { "причина не передана" } else { mode.reason.as_str() })
        });
        match self.active().and_then(|session| session.native_session_id.as_deref()) {
            Some(native) => format!("{} · {}{}", self.provider(), short_id(native), mode.map(|text| format!(" · {text}")).unwrap_or_default()),
            None => format!("{} · native binding пока неизвестен{}", self.provider(), mode.map(|text| format!(" · {text}")).unwrap_or_default()),
        }
    }

    fn current_permission_face(&self) -> Option<desk::PermissionFace> {
        let id = self.active_id()?;
        if let Some(face) = self.desk.permissions.get(&id).and_then(|rows| rows.first()) {
            return Some(face.clone());
        }
        let view = self.permissions.iter().find(|view| view.session_id == id)?;
        Some(desk::PermissionFace {
            session_id: view.session_id.clone(),
            connection_epoch: view.connection_epoch,
            permission_id: view.request.id.clone(),
            title: view.request.title.clone(),
            detail: view.request.detail.clone(),
            options: view.request.options.iter().map(|option| (option.id.clone(), option.kind.clone(), option.label.clone())).collect(),
        })
    }

    fn set_status(&mut self, text: String) {
        eprintln!("fractal-window: {text}");
        self.status = short_chars(&text, 400);
    }

    fn feed_signature(&self, session: &fractal_execution::Session) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        session.id.hash(&mut h);
        session.provider.hash(&mut h);
        session.mode.hash(&mut h);
        session.native_session_id.hash(&mut h);
        session.model.hash(&mut h);
        session.effort.hash(&mut h);
        session.messages.len().hash(&mut h);
        for m in &session.messages {
            m.id.hash(&mut h);
            m.role.hash(&mut h);
            m.author.hash(&mut h);
            m.body.hash(&mut h);
            m.status.hash(&mut h);
        }
        if let Some(sent) = session.last_sent.as_ref() {
            sent.attempt_id.hash(&mut h);
            sent.model.hash(&mut h);
            sent.effort.hash(&mut h);
        }
        for (key, (model, effort)) in &self.turn_receipts {
            if key.starts_with(&format!("{}/", session.id)) {
                key.hash(&mut h);
                model.hash(&mut h);
                effort.hash(&mut h);
            }
        }
        for m in &self.models {
            m.id.hash(&mut h);
        }
        for w in self.state.works.iter().filter(|w| w.session_id == session.id) {
            w.work_id.hash(&mut h);
            w.stage.hash(&mut h);
            w.stage_label.hash(&mut h);
            w.updated_at_ms.hash(&mut h);
            w.result_text.hash(&mut h);
            w.last_error.hash(&mut h);
            self.expanded_work.contains(&w.work_id).hash(&mut h);
        }
        self.connected.hash(&mut h);
        self.context_used.hash(&mut h);
        self.context_size.hash(&mut h);
        if let Some(p) = self.current_permission() {
            p.id.hash(&mut h);
            p.title.hash(&mut h);
            p.detail.hash(&mut h);
        }
        h.finish()
    }

    fn shown_body(&self, session_id: &str, message: &ChatMessage) -> String {
        if let Some(full) = self.desk.history_complete_body(session_id, &message.id) {
            return full.to_string();
        }
        if let Some(partial) = self.desk.history_body(session_id, &message.id) {
            if partial.len() > message.body.len() {
                return format!("{partial}\n… фрагмент, чтение history продолжается");
            }
        }
        message.body.clone()
    }

    fn message_card(&self, session_id: &str, m: &ChatMessage, attempt: Option<&str>) -> EventExample {
        let body = self.shown_body(session_id, m);
        match m.role.as_str() {
            "you" => card("user", if m.author.is_empty() { format!("ВЫ · {}", provider_display(&self.provider())) } else { m.author.clone() }, body, self.provider()),
            "assistant" => {
                let body = if m.status == "streaming" { format!("{body}▌") } else { body };
                let title = if m.author.is_empty() { provider_display(&self.provider()).to_string() } else { m.author.clone() };
                // The turn head shows the receipt of this exact attempt, not
                // the model/effort the composer shows right now.
                card("text", title, body, self.turn_receipt_line(session_id, attempt))
            }
            "tool" => {
                if m.author.eq_ignore_ascii_case("thought") || m.author.eq_ignore_ascii_case("reasoning") {
                    reasoning_card(format!("Мысли · {}", tool_state_label(&m.status)), desk::bounded_tool_text(&body),
                        self.turn_receipt_line(session_id, attempt))
                } else {
                    tool_card(session_id, &fractal_execution::handoff::ToolRecord {
                        call_id: m.id.clone(), name: m.author.clone(), status: m.status.clone(),
                        detail: body, evidence: None,
                    })
                }
            }
            "notice" => card("notice", body, "", ""),
            "error" => {
                let lower = body.to_ascii_lowercase();
                let kind = if lower.contains("quota") || body.contains("квот") { "quota" }
                    else if lower.contains("auth") || body.contains("авторизац") { "auth" }
                    else { "interrupted" };
                card(kind, body, "", "")
            }
            _ => card("text", m.author.clone(), body, ""),
        }
    }

    fn display_stage(stage: &str) -> &'static str {
        match stage {
            "issued" | "assignment_accepted" | "worker_running" => "running",
            "result_ready" => "result",
            "return_deferred" | "return_sending" => "awaiting-return",
            "native_accepted" => "native-accepted",
            "output_observed" => "output-observed",
            "direct_outcome" => "result",
            "continued" | "continuation_terminal" => "continued",
            "revoke_requested" => "revoke-requested",
            "revoke_adopted" => "revoked",
            "unknown" => "unknown",
            "failed" => "failed",
            "partial" => "partial",
            "stale_revoked" | "stale_revision" | "stale" => "stale",
            "stopped" => "stopped",
            "stop-requested" => "stop-unconfirmed",
            _ => "unavailable",
        }
    }

    fn work_example(&self, work: &WorkRecord) -> WorkExample {
        let facts = work
            .facts
            .iter()
            .map(|f| WorkFact {
                label: f.label.clone().into(),
                value: f.value.clone().into(),
                status: f.status.clone().into(),
                source: f.source.clone().into(),
                event_ref: f.event_ref.clone().into(),
                epistemic: f.epistemic.clone().into(),
            })
            .collect::<Vec<_>>();
        let quote = if !work.result_text.is_empty() {
            short_chars(&work.result_text, 8000)
        } else if work.direct_outcome {
            String::new()
        } else {
            String::new()
        };
        let quote_title = if !work.result_text.is_empty() {
            format!(
                "Результат исполнителя · {} · reference, не сообщение пользователя",
                short_id(if work.result_id.is_empty() { &work.work_id } else { &work.result_id })
            )
        } else {
            String::new()
        };
        let tech = format!(
            "work={} rev={} bind={} thread={} assignment={} attempt={} result={} notification={} continuation={}",
            short_chars(&work.work_id, 24),
            work.revision,
            short_chars(&work.binding_id, 20),
            short_chars(&work.native_thread_id, 20),
            short_chars(&work.assignment_id, 20),
            short_chars(&work.attempt_id, 20),
            short_chars(&work.result_id, 20),
            short_chars(&work.notification_id, 20),
            short_chars(&work.continuation_id, 20),
        );
        WorkExample {
            key: work.work_id.clone().into(),
            executor: "Codex → dsh".into(),
            subject: short_chars(work.goal.lines().next().unwrap_or(""), 140).into(),
            stage: if work.direct_outcome { "result" } else { Self::display_stage(&work.stage) }.into(),
            stage_label: work.stage_label.clone().into(),
            needs_human: work.needs_human,
            facts: ModelRc::from(Rc::new(VecModel::from(facts))),
            quote_title: quote_title.into(),
            quote: quote.into(),
            note: short_chars(&work.last_error, 2000).into(),
            tech: tech.into(),
            can_inspect: work.can_inspect,
            can_revoke: work.can_revoke,
            can_stop: work.can_stop,
        }
    }

    fn work_card(&self, work: &WorkRecord) -> EventExample {
        let mut out = card("work", "", "", "");
        out.work = self.work_example(work);
        out.expanded = self.expanded_work.contains(&work.work_id);
        out
    }

    fn build_feed(&self, session: &fractal_execution::Session) -> (Vec<EventExample>, Vec<EventExample>, Vec<EventExample>) {
        let mut page1 = Vec::new();
        let mut page2 = Vec::new();
        let mut page3 = Vec::new();
        if session.messages.is_empty() && self.desk.history_entries(&session.id).is_empty() {
            page1.push(meta_card(format!("{} · новая сессия. Введите задачу или /help.", provider_display(&self.provider()))));
        }
        let known: HashSet<&str> = session.messages.iter().map(|message| message.id.as_str()).collect();
        let mut history_attempt: Option<String> = None;
        for entry in self.desk.history_entries(&session.id) {
            if known.contains(entry.message_id.as_str()) { continue; }
            if entry.role == "you" {
                history_attempt = entry.message_id.strip_prefix("user-").map(str::to_string);
            }
            let message = ChatMessage {
                id: entry.message_id, role: entry.role, author: entry.author, body: entry.body,
                status: if entry.complete { entry.status } else { format!("{} · фрагмент", entry.status) },
                meta: String::new(), updated_at: 0,
                display_mode: String::new(), display_raw: None,
                origin_id: String::new(),
            };
            page1.push(self.message_card(&session.id, &message, history_attempt.as_deref()));
        }
        // Paging offsets, message IDs and hashes belong to Svedeniya/reader.
        // Ordinary replies remain ordinary conversation entries.
        if self.snapshot.history_truncated {
            page1.push(meta_card("Снимок истории неполный. Недостающие сообщения дочитываются через history.page."));
        }
        let mut attempt: Option<String> = None;
        for m in &session.messages {
            if m.role == "you" {
                attempt = m.id.strip_prefix("user-").map(str::to_string);
            }
            let entry = self.message_card(&session.id, m, attempt.as_deref());
            if m.role == "tool" { page2.push(entry.clone()); }
            page1.push(entry);
            if m.role == "error" || m.role == "notice" { page3.push(self.message_card(&session.id, m, attempt.as_deref())); }
        }
        for work in self.state.works.iter().filter(|w| w.session_id == session.id) {
            page1.push(self.work_card(work));
        }
        if let Some(p) = self.current_permission() {
            page1.push(permission_card(&p));
            page3.push(permission_card(&p));
        }
        if page2.is_empty() { page2.push(meta_card("Действий текущего хода пока нет")); }
        if page3.is_empty() { page3.push(meta_card("Границы: разрешения, ошибки и каталог")); }
        let models = if self.models.is_empty() {
            "Модели · каталог не получен".to_string()
        } else {
            format!("Модели · {}: {}", self.models.len(), self.models.iter().map(|m| format!("{} [{}]", short_chars(&m.label, 36), short_chars(&m.id, 48))).collect::<Vec<_>>().join(" · "))
        };
        let efforts = if self.efforts.is_empty() {
            "Усилия · не объявлены или ещё не получены".to_string()
        } else {
            format!("Усилия · {}: {}", self.efforts.len(), self.efforts.iter().map(|e| format!("{} [{}]", short_chars(&e.label, 30), short_chars(&e.id, 30))).collect::<Vec<_>>().join(" · "))
        };
        page3.push(meta_card(models));
        page3.push(meta_card(efforts));
        page3.push(meta_card(format!("Контекст · {}", self.context_text())));
        page3.push(meta_card(format!("Проект · {} · {}", session.provider, session.model)));
        page3.push(meta_card(format!("mode · {} · native · {}", session.mode, self.native_note())));
        if let Some(project) = self.state.active_project() {
            page3.push(meta_card(format!("Каталог работы · {}", project.path)));
            let mut list = Vec::new();
            for (i, s) in project.sessions.iter().enumerate() {
                let mark = if Some(s.id.as_str()) == self.state.active_session.as_deref() { "→" } else { " " };
                list.push(format!("{} {}. {} [{}]{}", mark, i + 1, short_chars(&s.display_title(), 42), s.provider, if s.native_session_id.is_some() { " · native" } else { "" }));
            }
            page3.push(meta_card(format!("Сессии · {}. Переключение: /session <номер>", list.join(" · "))));
        }
        page3.push(meta_card("Команды: /help · /project <путь> · /session <n> · /new · /model <id> · /effort <id> · /revoke <work-key>"));
        (page1, page2, page3)
    }

    fn navigation_rows(&self, query: &str) -> Vec<NavigationEntry> {
        let query = query.trim().to_lowercase();
        let projects: Vec<(String, String, String)> = if self.desk.project_catalogue_loaded() {
            self.desk.projects.iter().map(|p| (p.id.clone(), p.path.clone(), if p.name.is_empty() {p.path.clone()} else {p.name.clone()})).collect()
        } else {
            self.state.projects.iter().map(|p| (p.id.clone(), p.path.clone(), p.name.clone())).collect()
        };
        let mut sessions: Vec<(String, Option<String>, String, String)> = if self.desk.session_catalogue_loaded() {
            self.desk.sessions.iter().map(|s| (s.id.clone(), s.project_id.clone(), s.title.clone(), s.provider.clone())).collect()
        } else {
            Vec::new()
        };
        // Keep paged catalogue-only history, but prefer current loaded headers
        // and include conversations created since the catalogue was requested.
        let mut positions: HashMap<String, usize> = sessions.iter().enumerate().map(|(index, row)| (row.0.clone(), index)).collect();
        for session in self.state.iter_sessions() {
            let row = (session.id.clone(), self.state.project_of_session(&session.id).map(|p| p.id.clone()), session.display_title(), session.provider.clone());
            if let Some(&index) = positions.get(&session.id) {
                sessions[index] = row;
            } else {
                positions.insert(session.id.clone(), sessions.len());
                sessions.push(row);
            }
        }
        let mut rows = Vec::new();
        let groups = std::iter::once((None, String::new(), "Без проекта".to_string()))
            .chain(projects.iter().map(|(id,path,name)| (Some(id.clone()), path.clone(), name.clone())));
        for (project, path, name) in groups {
            let children: Vec<_> = sessions.iter().filter(|(_,owner,title,provider)|
                *owner == project && (query.is_empty() || format!("{title} {provider} {name}").to_lowercase().contains(&query))).collect();
            if !query.is_empty() && children.is_empty() { continue; }
            let expanded = !self.navigation_collapsed.contains(&path) || !query.is_empty();
            rows.push(NavigationEntry {id:path.clone().into(),title:name.into(),detail:path.clone().into(),kind:"project".into(),depth:0,expanded,busy:false,terminal_alive:false,terminal_background:false});
            if expanded {
                rows.extend(children.into_iter().map(|(id,_,title,provider)| {
                    let terminal = self.desk.sessions.iter().find(|row| row.id == *id);
                    let current = self.terminals.get(id);
                    let (alive, background) = if let Some(current) = current {
                        (!current.snapshot.finished, !current.snapshot.finished && current.background)
                    } else {
                        (terminal.is_some_and(|row| row.terminal_alive), terminal.is_some_and(|row| row.terminal_background))
                    };
                    NavigationEntry {
                        id:id.clone().into(),title:if title.is_empty(){"Без названия".into()}else{title.clone().into()},detail:provider.clone().into(),kind:"session".into(),depth:1,expanded:false,busy:self.session_is_busy(id),
                        terminal_alive: alive,
                        terminal_background: background,
                    }
                }));
            }
        }
        // A paged project catalogue may not yet contain a session's owner. Keep
        // that real conversation reachable without inventing a directory.
        rows.extend(sessions.iter().filter(|(_,owner,title,provider)| owner.as_ref().is_some_and(|owner| !projects.iter().any(|(id,_,_)|id==owner))
            && (query.is_empty() || format!("{title} {provider}").to_lowercase().contains(&query)))
            .map(|(id,_,title,provider)| {
                let terminal = self.desk.sessions.iter().find(|row| row.id == *id);
                let current = self.terminals.get(id);
                let (alive, background) = if let Some(current) = current {
                    (!current.snapshot.finished, !current.snapshot.finished && current.background)
                } else {
                    (terminal.is_some_and(|row| row.terminal_alive), terminal.is_some_and(|row| row.terminal_background))
                };
                NavigationEntry {
                    id:id.clone().into(),title:title.clone().into(),detail:provider.clone().into(),kind:"session".into(),depth:0,expanded:false,busy:self.session_is_busy(id),
                    terminal_alive: alive,
                    terminal_background: background,
                }
            }));
        rows
    }

    fn refresh_journal_liveness(&mut self) {
        let sessions: Vec<String> = self.desk.sessions.iter()
            .filter(|row| row.terminal_alive || row.terminal_background)
            .map(|row| row.id.clone())
            .collect();
        for session in sessions {
            if self.journal_refresh_inflight.values().any(|known| known == &session) { continue; }
            // Cached catalogue flags are not actual running truth. Invalidate
            // first, then let the existing inspect response restore only a
            // current canonical true.
            self.desk.set_terminal_state(&session, "", false, false);
            match self.command(OP_SESSION_INSPECT, serde_json::json!({"session_id": session}), Value::Null) {
                Ok(request_id) => { self.journal_refresh_inflight.insert(request_id, session); }
                Err(_) => {}
            }
        }
    }

    fn sync(&mut self, ui: &AppWindow) {
        self.poll_terminal(ui);
        self.poll_emergency();
        self.sync_directory(ui);
        r4::set_external_terminal(self.emergency_status());
        self.sync_bridge(ui);
        if let Some(page) = self.requested_local_page.take() {
            let shell = ui.global::<Shell>();
            match page {
                LocalPage::Help => shell.set_overlay("help".into()),
                LocalPage::Status => {
                    shell.set_settings_section("diag".into());
                    shell.set_settings_sub("".into());
                    shell.set_overlay("settings".into());
                }
            }
        }
        let owned = self.terminal_owned_by_active();
        ui.set_terminal_status(if owned { self.terminal_status.clone() } else { String::new() }.into());
        let projection = self.terminal()
            .filter(|terminal| self.state.active_session.as_deref() == Some(terminal.session_id.as_str()))
            .map(|terminal| terminal.snapshot.clone());
        r4::set_terminal_projection(projection);
        r4::project(ui);
    }

    /// The owned PTY survives tab changes, but its view/input belongs only to
    /// the active owner. Another tab must never show another session's grid or
    /// accept its input.
    /// The hosted terminal owned by the exact active session, if any. A
    /// terminal of another tab stays in `terminals` and is never reused for
    /// this tab: renderer token, binding and pending state are per session.
    fn terminal(&self) -> Option<&RemoteTerminal> {
        let active = self.state.active_session.as_deref()?;
        self.terminals.get(active)
    }

    fn terminal_mut(&mut self) -> Option<&mut RemoteTerminal> {
        let active = self.state.active_session.clone()?;
        self.terminals.get_mut(&active)
    }

    /// Test-only way to install an exact hosted terminal for a session without
    /// a host round trip; it records the same per-session state as an open.
    #[cfg(test)]
    fn set_terminal_for_test(&mut self, terminal: RemoteTerminal) {
        self.terminals.insert(terminal.session_id.clone(), terminal);
        self.sync_terminal_view_for_active();
    }

    /// Project only this tab's addressed questions. Returning to a tab shows
    /// its still-pending question at once; another tab never inherits it.
    fn refresh_permissions_for_active(&mut self) {
        let active = self.state.active_session.clone();
        self.permissions = self.snapshot.permissions.iter()
            .filter(|permission| active.as_ref() == Some(&permission.session_id))
            .cloned()
            .collect();
    }
    /// Refresh the active-tab terminal view mirrors from the per-session
    /// store. A tab without its own entry is closed here even when another
    /// tab owns a live PTY. This is a local view switch: no host close, no
    /// lease change, no automatic background.
    fn sync_terminal_view_for_active(&mut self) {
        let active = self.state.active_session.clone();
        if let Some(terminal) = active.as_deref().and_then(|id| self.terminals.get(id)) {
            self.terminal_open = true;
            self.terminal_background = terminal.background;
            self.terminal_session = terminal.session_id.clone();
            self.terminal_endpoint = terminal.binding.endpoint.clone();
            self.terminal_thread = terminal.binding.thread_id.clone();
            self.terminal_host_epoch = terminal.host_epoch;
            self.terminal_contract = terminal.contract.clone();
            self.terminal_size = (terminal.snapshot.cols, terminal.snapshot.rows);
            self.terminal_snapshot_at = Instant::now();
            self.terminal_snapshot_request = None;
            self.terminal_resize_pending = None;
            self.terminal_status = format!("Hosted terminal {} · возобновлён", terminal.terminal_id);
            return;
        }
        let opening = self.pending_terminal_open.as_ref().is_some_and(|pending|
                Some(pending.session_id.as_str()) == active.as_deref())
            || self.pending_terminal_remote.as_ref().is_some_and(|pending|
                Some(pending.session_id.as_str()) == active.as_deref());
        if opening { return; }
        self.terminal_open = false;
        self.terminal_background = false;
        self.terminal_status.clear();
        self.terminal_session.clear();
        self.terminal_endpoint.clear();
        self.terminal_thread.clear();
        self.terminal_host_epoch = 0;
        self.terminal_contract = TerminalContract::default();
        self.terminal_snapshot_request = None;
        self.terminal_resize_pending = None;
        self.terminal_size = (0, 0);
    }

    fn terminal_owned_by_active(&self) -> bool {
        if !self.terminal_open { return false; }
        let active = self.state.active_session.as_deref();
        if self.terminal().is_some() { return true; }
        self.pending_terminal_open.as_ref().is_some_and(|pending| active == Some(pending.session_id.as_str()))
            || self.pending_terminal_remote.as_ref().is_some_and(|pending| active == Some(pending.session_id.as_str()))
            || self.pending_terminal_return.as_ref().is_some_and(|pending| active == Some(pending.session_id.as_str()))
    }

    fn sync_bridge(&mut self, ui: &AppWindow) {
        let owned = self.terminal_owned_by_active();
        let text = self.terminal()
            .filter(|terminal| self.state.active_session.as_deref() == Some(terminal.session_id.as_str()))
            .map(|terminal| terminal.snapshot.text.clone())
            .unwrap_or_default();
        ui.set_terminal_text(text.into());
        ui.set_terminal_open(owned);
        ui.set_terminal_status(if owned { self.terminal_status.clone() } else { String::new() }.into());
        let nav_rows = self.navigation_rows(ui.get_search_query().as_str());
        let current = ui.get_navigation_entries();
        if current.row_count() != nav_rows.len() || current.iter().zip(nav_rows.iter()).any(|(a,b)| a != *b) {
            ui.set_navigation_entries(ModelRc::new(VecModel::from(nav_rows)));
        }
        self.ensure_selected_header();
        ui.set_reader_open(self.body_reader.is_open());
        ui.set_has_session(self.active_id().is_some());
        let reader_source = self.body_reader.session_id().and_then(|id| self.state.session(id).or_else(|| self.inspected_sessions.get(id)))
            .map(|session| session.display_title()).unwrap_or_else(|| format!("Источник {}", short_id(self.body_reader.session_id().unwrap_or(""))));
        ui.set_reader_title(format!("{} · {}", reader_source, self.body_reader.title()).into());
        ui.set_reader_note(self.body_reader.note().into());
        ui.set_reader_body(self.body_reader.text().into());
        ui.set_reader_can_previous(self.body_reader.can_previous());
        ui.set_reader_can_next(self.body_reader.can_next());
        ui.set_reader_can_previous_message(self.body_reader.can_previous_message());
        ui.set_reader_can_next_message(self.body_reader.can_next_message());
        let selected = self.active_id();
        let (missing_session, missing_thread) = self.missing_native_binding().unwrap_or_default();
        let chat = ui.global::<ChatState>();
        chat.set_has_native_history(self.state.session(&missing_session).is_some_and(|session| !session.native_thread_history.is_empty()));
        if self.archive_dialog_target.as_ref().is_some_and(|(source, current)| source != &missing_session || current != &missing_thread) {
            let shell = ui.global::<Shell>();
            if shell.get_confirm_kind() == "archive-address" {
                shell.set_confirm_kind("".into());
                ui.set_archive_address_to_copy("".into());
            }
            self.archive_dialog_target = None;
        }
        if let Some((source, current, body, copy)) = self.archive_report.take() {
            if source == missing_session && current == missing_thread {
                let shell = ui.global::<Shell>();
                self.archive_dialog_target = Some((source, current));
                shell.set_confirm_title("Архив этой вкладки".into());
                shell.set_confirm_body(body.into());
                shell.set_confirm_ok(if copy.is_empty() { "Закрыть" } else { "Скопировать адрес" }.into());
                ui.set_archive_address_to_copy(copy.into());
                shell.set_confirm_kind("archive-address".into());
            }
        }
        chat.set_missing_native_session(missing_session.into());
        chat.set_missing_native_thread(missing_thread.into());
        let offer = self.current_offer(selected.as_deref());
        if chat.get_offer() != offer { chat.set_offer(offer); }
        self.busy = selected.as_deref().is_some_and(|id| self.session_is_busy(id));
        self.stopping = selected.as_deref().is_some_and(|id| self.desk.stop_pending(id));
        self.connected = selected.as_ref().is_some_and(|id| self.snapshot.connected_sessions.contains(id));
        let context = selected.as_ref().and_then(|id| self.snapshot.contexts.get(id)).cloned().unwrap_or_default();
        self.context_used = context.used; self.context_size = context.size;
        self.permissions = self.snapshot.permissions.iter().filter(|permission| Some(&permission.session_id) == selected.as_ref()).cloned().collect();
        self.all_models = selected.as_ref().and_then(|id| self.desk.model_catalogs.get(id).cloned()
            .or_else(|| self.snapshot.catalogs.get(id).map(|catalog| catalog.models.clone()))).unwrap_or_default();
        self.models = self.active_models_for(selected.as_deref());
        let requested_model = selected.as_ref().and_then(|id| self.desk.config.get(id)).map(|face| face.requested_model.as_str()).unwrap_or("");
        let effort_model = if requested_model.is_empty() {
            selected.as_ref().and_then(|id| self.desk.config.get(id)).map(|face| face.effective_model.as_str()).unwrap_or("")
        } else { requested_model };
        self.efforts = efforts_for_model(&self.all_models, effort_model);
        ui.set_available_models(ui_choices(ui.get_available_models(), self.models.iter().map(|m| ChoiceEntry {
            id: m.id.clone().into(), title: m.label.clone().into(), detail: m.detail.clone().into(),
        }).collect()));
        ui.set_available_efforts(ui_choices(ui.get_available_efforts(), self.efforts.iter().map(|e| ChoiceEntry {
            id: e.id.clone().into(), title: e.label.clone().into(), detail: e.detail.clone().into(),
        }).collect()));
        let selected_setting = selected.as_deref().unwrap_or("");
        ui.set_model_settings(ui_choices(ui.get_model_settings(),
            model_setting_rows(&self.all_models, self.disabled_models.get(selected_setting))));
        let catalogue_known = selected.as_ref().is_some_and(|id|self.desk.model_catalogs.contains_key(id)
            || self.snapshot.catalogs.contains_key(id) || self.desk.config.get(id).is_some_and(|face|face.known));
        let catalogue_cause = selected.as_ref().and_then(|id|self.desk.runtime_face(id,self.client.host_epoch))
            .and_then(|runtime|runtime.cause.as_ref()).map(|cause|cause.message.as_str()).filter(|message|!message.is_empty());
        let all_models_disabled = !self.all_models.is_empty() && self.models.is_empty();
        let selected_efforts_known_empty = !effort_model.is_empty()
            && self.all_models.iter().any(|model| model.id == effort_model && model.efforts.is_empty());
        ui.set_model_choice_state(if !self.models.is_empty(){"ready"}else if all_models_disabled || catalogue_known || catalogue_cause.is_some(){"unavailable"}else{"loading"}.into());
        ui.set_effort_choice_state(if !self.efforts.is_empty(){"ready"}else if selected_efforts_known_empty || all_models_disabled || catalogue_known || catalogue_cause.is_some(){"unavailable"}else{"loading"}.into());
        ui.set_model_choice_reason(if !self.models.is_empty(){""}
            else if all_models_disabled{"Все доступные модели выключены в параметрах разговора"}
            else if catalogue_known{"CLI не предложил варианты выбора модели"}
            else{catalogue_cause.unwrap_or("Каталог моделей ещё не получен от CLI")}.into());
        ui.set_effort_choice_reason(if !self.efforts.is_empty(){""}
            else if all_models_disabled{"Все модели выключены в параметрах разговора"}
            else if !catalogue_known{"Каталог усилий ещё не получен от CLI"}
            else if self.models.is_empty(){"CLI не предложил варианты выбора усилия"}
            else if effort_model.is_empty(){"Выберите модель, чтобы получить доступные усилия"}
            else if selected_efforts_known_empty{"Для выбранной модели CLI не предложил усилие; фактическое значение неизвестно"}
            else{"Для этой модели CLI не предложил выбор усилия"}.into());
        if selected_efforts_known_empty {
            ui.set_selected_effort("".into());
        }
        if self.efforts.is_empty() && !catalogue_known {
            if let Some(reason)=catalogue_cause {ui.set_effort_choice_reason(reason.into());}
        }
        let mode_face=selected.as_ref().and_then(|id|self.desk.config.get(id));
        ui.set_available_modes(ui_choices(ui.get_available_modes(),mode_face.map(|face|face.modes.iter().filter(|mode|mode.supported).map(|mode|ChoiceEntry {
            id:mode.id.clone().into(),title:mode.label.clone().into(),detail:format!("{} · {}",mode.enforcement,mode.reason).into()
        }).collect()).unwrap_or_default()));
        let requested_mode = mode_face.map(|face| if face.requested_mode.is_empty() { face.effective_mode.as_str() } else { face.requested_mode.as_str() });
        let dsh_mode = self.active().and_then(|session| session.dsh_launch_permission());
        ui.set_selected_mode(dsh_mode.or(requested_mode).unwrap_or("").into());
        ui.set_config_request_pending(mode_face.is_some_and(|face|face.request_inflight
            || (face.pending && face.requested_mode!=face.effective_mode)));
        let projects = if self.desk.project_catalogue_loaded() {
            self.desk.projects.iter().map(|project| ChoiceEntry {
                id: project.path.clone().into(),
                title: if project.name.is_empty() { project.path.clone().into() } else { project.name.clone().into() },
                detail: project.path.clone().into(),
            }).collect()
        } else {
            Vec::new()
        };
        ui.set_available_projects(ui_choices(ui.get_available_projects(), projects));
        let sessions: Vec<ChoiceEntry> = if self.desk.session_catalogue_loaded() {
            self.desk.sessions.iter().map(|row| ChoiceEntry {
                id: row.id.clone().into(),
                title: if row.title.is_empty() { row.id.clone().into() } else { row.title.clone().into() },
                detail: self.state.session(&row.id).map(|session| session.provider.as_str()).unwrap_or(&row.provider).into(),
            }).collect()
        } else {
            self.state.iter_sessions().map(|session| ChoiceEntry {
                id: session.id.clone().into(),
                title: session.display_title().into(),
                detail: session.provider.clone().into(),
            }).collect()
        };
        let open_ids = if self.desk.view_is_ready() {
            self.desk.open_tabs.clone()
        } else {
            self.state.presentation.open_sessions.clone()
        };
        let open = open_ids.iter().filter_map(|id| {
            sessions.iter().find(|row| row.id.as_str() == id).cloned().or_else(|| {
                self.state.session(id).map(|session| ChoiceEntry {
                    id: id.clone().into(),
                    title: session.display_title().into(),
                    detail: session.provider.clone().into(),
                })
            })
        }).collect();
        ui.set_closed_tabs(ui_choices(ui.get_closed_tabs(), Vec::new()));
        ui.set_open_sessions(ui_choices(ui.get_open_sessions(), open));
        ui.set_available_sessions(ui_choices(ui.get_available_sessions(), sessions));
        let selected = self.active_id().unwrap_or_default();
        ui.set_selected_session(selected.into());
        let Some(session) = self.active().cloned() else {
            self.paint_empty(ui);
            return;
        };
        let provider = self.provider();
        ui.set_provider(provider.clone().into());
        // The inline terminal's own CLI identity. It may differ from the
        // currently shown composer choice; the terminal text must use this one.
        let terminal_provider = self.terminal().and_then(|terminal| {
            self.state.session(&terminal.session_id).map(|session| session.provider.clone())
                .or_else(|| self.desk.sessions.iter().find(|row| row.id == terminal.session_id).map(|row| row.provider.clone()))
        }).map(|provider| provider_display(provider.as_str()).to_string()).unwrap_or_default();
        ui.set_terminal_provider(terminal_provider.into());
        ui.set_active_tab(provider_index(&provider));
        ui.set_connected(self.connected);
        ui.set_busy(self.busy);
        ui.set_session_busy(self.busy);
        ui.set_navigation_open(true);
        ui.set_stopping(self.stopping);
        let switch = self.provider_switches.get(&session.id);
        ui.set_provider_switch_pending(switch.is_some_and(ProviderSwitch::pending));
        let status = switch.map_or(self.status.as_str(), ProviderSwitch::message);
        ui.set_status(status.into());
        ui.set_note(status.into());
        ui.set_process_label(self.process_label.clone().into());
        ui.set_process_text(short_chars(&self.process_text, 360).into());
        ui.set_permission_pending(self.current_permission().is_some());
        ui.set_can_allow_once(self.current_permission().is_some_and(|p| pick_permission_option(&p, "allow-once").is_some()));
        ui.set_can_deny(self.current_permission().is_some_and(|p| pick_permission_option(&p, "deny").is_some()));
        if let Some(permission) = self.current_permission() {
            ui.set_permission_id(permission.id.clone().into());
            ui.set_permission_title(permission.title.clone().into());
            ui.set_permission_body(permission_summary(&permission).into());
            ui.set_permission_detail(permission.detail.clone().into());
            ui.set_permission_options(ui_choices(ui.get_permission_options(), permission.options.iter().map(|option| ChoiceEntry {
                id: option.id.clone().into(),
                title: if option.label.is_empty() { option.id.clone().into() } else { option.label.clone().into() },
                detail: option.kind.clone().into(),
            }).collect()));
        } else {
            ui.set_permission_id("".into());
            ui.set_permission_title("".into()); ui.set_permission_body("".into()); ui.set_permission_detail("".into());
            ui.set_permission_options(ui_choices(ui.get_permission_options(), Vec::new()));
        }
        ui.set_session_title(session.display_title().into());
        ui.set_conversation_empty(session.messages.is_empty() && self.desk.history_entries(&session.id).is_empty()
            && !self.state.works.iter().any(|work| work.session_id == session.id) && !self.busy);
        ui.set_session_title_short(short_chars(&session.display_title(), 26).into());
        ui.set_status_short(short_chars(&self.status, 28).into());
        let config = self.desk.config.get(&session.id);
        ui.set_selected_model(config.map(|face| face.requested_model.as_str()).filter(|value| !value.is_empty()).unwrap_or(&session.model).into());
        ui.set_selected_effort(config.map(|face| face.requested_effort.as_str()).unwrap_or(&session.effort).into());
        ui.set_native_note(self.native_note().into());
        let project_id = self.selected_project_id();
        let project = project_id.as_ref().and_then(|id| self.desk.projects.iter().find(|project| &project.id == id)
            .map(|project| (project.name.clone(), project.path.clone())))
            .or_else(|| self.state.active_project().filter(|project| Some(&project.id) == project_id.as_ref()).map(|project| (project.name.clone(), project.path.clone())));
        if let Some((name, path)) = project {
            ui.set_project_name(name.clone().into());
            ui.set_project_name_short(short_chars(&name, 24).into());
            ui.set_project_path(path.into());
        } else {
            ui.set_project_name("".into());
            ui.set_project_name_short("".into());
            ui.set_project_path("".into());
        }
        let (context_known, context) = r4::context_projection(
            self.context_size > 0,
            if self.context_size > 0 { self.context_used as f32 / self.context_size as f32 * 100.0 } else { 0.0 },
        );
        ui.set_context_known(context_known);
        ui.set_context(context);
        ui.set_models_text(format!("модель · {}", if session.model.is_empty() { "—".to_string() } else { short_chars(&session.model, 18) }).into());
        ui.set_efforts_text(format!("усилие · {}", if session.effort.is_empty() { "—".to_string() } else { short_chars(&session.effort, 26) }).into());
        if let Some(page) = self.suggested_page.take() { ui.set_event_page(page); }
        ui.set_event_demo(true);
        ui.set_live(true);
        if self.initial_focus_pending {
            self.initial_focus_pending = false;
            let weak = ui.as_weak();
            slint::Timer::single_shot(Duration::from_millis(0), move || {
                if let Some(ui) = weak.upgrade() { ui.invoke_focus_composer(); }
            });
        }
        let composer = self.desk.composer(&session.id).unwrap_or(session.draft.as_str());
        if ui.get_draft().as_str() != composer {
            ui.set_draft(composer.into());
        }
        self.paint_contract(ui, &session);
        let sig = self.feed_signature(&session);
        if sig != self.last_feed_sig {
            let (p1, p2, p3) = self.build_feed(&session);
            ui.set_live_page1(ModelRc::from(Rc::new(VecModel::from(p1))));
            ui.set_live_page2(ModelRc::from(Rc::new(VecModel::from(p2))));
            ui.set_live_page3(ModelRc::from(Rc::new(VecModel::from(p3))));
            self.last_feed_sig = sig;
            if !self.desk.history_pinned(&session.id) && (ui.invoke_tail_following() || self.force_scroll) {
                self.force_scroll = false;
                let weak = ui.as_weak();
                let scroll_session = session.id.clone();
                slint::Timer::single_shot(Duration::from_millis(60), move || {
                    if let Some(ui) = weak.upgrade() {
                        if ui.get_selected_session().as_str() == scroll_session { ui.invoke_scroll_bottom(); }
                    }
                });
            }
        }
    }

    fn paint_empty(&mut self, ui: &AppWindow) {
        ui.set_provider_switch_pending(false);
        ui.set_draft("".into());
        ui.set_busy(false);
        ui.set_session_busy(false);
        ui.set_stopping(false);
        ui.set_pinned_stop_available(false);
        ui.set_connected(false);
        ui.set_permission_pending(false);
        ui.set_permission_title("".into()); ui.set_permission_body("".into()); ui.set_permission_detail("".into());
        ui.set_can_allow_once(false);
        ui.set_can_deny(false);
        ui.set_permission_options(ui_choices(ui.get_permission_options(), Vec::new()));
        ui.set_session_title("".into());
        ui.set_conversation_empty(true);
        ui.set_session_title_short("".into());
        ui.set_project_name("".into());
        ui.set_project_name_short("".into());
        ui.set_project_path("".into());
        if let Some(project) = self.desk.selected_project.as_ref().and_then(|id| {
            self.desk.projects.iter().find(|project| &project.id == id).map(|project| (project.name.clone(), project.path.clone()))
                .or_else(|| self.state.projects.iter().find(|project| &project.id == id).map(|project| (project.name.clone(), project.path.clone())))
        }) {
            ui.set_project_name(project.0.clone().into()); ui.set_project_name_short(short_chars(&project.0,24).into()); ui.set_project_path(project.1.into());
        }
        ui.set_selected_model("".into());
        ui.set_selected_effort("".into());
        ui.set_model_settings(ui_choices(ui.get_model_settings(), Vec::new()));
        ui.set_correction_available(false);
        ui.set_correction_mode(false);
        ui.set_model_choice_state("no-session".into()); ui.set_effort_choice_state("no-session".into());
        ui.set_model_choice_reason("Откройте или создайте разговор для выбора модели".into());
        ui.set_effort_choice_reason("Откройте или создайте разговор для выбора усилия".into());
        ui.set_native_note("Нет выбранной сессии".into());
        ui.set_recovery_note("".into());
        ui.set_recovery_can_continue(false);
        ui.set_effective_line("".into());
        ui.set_sent_line("".into());
        ui.set_config_summary("".into());
        ui.set_modes_line("".into());
        ui.set_capability_line("".into());
        ui.set_runtime_line("".into());
        ui.set_instruction_line("".into());
        ui.set_attachments(ui_choices(ui.get_attachments(), Vec::new()));
        ui.set_native_commands(ui_choices(ui.get_native_commands(), Vec::new()));
        ui.set_commands_note("Нет выбранной сессии".into());
        ui.set_process_label("".into()); ui.set_process_text("".into());
        ui.set_context_known(false); ui.set_context(0.0);
        ui.set_permission_id("".into());
        ui.set_terminal_provider("".into());
        let decisions = self.waiting_decisions();
        ui.set_waiting_decisions(ModelRc::from(Rc::new(VecModel::from(decisions))));
        ui.set_live_page1(ModelRc::new(VecModel::from(vec![meta_card("Откройте сессию из журнала или создайте новый разговор.")])));
        ui.set_live_page2(ModelRc::new(VecModel::from(Vec::<EventExample>::new())));
        ui.set_live_page3(ModelRc::new(VecModel::from(Vec::<EventExample>::new())));
        self.last_feed_sig = 0;
        ui.set_status(self.status.clone().into());
        ui.set_note(self.status.clone().into());
        ui.set_navigation_open(true);
        ui.set_live(true);
        let (activity_rows, activity_note) = self.activity_rows();
        ui.set_activity(ui_choices(ui.get_activity(), activity_rows));
        ui.set_activity_note(activity_note.into());
        self.paint_side(ui);
        ui.set_catalogue_note(self.catalogue_note().into());
        ui.set_catalogue_can_more(self.desk.sessions_can_continue() || self.desk.projects_can_continue() || self.desk.activity_can_continue());
        ui.set_history_note("".into());
        ui.set_history_can_earlier(false);
        ui.set_history_can_later(false);
        ui.set_reading_body("".into());
        let decisions = self.waiting_decisions();
        ui.set_waiting_decisions(ModelRc::from(Rc::new(VecModel::from(decisions))));
    }

    fn catalogue_note(&self) -> String {
        if !self.desk.session_error.is_empty() {
            self.desk.session_error.clone()
        } else if self.desk.session_display_count().is_some() {
            format!("Каталог сессий полный: {}.", self.desk.sessions.len())
        } else if self.desk.session_catalogue_loaded() {
            format!("Каталог сессий неполон: показано {}. Это не ноль и не весь журнал.", self.desk.sessions.len())
        } else if self.snapshot.history_truncated {
            "Снимок усечён и не является списком всех сессий.".into()
        } else {
            "Заголовки снимка не заменяют полный session.list.".into()
        }
    }

    fn paint_contract(&mut self, ui: &AppWindow, session: &fractal_execution::Session) {
        let correction_mode = self.correction_mode.as_ref().is_some_and(|(id, _)| id == &session.id);
        ui.set_correction_mode(correction_mode);
        ui.set_correction_available(!correction_mode && self.last_rule.contains_key(&session.id)
            && !self.session_is_busy(&session.id));
        ui.set_pinned_stop_available(!self.session_is_busy(&session.id)
            && !self.desk.stop_pending(&session.id) && self.held_stop_attempt(&session.id).is_some());
        ui.set_catalogue_note(self.catalogue_note().into());
        ui.set_catalogue_can_more(self.desk.sessions_can_continue() || self.desk.projects_can_continue() || self.desk.activity_can_continue());
        let config = self.desk.config.get(&session.id);
        ui.set_config_summary(configuration_summary(config).into());
        let effective = if let Some(config) = config {
            if config.known {
                format!(
                    "запрошено {} / {} · действует {} / {}{}",
                    empty_dash(&config.requested_model), empty_dash(&config.requested_effort),
                    empty_dash(&config.effective_model), empty_dash(&config.effective_effort),
                    if config.pending { " · ждёт следующий ход" } else { "" }
                )
            } else {
                format!("в сессии {} / {} · effective native ещё не получен", empty_dash(&session.model), empty_dash(&session.effort))
            }
        } else {
            format!("в сессии {} / {} · effective native ещё не получен", empty_dash(&session.model), empty_dash(&session.effort))
        };
        let effective=if let Some(face)=config {format!("{effective} · режим CLI {} → {}",empty_dash(&face.requested_mode),empty_dash(&face.effective_mode))}else{effective};
        ui.set_effective_line(effective.into());
        ui.set_sent_line(sent_summary(session.last_sent.as_ref()).into());
        let modes = self.desk.config.get(&session.id).map(|face| {
            if face.modes.is_empty() { "Режимы ещё не получены.".into() }
            else {
                face.modes.iter().map(|mode| format!(
                    "{} · {} · {}",
                    mode.label, mode.enforcement,
                    if mode.reason.is_empty() { if mode.supported { "поддержан" } else { "не поддержан" } } else { mode.reason.as_str() }
                )).collect::<Vec<_>>().join(" · ")
            }
        }).unwrap_or_else(|| "Режимы ещё не получены.".into());
        ui.set_modes_line(modes.into());
        let caps = self.desk.capabilities.get(&session.id).map(|rows| {
            if rows.is_empty() { "Возможности вложений не получены.".into() }
            else { rows.iter().map(|cap| format!("{} · {} · {}", cap.id, cap.enforcement, if cap.supported { "можно" } else { "нельзя" })).collect::<Vec<_>>().join(" · ") }
        }).unwrap_or_else(|| "Возможности вложений не получены.".into());
        ui.set_capability_line(caps.into());
        ui.set_runtime_line(self.desk.runtime_lines.get(&session.id).cloned().unwrap_or_else(|| "Runtime выбранной сессии ещё не получен.".into()).into());
        ui.set_instruction_line(self.desk.instruction_lines.get(&session.id).cloned().unwrap_or_else(|| "Доставка инструкций ещё не получена.".into()).into());
        ui.set_history_note(self.desk.history_note(&session.id).into());
        ui.set_history_can_earlier(self.desk.history_can_read_earlier(&session.id));
        ui.set_history_can_later(self.desk.history_can_read_later(&session.id));
        ui.set_reading_body("".into()); // The bounded explicit reader owns complete-body navigation.
        let commands = self.desk.commands.get(&session.id);
        let (command_note, command_rows) = if let Some(face) = commands {
            let note = match face.status.as_str() {
                "available" => "Native /команды этой сессии. Выбор только подставляет текст. Команды окна: /fractal ...".to_string(),
                "unsupported" => "Native-команды не поддержаны этим binding.".to_string(),
                other => format!("Каталог команд: {other}. Пустой список не значит, что команд нет."),
            };
            let rows = face.commands.iter().map(|command| ChoiceEntry {
                id: command.id.clone().into(),
                title: format!("/{} {}", command.name.trim_start_matches('/'), if command.supported { "" } else { "· не поддержано" }).into(),
                detail: command.description.clone().into(),
            }).collect();
            (note, rows)
        } else {
            ("Каталог native-команд ещё не получен.".into(), Vec::new())
        };
        ui.set_commands_note(command_note.into());
        ui.set_native_commands(ui_choices(ui.get_native_commands(), command_rows));
        let chips = self.desk.attachments.get(&session.id).cloned().unwrap_or_default();
        ui.set_attachments(ui_choices(ui.get_attachments(), chips.iter().filter(|chip| chip.state != "removed").map(|chip| ChoiceEntry {
            id: chip.local_id.clone().into(),
            title: attachment_title(chip).into(),
            detail: if !chip.note.is_empty() { chip.note.clone().into() }
                else if chip.path.is_empty() { chip.state.clone().into() }
                else { format!("{} · {}", attachment_state_label(&chip.state), chip.path).into() },
        }).collect()));
        let unknown_message = session.messages.iter().any(|message| message.status == "unknown");
        let recovery = match self.desk.recovery_offer(&session.id, session.in_flight.as_deref(), unknown_message) {
            desk::RecoveryOffer::Reattach => ("Ход этой сессии жив. Повторная отправка не выполняется.".into(), false),
            desk::RecoveryOffer::Continue => ("Работа прервана. Продолжение только явной кнопкой, без слепого повтора.".into(), true),
            desk::RecoveryOffer::Reconcile => ("Исход неизвестен. Автоматического повтора нет.".into(), false),
            desk::RecoveryOffer::Idle => (String::new(), false),
            desk::RecoveryOffer::Failed => ("Ход завершился ошибкой. Автоматического повтора нет.".into(), false),
            desk::RecoveryOffer::Stopped => ("Ход остановлен. Автоматического повтора нет.".into(), false),
        };
        ui.set_recovery_note(recovery.0.into());
        ui.set_recovery_can_continue(recovery.1);
        ui.set_recovery_action(if self.desk.continuation_kind(&session.id)==Some("new_linked") {
            "Подготовить контекст продолжения"
        }else{"Продолжить"}.into());
        let (activity_rows, activity_note) = self.activity_rows();
        ui.set_activity(ui_choices(ui.get_activity(), activity_rows));
        ui.set_activity_note(activity_note.into());
        self.paint_side(ui);
    }

    fn paint_side(&self, ui: &AppWindow) {
        ui.set_side_open(self.desk.side_open);
        ui.set_side_title(self.desk.side_title.clone().into());
        ui.set_side_meta(self.desk.side_meta.clone().into());
        ui.set_side_mode(self.desk.side_mode.clone().into());
        ui.set_side_body(self.desk.side_body.clone().into());
        ui.set_side_input_enabled(self.desk.side_input_enabled);
        ui.set_side_input_reason(if self.desk.side_open { self.desk.side_reason.clone() } else { String::new() }.into());
        ui.set_activity_can_more(self.desk.activity_can_continue());
    }

    fn activity_choice(row: &desk::ActivityRow) -> ChoiceEntry {
        let facts = desk::activity_facts(row);
        let detail = facts.packed();
        ChoiceEntry { id: facts.id.into(), title: facts.title.into(), detail: detail.into() }
    }

    fn activity_rows(&self) -> (Vec<ChoiceEntry>, String) {
        if self.desk.activity_was_loaded() || !self.desk.activity_error.is_empty() {
            let note = if let Some(count) = self.desk.activity_display_count() {
                format!("Наблюдений {count}. Фаза, итог и источник показаны раздельно.")
            } else if !self.desk.activity_error.is_empty() {
                format!("{}. Неполный список не показан как ноль.", self.desk.activity_error)
            } else {
                format!("Показано {} записей activity.page, список неполон.", self.desk.activity.len())
            };
            let rows = self.desk.activity.iter().map(Self::activity_choice).collect();
            return (rows, note);
        }
        let rows = self.state.works.iter().map(|work| {
            let mut row = desk::ActivityRow::from_activity(&fractal_execution::presentation::work_activity_view(work));
            row.id = desk::activity_public_id(&row);
            Self::activity_choice(&row)
        }).collect::<Vec<_>>();
        let note = format!("В снимке {} work. Это не полный activity.page и не общий счётчик.", rows.len());
        (rows, note)
    }

    fn smoke_tick(&mut self, ui: &AppWindow) {
        let Some(smoke) = &mut self.smoke else { return };
        if Instant::now() > smoke.deadline {
            eprintln!("SMOKE TIMEOUT");
            EXIT_CODE.store(2, Ordering::SeqCst);
            let _ = slint::quit_event_loop();
            return;
        }
        if smoke.diagnostics {
            let shell = ui.global::<Shell>();
            if smoke.stage == 0 {
                shell.set_overlay("settings".into());
                shell.invoke_settings_nav("diag".into());
                smoke.stage = 1;
            } else if smoke.stage == 1
                && shell.get_overlay() == "settings"
                && shell.get_settings_section() == "diag"
                && ui.get_release_diagnostics_ready()
            {
                let rows = shell.get_release_diagnostics().iter().map(|row| {
                    (row.id.to_string(), serde_json::Value::String(row.detail.to_string()))
                }).collect::<serde_json::Map<_, _>>();
                shell.set_overlay("".into());
                let result = serde_json::json!({
                    "rows": rows,
                    "returned_to_chat": shell.get_overlay().is_empty(),
                    "draft_chars": ui.get_draft().chars().count(),
                });
                println!("UI_DIAGNOSTICS {result}");
                let _ = slint::quit_event_loop();
            }
            return;
        }
        if smoke.stage == 0 && self.connected && !self.models.is_empty() {
            smoke.stage = 1;
            println!(
                "UI_SELF_TEST OK snapshot_epoch={} seq={} provider={} models={} works={} draft_chars={}",
                self.snapshot.host_epoch, self.snapshot.seq, self.provider(), self.models.len(),
                self.state.works.len(), ui.get_draft().chars().count()
            );
            let _ = slint::quit_event_loop();
        }
    }
}

fn parse_arg(args: &[String], name: &str) -> Option<String> {
    let prefix = format!("{name}=");
    for (i, arg) in args.iter().enumerate() {
        if let Some(value) = arg.strip_prefix(&prefix) {
            if !value.is_empty() { return Some(value.to_string()); }
        }
        if arg == name { return args.get(i + 1).cloned(); }
    }
    None
}

fn bind_callbacks(ui: &AppWindow, state: Rc<RefCell<Ui>>) {
    ui.on_copy_native_address(|address| {
        clipboard::write_text(address.as_str());
    });
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_decide_proposal(move |proposal, decision| {
            if let Some(ui) = weak.upgrade() {
                let mut state = state.borrow_mut();
                state.decide_proposal(proposal.as_str(), decision.as_str());
                state.sync(&ui);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_inspect_native_archive({
            let state = state.clone();
            move || {
                let mut state = state.borrow_mut();
                let Some((session, current)) = state.missing_native_binding() else { return; };
                let result = state.command(fractal_execution::protocol::OP_SESSION_ARCHIVE_INSPECT,
                    serde_json::json!({"session_id":session}), serde_json::json!({"expected_native_id":current}));
                if let Err(error) = result { state.status = error; }
            }
        });
        ui.on_recheck_native(move || {
            if let Some(ui) = weak.upgrade() {
                let mut state = state.borrow_mut();
                state.recheck_native();
                state.sync(&ui);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_restart_native(move |session, thread| {
            if let Some(ui) = weak.upgrade() {
                let mut state = state.borrow_mut();
                state.restart_native(session.to_string(), thread.to_string());
                state.sync(&ui);
            }
        });
    }
    {
        // grokbot: standard E1 path (Sol 18.11): existing ConPTY + real Codex TUI in the tab.
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_terminal_open_native(move |command_menu| { if let Some(ui) = weak.upgrade() {
            let initial_input = command_menu.then(|| "/".to_owned());
            state.borrow_mut().open_terminal_with_input(initial_input);
            state.borrow_mut().sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_terminal_emergency(move || { if let Some(ui) = weak.upgrade() {
            state.borrow_mut().open_emergency(); state.borrow_mut().sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_terminal_reclaim(move || { if let Some(ui) = weak.upgrade() {
            state.borrow_mut().terminal_reclaim(); state.borrow_mut().sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak();
        ui.on_navigation_picked(move |kind,id| { if let Some(ui)=weak.upgrade() {
            if kind == "session" { ui.invoke_session_picked(id); }
            else if kind == "project" {
                if id.is_empty() { ui.invoke_no_project(); }
                else { ui.invoke_project_open(id); }
            }
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_directory_open(move |path| { if let Some(ui) = weak.upgrade() {
            state.borrow_mut().open_directory(&ui, path.as_str());
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_directory_session_picked(move |id| { if let Some(ui) = weak.upgrade() {
            state.borrow_mut().open_directory_session(&ui, id.as_str());
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_navigation_toggled(move |id| { if let Some(ui)=weak.upgrade() {
            let mut st=state.borrow_mut();
            if !st.navigation_collapsed.remove(id.as_str()) { st.navigation_collapsed.insert(id.to_string()); }
            st.sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_search_changed(move |_| { if let Some(ui)=weak.upgrade() { state.borrow_mut().sync(&ui); }});
    }

    {
        let weak=ui.as_weak();let state=state.clone();
        ui.on_mode_picked(move|mode|{if let Some(ui)=weak.upgrade(){
            state.borrow_mut().set_mode_selected(mode.to_string());state.borrow_mut().sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_model_picked(move |id| { if let Some(ui) = weak.upgrade() {
            let mut st = state.borrow_mut();
            st.set_model_selected(id.to_string()); st.sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_effort_picked(move |id| { if let Some(ui) = weak.upgrade() {
            let mut st = state.borrow_mut();
            // An explicit effort gesture may choose the observed default model.
            // Keep that distinct from the unchanged requested basis of Send.
            let model = st.requested_model();
            let model = if model.is_empty() {
                st.active_id().as_ref().and_then(|sid| st.desk.config.get(sid)).map(|face| face.effective_model.clone()).unwrap_or_default()
            } else { model };
            st.set_config(model, id.to_string()); st.sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_model_setting_toggled(move |id| { if let Some(ui) = weak.upgrade() {
            let mut st = state.borrow_mut();
            st.toggle_model_activation(id.to_string()); st.sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_correct_rule(move || { if let Some(ui) = weak.upgrade() {
            let mut st = state.borrow_mut();
            st.begin_correction(); st.sync(&ui); ui.invoke_focus_composer();
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_cancel_correction(move || { if let Some(ui) = weak.upgrade() {
            let mut st = state.borrow_mut();
            st.cancel_correction(); st.sync(&ui); ui.invoke_focus_composer();
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_project_open(move |path| { if let Some(ui) = weak.upgrade() {
            state.borrow_mut().open_project(path.to_string()); state.borrow_mut().sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_session_picked(move |id| { if let Some(ui) = weak.upgrade() {
            state.borrow_mut().select_session(id.as_str()); state.borrow_mut().sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_session_close(move |id| { if let Some(ui) = weak.upgrade() {
            let plan = {
                let st = state.borrow();
                let project = st.state.active_project().map(|project| project.path.clone()).unwrap_or_default();
                session_tabs::plan_close(&ui.get_open_sessions().iter().collect::<Vec<_>>(),
                    &ui.get_closed_tabs().iter().collect::<Vec<_>>(), &project,
                    st.state.active_session.as_deref().unwrap_or(""), id.as_str(),
                    st.session_is_busy(id.as_str()), st.current_permission().is_some())
            };
            let Some(plan) = plan else { return; };
            ui.set_closed_tabs(ModelRc::new(VecModel::from(plan.closed)));
            match plan.action {
                session_tabs::CloseAction::Select(next) => {
                    let mut st = state.borrow_mut();
                    let _ = st.command(OP_SESSION_CLOSE, serde_json::json!({"session_id": id.as_str()}), Value::Null);
                    st.close_local_view(id.as_str());
                    st.desk.mark_view_dirty();
                    st.save_view();
                    drop(st);
                    ui.invoke_session_picked(next.into());
                }
                session_tabs::CloseAction::Empty => {
                    let mut st = state.borrow_mut();
                    let _ = st.command(OP_SESSION_CLOSE, serde_json::json!({"session_id": id.as_str()}), Value::Null);
                    st.close_local_view(id.as_str());
                    st.desk.mark_view_dirty();
                    if st.desk.selected.is_none() { st.state.active_session = None; }
                    st.save_view();
                    st.status = "Вкладка закрыта. Фокус пуст. История на месте, новая сессия не создана.".into();
                    st.sync(&ui);
                }
                session_tabs::CloseAction::Hide => {
                    let mut st = state.borrow_mut();
                    let _ = st.command(OP_SESSION_CLOSE, serde_json::json!({"session_id": id.as_str()}), Value::Null);
                    st.close_local_view(id.as_str());
                    st.desk.mark_view_dirty();
                    st.save_view();
                    st.sync(&ui);
                }
            }
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_submit(move |text| { if let Some(ui) = weak.upgrade() {
            state.borrow_mut().submit(text.to_string()); state.borrow_mut().sync(&ui);
        }});
    }
    {
        let state = state.clone();
        ui.on_draft_changed(move |text| { state.borrow_mut().draft_changed(text.to_string()); });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_terminal_send(move |text| { if let Some(ui) = weak.upgrade() {
            let mut st = state.borrow_mut();
            st.terminal_send(&text);
            st.sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_terminal_raw(move |text| { if let Some(ui) = weak.upgrade() {
            let mut st = state.borrow_mut();
            st.terminal_send(&text);
            st.sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_terminal_key(move |text, control, alt, shift, meta| { if let Some(ui) = weak.upgrade() {
            let mut st = state.borrow_mut();
            st.terminal_key(&text, control, alt, shift, meta);
            st.sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_terminal_key_name(move |text, control, alt, shift, meta| { if let Some(ui) = weak.upgrade() {
            let mut st = state.borrow_mut();
            st.terminal_key_name(&text, control, alt, shift, meta);
            st.sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_terminal_enter(move || { if let Some(ui) = weak.upgrade() {
            let mut st = state.borrow_mut();
            st.terminal_enter();
            st.sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_terminal_close(move || { if let Some(ui) = weak.upgrade() {
            let mut st = state.borrow_mut();
            st.terminal_close();
            st.sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_terminal_background(move || { if let Some(ui) = weak.upgrade() {
            let mut st = state.borrow_mut();
            st.terminal_background_action();
            st.sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_journal_terminal(move |session, action| { if let Some(ui) = weak.upgrade() {
            let mut st = state.borrow_mut();
            st.journal_terminal_action(session.as_str(), action.as_str());
            st.sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_journal_refresh(move || { if let Some(ui) = weak.upgrade() {
            let mut st = state.borrow_mut();
            st.refresh_journal_liveness();
            st.sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_stop(move || { if let Some(ui) = weak.upgrade() { state.borrow_mut().stop(); state.borrow_mut().sync(&ui); }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_provider_picked(move |provider| { if let Some(ui) = weak.upgrade() {
            state.borrow_mut().switch_provider(provider.to_string()); state.borrow_mut().sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_new_session(move || { if let Some(ui) = weak.upgrade() { state.borrow_mut().new_session(); state.borrow_mut().sync(&ui); }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_attach_submit(move |path| { if let Some(ui) = weak.upgrade() {
            state.borrow_mut().attach_file(path.to_string()); state.borrow_mut().sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_attach_remove(move |id| { if let Some(ui) = weak.upgrade() {
            let mut st = state.borrow_mut();
            if let Some(session_id) = st.active_id() {
                match st.desk.detach_attachment(&session_id, id.as_str()) {
                    Ok(intent) => match st.dispatch_intent(intent) {
                        Ok(request_id) => {
                            if let Err(error) = st.desk.bind_remove(request_id, &session_id, id.as_str()) {
                                st.status = error;
                            }
                        }
                        Err(error) => st.status = error,
                    },
                    Err(error) => st.status = error,
                }
            }
            st.sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_pick_attachment(move || { if let Some(ui) = weak.upgrade() {
            let (session, edit, epoch) = { let st = state.borrow(); (st.active_id(), st.desk.view_edit(), st.client.host_epoch) };
            let state = state.clone();
            picker_ui::pick(&ui, file_picker::PickerKind::File, move |ui, result| {
            let mut st = state.borrow_mut();
            match result {
                Ok(Some(path)) => {
                    if session != st.active_id() || edit != st.desk.view_edit() || epoch != st.client.host_epoch {
                        st.status = "Выбор файла устарел: вкладка сменилась, черновик не изменён".into();
                    } else if let Some(session) = session {
                        st.attach_file_to(&session, path.display().to_string());
                    } else {
                        st.status = "Нет сессии для вложения".into();
                    }
                }
                Ok(None) => st.status = "Выбор файла отменён; черновик сохранён".into(),
                Err(error) => st.status = short_chars(&format!("Файл не выбран: {error}"), 300),
            }
            st.sync(&ui);
            });
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_pick_project(move || { if let Some(ui) = weak.upgrade() {
            let (session, edit, epoch) = { let st = state.borrow(); (st.active_id(), st.desk.view_edit(), st.client.host_epoch) };
            let state = state.clone();
            picker_ui::pick(&ui, file_picker::PickerKind::Folder, move |ui, result| {
            let mut st = state.borrow_mut();
            match result {
                Ok(Some(path)) => {
                    if session != st.active_id() || edit != st.desk.view_edit() || epoch != st.client.host_epoch {
                        st.status = "Выбор каталога устарел: вкладка сменилась, текущая работа сохранена".into();
                    } else {
                        st.open_project(path.display().to_string());
                    }
                }
                Ok(None) => st.status = "Выбор каталога отменён; текущая вкладка сохранена".into(),
                Err(error) => st.status = short_chars(&format!("Каталог не выбран: {error}"), 300),
            }
            st.sync(&ui);
            });
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_project_create(move |parent, name| { if let Some(ui) = weak.upgrade() {
            state.borrow_mut().create_project(parent.to_string(), name.to_string()); state.borrow_mut().sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_no_project(move || { if let Some(ui) = weak.upgrade() {
            state.borrow_mut().start_unbound(); state.borrow_mut().sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_native_insert(move |id| { if let Some(ui) = weak.upgrade() {
            state.borrow_mut().insert_native(id.to_string()); state.borrow_mut().sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_continue_session(move || { if let Some(ui) = weak.upgrade() {
            state.borrow_mut().continue_selected(); state.borrow_mut().sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_activity_picked(move |id| { if let Some(ui) = weak.upgrade() {
            state.borrow_mut().open_activity(id.to_string()); state.borrow_mut().sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_activity_close(move || { if let Some(ui) = weak.upgrade() {
            state.borrow_mut().close_activity_view(); state.borrow_mut().sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_activity_more(move || { if let Some(ui) = weak.upgrade() {
            state.borrow_mut().continue_activity_page(); state.borrow_mut().sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_permission_option(move |id| { if let Some(ui) = weak.upgrade() {
            state.borrow_mut().answer_permission_id(id.to_string()); state.borrow_mut().sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_refresh_catalogue(move || { if let Some(ui) = weak.upgrade() {
            state.borrow_mut().refresh_catalogue(); state.borrow_mut().sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_catalogue_more(move || { if let Some(ui) = weak.upgrade() {
            state.borrow_mut().continue_catalogue(); state.borrow_mut().sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_history_earlier(move || { if let Some(ui) = weak.upgrade() {
            state.borrow_mut().shift_history(true); state.borrow_mut().sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_history_later(move || { if let Some(ui) = weak.upgrade() {
            state.borrow_mut().shift_history(false); state.borrow_mut().sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_reader_open_message(move |ordinal| { if let Some(ui) = weak.upgrade() {
            state.borrow_mut().open_body_reader(ordinal.as_str()); state.borrow_mut().sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_reader_step(move |action| { if let Some(ui) = weak.upgrade() {
            state.borrow_mut().step_reader(action); state.borrow_mut().sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_reader_close(move || { if let Some(ui) = weak.upgrade() {
            state.borrow_mut().body_reader.close(); state.borrow_mut().sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_open_existing(move |path| { if let Some(ui) = weak.upgrade() {
            state.borrow_mut().open_project(path.to_string()); state.borrow_mut().sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_model_cycle(move || { if let Some(ui) = weak.upgrade() {
            let mut st = state.borrow_mut();
            if !st.models.is_empty() {
                let current = st.requested_model();
                let idx = st.models.iter().position(|m| m.id == current).map(|i| (i + 1) % st.models.len()).unwrap_or(0);
                let id = st.models[idx].id.clone();
                let effort = st.requested_effort();
                drop(st);
                state.borrow_mut().set_config(id, effort);
            }
            state.borrow_mut().sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_effort_cycle(move || { if let Some(ui) = weak.upgrade() {
            let mut st = state.borrow_mut();
            if !st.efforts.is_empty() {
                let current = st.requested_effort();
                let idx = st.efforts.iter().position(|e| e.id == current).map(|i| (i + 1) % st.efforts.len()).unwrap_or(0);
                let id = st.efforts[idx].id.clone();
                let model = st.requested_model();
                drop(st);
                state.borrow_mut().set_config(model, id);
            }
            state.borrow_mut().sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_compact(move || { if let Some(ui) = weak.upgrade() {
            state.borrow_mut().status = "Ручное сжатие не подключено; контекст не изменён".into(); state.borrow_mut().sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_clear_chat(move || { if let Some(ui) = weak.upgrade() {
            state.borrow_mut().status = "История сохранена; для чистого разговора используйте /new".into(); state.borrow_mut().sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_demo_action(move |action| { if let Some(ui) = weak.upgrade() {
            let action = action.to_string();
            match action.as_str() {
                "allow-once" | "deny" => state.borrow_mut().answer_permission(action),
                "page-3" => { state.borrow_mut().suggested_page = Some(3); }
                "retry" => { state.borrow_mut().status = "Unknown не повторяется автоматически; исправьте ввод вручную".into(); }
                _ => { state.borrow_mut().status = format!("Событие без действия: {action}"); }
            }
            state.borrow_mut().sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_work_disclosure_changed(move |key, expanded| {
            if let Some(ui) = weak.upgrade() {
                let mut st = state.borrow_mut();
                if expanded { st.expanded_work.insert(key.to_string()); } else { st.expanded_work.remove(key.as_str()); }
                st.last_feed_sig = 0;
                st.sync(&ui);
            }
        });
    }
    let ui_handle = ui.as_weak();
    let close_state = state.clone();
    ui.on_window_action(move |action| match action {
        0 => { if let Some(ui) = ui_handle.upgrade() { ui.window().set_minimized(true); } }
        1 => { if let Some(ui) = ui_handle.upgrade() { ui.window().set_maximized(!ui.window().is_maximized()); } }
        _ => {
            if let Some(ui) = ui_handle.upgrade() {
                let mut st = close_state.borrow_mut();
                st.begin_close(); st.sync(&ui); st.finish_close(&ui);
            }
        }
    });
    let close_ui = ui.as_weak();
    let close_state = state.clone();
    ui.window().on_close_requested(move || {
        if let Some(ui) = close_ui.upgrade() {
            let mut st = close_state.borrow_mut();
            st.begin_close(); st.sync(&ui);
        }
        slint::CloseRequestResponse::KeepWindowShown
    });

}

fn main() -> Result<(), slint::PlatformError> {
    let args: Vec<String> = std::env::args().collect();
    if codex_socket_requested(&args) {
        // SAFETY: this is the single-threaded GUI startup, before ensure_host,
        // threads, or any model/native call. It changes only this process and
        // the owned host child environment, not an OS/global setting.
        unsafe { std::env::set_var("FRACTAL_CODEX_SOCKET", "1"); }
    }
    let explicit_home = parse_arg(&args, "--home").map(PathBuf::from);
    let home = explicit_home.unwrap_or_else(|| {
        std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.join("state")))
            .unwrap_or_else(|| PathBuf::from("state"))
    });
    let cwd = parse_arg(&args, "--cwd");
    let diagnostics = args.iter().any(|a| a == "--ui-self-test-diagnostics");
    let smoke_requested = diagnostics || args.iter().any(|a| a == "--ui-self-test");
    let smoke = smoke_requested.then(|| Smoke {
        diagnostics,
        stage: 0,
        deadline: Instant::now() + Duration::from_secs(30),
    });
    let boot = Ui::attach(home.clone(), cwd, smoke);
    let ui = AppWindow::new()?;
    let mut diagnostics_view = release_diagnostics::Inspector::new(std::env::current_exe().ok());
    let mut bridge = match boot {
        Ok(mut ready) => { ready.read_history = true; ready.ensure_clean_tab(); ready }
        Err(error) => {
            eprintln!("fractal-window: cannot attach to authority host: {error}");
            ui.set_live(false);
            ui.set_bootstrap_note(format!(
                "Окно не подключилось к host. Причина: {error}. Каталог state: {}. Новый host из этого окна не запускается. Закройте окно и повторите запуск.",
                home.display()
            ).into());
            ui.set_status(format!("Нет соединения с host: {}", short_chars(&error, 240)).into());
            if !args.iter().any(|a| a == "--no-maximize") { ui.window().set_maximized(true); }
            EXIT_CODE.store(2, Ordering::SeqCst);
            if smoke_requested {
                slint::Timer::single_shot(Duration::from_millis(400), move || { let _ = slint::quit_event_loop(); });
            }
            let ui_handle = ui.as_weak();
            ui.on_window_action(move |action| match action {
                0 => { if let Some(ui) = ui_handle.upgrade() { ui.window().set_minimized(true); } }
                1 => { if let Some(ui) = ui_handle.upgrade() { ui.window().set_maximized(!ui.window().is_maximized()); } }
                _ => { if let Some(ui) = ui_handle.upgrade() { let _ = ui.hide(); } let _ = slint::quit_event_loop(); }
            });
            r4::bind(&ui);
            r4::project(&ui);
            let timer = slint::Timer::default();
            let weak = ui.as_weak();
            timer.start(slint::TimerMode::Repeated, Duration::from_millis(100), move || {
                if let Some(ui) = weak.upgrade() {
                    diagnostics_view.update(&ui, None, false);
                }
            });
            ui.run()?;
            std::process::exit(EXIT_CODE.load(Ordering::SeqCst));
        }
    };
    if !args.iter().any(|a| a == "--no-maximize") { ui.window().set_maximized(true); }
    ui.set_motion(!args.iter().any(|a| a == "--still"));
    if args.iter().any(|a| a == "--dark") {
        ui.set_dark(true);
        ui.global::<Palette>().set_phase(1.0);
    }
    bridge.sync(&ui);
    if let Some(page) = parse_arg(&args, "--page").and_then(|v| v.parse::<i32>().ok()) {
        ui.set_event_page(page.clamp(1, 3));
    }
    let state = Rc::new(RefCell::new(bridge));
    bind_callbacks(&ui, state.clone());
    r4::bind(&ui);
    state.borrow_mut().sync(&ui);

    let mascot_timer = slint::Timer::default();
    let mut mascot_clock = fractal_execution::model::now_ms();
    let weak_mascot = ui.as_weak();
    mascot_timer.start(slint::TimerMode::Repeated, Duration::from_micros(62_500), move || {
        if let Some(ui) = weak_mascot.upgrade() {
            let now = fractal_execution::model::now_ms();
            if now.saturating_sub(mascot_clock) > 0 { mascot_clock = now; }
            let frame = ((now / 62) % ui.get_mascot_frame_count().max(1) as u64) as i32;
            if ui.get_mascot_frame() != frame { ui.set_mascot_frame(frame); }
        }
    });

    let event_timer = slint::Timer::default();
    let weak_events = ui.as_weak();
    let state_events = state.clone();
    event_timer.start(slint::TimerMode::Repeated, Duration::from_millis(50), move || {
        if let Some(ui) = weak_events.upgrade() {
            let mut st = state_events.borrow_mut();
            let had = st.poll_host();
            if had { st.sync(&ui); }
            diagnostics_view.update(&ui, st.client.host_executable.as_deref(), !st.client.is_closed());
            st.release_passport = diagnostics_view.issued().cloned();
            st.release_diagnostics_ready = diagnostics_view.ready();
            st.smoke_tick(&ui);
            if had { st.sync(&ui); }
            st.finish_close(&ui);
        }
    });

    let terminal_timer = slint::Timer::default();
    let weak_terminal = ui.as_weak();
    let state_terminal = state.clone();
    terminal_timer.start(slint::TimerMode::Repeated, Duration::from_millis(50), move || {
        if let Some(ui) = weak_terminal.upgrade() {
            let mut st = state_terminal.borrow_mut();
            if st.terminal().is_some() || st.terminal_open { st.sync(&ui); }
        }
    });

    if let Some(ms) = parse_arg(&args, "--exit-after").and_then(|v| v.parse::<u64>().ok()) {
        slint::Timer::single_shot(Duration::from_millis(ms), move || { let _ = slint::quit_event_loop(); });
    }
    if let Some(spec) = args.iter().find_map(|a| a.strip_prefix("--snapshot-rgba=")) {
        let spec = spec.to_string();
        let delay = parse_arg(&args, "--snapshot-after-ms").and_then(|v| v.parse::<u64>().ok()).unwrap_or(900);
        let weak = ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(delay), move || {
            if let Some(ui) = weak.upgrade() {
                if let Ok(pixels) = ui.window().take_snapshot() {
                    let path = PathBuf::from(&spec);
                    let _ = std::fs::write(&path, pixels.as_bytes());
                    let _ = std::fs::write(path.with_extension("json"), format!("{{\"width\":{},\"height\":{}}}", pixels.width(), pixels.height()));
                    eprintln!("SNAPSHOT {} {}x{}", spec, pixels.width(), pixels.height());
                }
                ui.window().request_redraw();
            }
        });
    }
    ui.run()?;
    let code = EXIT_CODE.load(Ordering::SeqCst);
    if code != 0 { std::process::exit(code); }
    Ok(())
}

// POST-AUDIT-20261119-r9 · behavioural A/B terminal-ownership regression.
// Drives the production Ui handlers (open_terminal_with_input, select_session,
// on_terminal_* reply handlers, terminal_send_input) through the real Viewer
// lanes over an in-memory recording transport. No named pipe, no GUI input.
#[cfg(test)]
mod ab_tab_terminal_tests {
    use super::*;
    use fractal_execution::protocol::WireReply;
    use fractal_execution::model::CommandReceipt;
    use fractal_execution::viewer::ViewerTransport;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    const EPOCH: u64 = 7;

    #[derive(Clone)]
    struct FakeHost {
        sent: Arc<Mutex<Vec<CommandEnvelope>>>,
    }

    impl FakeHost {
        fn new() -> Self { Self { sent: Arc::new(Mutex::new(Vec::new())) } }
        fn sent(&self) -> Vec<CommandEnvelope> { self.sent.lock().unwrap().clone() }
        fn count(&self, op: &str, session: &str) -> usize {
            self.sent().iter().filter(|c| c.op == op && session_of(c) == session).count()
        }
    }

    fn session_of(command: &CommandEnvelope) -> &str {
        command.target.get("session_id").and_then(Value::as_str).unwrap_or("")
    }

    fn terminal_view(session: &str) -> Value {
        serde_json::json!({
            "endpoint": format!("ep-{session}"),
            "thread_id": format!("th-{session}"),
            "cwd": "C:/tmp/ab-project",
            "available": true,
            "lease": "terminal",
            "input_generation": 3,
            "peer_generation": 1,
            "connection_seq": 1,
            "lease_token": format!("tok-{session}"),
            "peer_connected": true,
            "managed_terminal_id": format!("term-{session}"),
            "hosted_alive": true,
            "renderer_available": false,
            "background": false,
            "history": true,
            "reason": ""
        })
    }

    fn session_view(session: &str) -> Value {
        serde_json::json!({
            "summary": {
                "id": session, "project_id": "proj", "title": session, "provider": "codex",
                "updated_at": 1, "message_count": 1, "draft_revision": 0, "config_revision": 0,
                "mode": "chat", "work_id": null, "recovery_state": "idle", "terminal_id": "",
                "terminal_alive": false, "terminal_background": false
            },
            "draft": "", "draft_revision": 0, "attachment_refs": [],
            "config": {
                "revision": 0, "requested_model": "m", "requested_effort": "high",
                "requested_mode": null, "effective_model": null, "effective_effort": null,
                "effective_mode": null, "pending": false, "models": [], "modes": [], "session_trust": true
            },
            "runtime": {
                "outcome": null, "native_background_pending": false, "actor_pinned": null,
                "scope_hold_reason": null, "owned_active_processes": null, "owned_baseline_processes": null,
                "session_id": session, "actor_id": null, "attempt_id": null, "connection_epoch": null,
                "host_epoch": EPOCH, "phase": "ready", "busy": false, "ready": true,
                "observed_at": 1, "cause": null, "timings": []
            },
            "permissions": [], "commands_status": "", "commands": [], "attachment_capabilities": [],
            "recovery": {
                "state": "idle", "reason": null, "can_reattach": false, "can_continue": false,
                "continuation_kind": null, "basis_revision": 0, "outcome": "", "linked_id": "",
                "source_attempt": ""
            },
            "instructions": [],
            "terminal": terminal_view(session)
        })
    }

    impl ViewerTransport for FakeHost {
        fn call(&self, command: CommandEnvelope, _timeout: Duration) -> std::io::Result<WireReply> {
            self.sent.lock().unwrap().push(command.clone());
            let session = session_of(&command).to_string();
            let result = match command.op.as_str() {
                OP_SESSION_INSPECT => session_view(&session),
                OP_TERMINAL_ATTACH | OP_TERMINAL_OPEN => serde_json::json!({
                    "terminal_id": format!("term-{session}"),
                    "renderer_token": format!("tok-{session}")
                }),
                _ => serde_json::json!({}),
            };
            Ok(WireReply {
                protocol: PROTOCOL,
                kind: "reply".into(),
                receipt: CommandReceipt {
                    request_id: command.request_id.clone(),
                    op: command.op.clone(),
                    outcome: "accepted".into(),
                    code: String::new(),
                    message: String::new(),
                    seq: 1,
                    at_ms: 1,
                    result,
                },
                snapshot_seq: 1,
                snapshot: None,
            })
        }
    }

    fn snapshot() -> Snapshot {
        let mut a = fractal_execution::Session::new("codex", "A");
        a.id = "A".into();
        a.draft = "draft-A".into();
        a.messages = vec![ChatMessage { id: "msg-a1".into(), role: "assistant".into(), body: "A history head".into(), ..Default::default() }];
        let mut b = fractal_execution::Session::new("codex", "B");
        b.id = "B".into();
        b.draft = "draft-B".into();
        b.messages = vec![ChatMessage { id: "msg-b1".into(), role: "assistant".into(), body: "B history head".into(), ..Default::default() }];
        let mut project = fractal_execution::Project::default();
        project.id = "proj".into();
        project.name = "AB".into();
        project.path = "C:/tmp/ab-project".into();
        project.sessions = vec![a, b];
        project.active_session = Some("A".into());
        let mut state = AppState::default();
        state.projects = vec![project];
        state.active_project = Some("proj".into());
        state.active_session = Some("A".into());
        Snapshot {
            protocol: PROTOCOL,
            kind: "snapshot".into(),
            home: "C:/tmp/ab-home".into(),
            host_epoch: EPOCH,
            seq: 1,
            state,
            catalogs: Default::default(),
            contexts: Default::default(),
            connected_sessions: Vec::new(),
            permissions: vec![PermissionView {
                session_id: "A".into(),
                connection_epoch: 0,
                request: PermissionRequest {
                    id: "ask-A".into(),
                    title: "A asks: allow the exact tool?".into(),
                    detail: "Only tab A may answer this question.".into(),
                    options: Vec::new(),
                },
            }],
            status_line: String::new(),
            process_label: String::new(),
            process_text: String::new(),
            notices: Vec::new(),
            history_truncated: false,
            runtime: Default::default(),
            runtime_truncated: false,
        }
    }

    fn attach_count(fake: &FakeHost, session: &str) -> usize {
        fake.sent().iter().filter(|c| {
            matches!(c.op.as_str(), OP_TERMINAL_ATTACH | OP_TERMINAL_OPEN) && session_of(c) == session
        }).count()
    }

    fn pump(ui: &mut Ui, fake: &FakeHost, want: impl Fn(&Ui, &FakeHost) -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            ui.poll_host();
            if want(ui, fake) { return true; }
            if Instant::now() >= deadline { return false; }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Poll until this exact tab's terminal is ready enough to accept input,
    /// then send one write. Handles the asynchronous attach round trip.
    fn send_when_ready(ui: &mut Ui, text: &str) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            ui.poll_host();
            if ui.terminal_send_input(text) { return true; }
            if Instant::now() >= deadline { return false; }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Wait until the transport has recorded a command, without draining its
    /// reply. This is how a reply is made to arrive after a later tab switch.
    fn wait_sent(fake: &FakeHost, op: &str, session: &str) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if fake.count(op, session) >= 1 { return true; }
            if Instant::now() >= deadline { return false; }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    fn wait_last_write(fake: &FakeHost, session: &str) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if last_write(fake).is_some_and(|c| session_of(&c) == session) { return true; }
            if Instant::now() >= deadline { return false; }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    fn last_write(fake: &FakeHost) -> Option<CommandEnvelope> {
        fake.sent().into_iter().rev().find(|c| c.op == OP_TERMINAL_WRITE)
    }

    fn trace(fake: &FakeHost) -> Vec<(String, String)> {
        fake.sent().iter().map(|c| (c.op.clone(), session_of(c).to_string())).collect()
    }

    #[test]
    fn ab_tab_terminal_is_owned_and_routed_per_session() {
        let fake = FakeHost::new();
        let viewer = Viewer::over_transport(EPOCH, Box::new(fake.clone()), Box::new(fake.clone()))
            .expect("in-memory viewer lanes");
        let mut ui = Ui::from_snapshot(PathBuf::from("C:/tmp/ab-home"), viewer, snapshot(), None);
        // The user is on tab A in the same project.
        ui.select_session("A");
        assert_eq!(ui.state.active_session.as_deref(), Some("A"));

        // A opens its own hosted terminal through the production handler path.
        ui.open_terminal_with_input(None);
        // A already has a queued write; its reply is drained only after B is
        // active (we deliberately do not poll again here).
        assert!(send_when_ready(&mut ui, "late-a"), "A did not become writable: {:?}", trace(&fake));
        assert!(wait_sent(&fake, OP_TERMINAL_WRITE, "A"), "A write was not recorded");
        let write_a_late = last_write(&fake).expect("queued A write");

        // The user selects B in the same project and opens B.
        ui.select_session("B");
        ui.open_terminal_with_input(None);
        // B must get its OWN hosted terminal while A stays live. A header
        // inspect alone is not an open: the distinguishing fact is B's own
        // terminal.attach/open, which the old single-terminal UI never sent.
        let opened_b = pump(&mut ui, &fake, |ui, fake| {
            attach_count(fake, "B") >= 1 && ui.terminal_owned_by_active()
        });
        assert!(opened_b,
            "B did not get its own hosted terminal while A's terminal stayed open: {:?}",
            trace(&fake));
        // This drains A's late write reply before B's own write.
        assert!(send_when_ready(&mut ui, "echo b"), "B did not become writable: {:?}", trace(&fake));
        assert!(wait_last_write(&fake, "B"), "B write was not recorded");
        let write_b = last_write(&fake).expect("B terminal.write");
        assert_eq!(write_b.payload.get("terminal_id").and_then(Value::as_str), Some("term-B"));
        assert_eq!(write_b.payload.get("renderer_token").and_then(Value::as_str), Some("tok-B"));
        assert_eq!(write_a_late.payload.get("terminal_id").and_then(Value::as_str), Some("term-A"));

        // A's draft, pending question and history head survive B's open and
        // are not swapped with B's.
        assert_eq!(ui.state.session("A").map(|s| s.draft.as_str()), Some("draft-A"));
        assert_eq!(ui.state.session("A").and_then(|s| s.messages.first()).map(|m| m.id.as_str()), Some("msg-a1"));
        assert_eq!(ui.state.session("B").and_then(|s| s.messages.first()).map(|m| m.id.as_str()), Some("msg-b1"));
        assert!(ui.snapshot.permissions.iter().any(|p| p.session_id == "A" && p.request.id == "ask-A"),
            "A's addressed question was dropped when B opened");
        assert!(!ui.permissions.iter().any(|p| p.request.id == "ask-A"),
            "A's question must not be projected onto B");

        // Switching back reuses A's exact PTY/token; it is not reopened.
        let inspect_a_before = fake.count(OP_SESSION_INSPECT, "A");
        ui.select_session("A");
        assert!(ui.terminal_owned_by_active(), "A's terminal view was not restored");
        assert!(send_when_ready(&mut ui, "echo a"), "A terminal was not writable after return");
        assert!(wait_last_write(&fake, "A"), "returned A write was not recorded");
        let write_a = last_write(&fake).expect("A terminal.write");
        assert_eq!(write_a.payload.get("terminal_id").and_then(Value::as_str), Some("term-A"));
        assert_eq!(write_a.payload.get("renderer_token").and_then(Value::as_str), Some("tok-A"));
        assert_eq!(fake.count(OP_SESSION_INSPECT, "A"), inspect_a_before,
            "A was inspected/reopened instead of reusing its live PTY");
        assert_eq!(ui.state.session("A").map(|s| s.draft.as_str()), Some("draft-A"));
        assert_eq!(ui.state.session("A").and_then(|s| s.messages.first()).map(|m| m.id.as_str()), Some("msg-a1"));
        assert!(ui.permissions.iter().any(|p| p.session_id == "A" && p.request.id == "ask-A"));

        // A tab switch must not close, background or terminate the other tab.
        for op in [OP_TERMINAL_CLOSE, OP_TERMINAL_BACKGROUND, OP_TERMINAL_TERMINATE] {
            assert_eq!(fake.sent().iter().filter(|c| c.op == op).count(), 0,
                "{op} was sent by a tab switch");
        }
    }
}

// POST-AUDIT-20261119-r16 · fast terminal input: bounded-lane backpressure.
// Production Ui terminal callbacks + real Viewer control lane; the fake host
// holds terminal.write replies so the lane reaches its real capacity.
#[cfg(test)]
mod fast_terminal_input_tests {
    use super::*;
    use fractal_execution::model::CommandReceipt;
    use fractal_execution::protocol::WireReply;
    use fractal_execution::viewer::ViewerTransport;
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::{Duration, Instant};

    const EPOCH: u64 = 9;

    #[derive(Clone)]
    struct BlockingHost {
        sent: Arc<Mutex<Vec<CommandEnvelope>>>,
        gate: Arc<(Mutex<bool>, Condvar)>,
        unknown_next: Arc<Mutex<bool>>,
    }

    impl BlockingHost {
        fn new() -> Self {
            Self {
                sent: Arc::new(Mutex::new(Vec::new())),
                gate: Arc::new((Mutex::new(false), Condvar::new())),
                unknown_next: Arc::new(Mutex::new(false)),
            }
        }
        fn sent(&self) -> Vec<CommandEnvelope> { self.sent.lock().unwrap().clone() }
        fn release(&self) {
            let (lock, cv) = &*self.gate;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        fn hold(&self) {
            let (lock, _) = &*self.gate;
            *lock.lock().unwrap() = false;
        }
        fn unknown_next_write(&self) { *self.unknown_next.lock().unwrap() = true; }
    }

    fn session_of(command: &CommandEnvelope) -> &str {
        command.target.get("session_id").and_then(Value::as_str).unwrap_or("")
    }

    fn terminal_view(session: &str) -> Value {
        serde_json::json!({
            "endpoint": format!("ep-{session}"), "thread_id": format!("th-{session}"),
            "cwd": "C:/tmp/fast-project", "available": true, "lease": "terminal",
            "input_generation": 3, "peer_generation": 1, "connection_seq": 1,
            "lease_token": format!("tok-{session}"), "peer_connected": true,
            "managed_terminal_id": format!("term-{session}"), "hosted_alive": true,
            "renderer_available": false, "background": false, "history": true, "reason": ""
        })
    }

    fn session_view(session: &str) -> Value {
        serde_json::json!({
            "summary": {"id": session, "project_id": "proj", "title": session, "provider": "codex",
                "updated_at": 1, "message_count": 0, "draft_revision": 0, "config_revision": 0,
                "mode": "chat", "work_id": null, "recovery_state": "idle", "terminal_id": "",
                "terminal_alive": false, "terminal_background": false},
            "draft": "", "draft_revision": 0, "attachment_refs": [],
            "config": {"revision": 0, "requested_model": "m", "requested_effort": "high",
                "requested_mode": null, "effective_model": null, "effective_effort": null,
                "effective_mode": null, "pending": false, "models": [], "modes": [], "session_trust": true},
            "runtime": {"outcome": null, "native_background_pending": false, "actor_pinned": null,
                "scope_hold_reason": null, "owned_active_processes": null, "owned_baseline_processes": null,
                "session_id": session, "actor_id": null, "attempt_id": null, "connection_epoch": null,
                "host_epoch": EPOCH, "phase": "ready", "busy": false, "ready": true,
                "observed_at": 1, "cause": null, "timings": []},
            "permissions": [], "commands_status": "", "commands": [], "attachment_capabilities": [],
            "recovery": {"state": "idle", "reason": null, "can_reattach": false, "can_continue": false,
                "continuation_kind": null, "basis_revision": 0, "outcome": "", "linked_id": "",
                "source_attempt": ""},
            "instructions": [], "terminal": terminal_view(session)
        })
    }

    impl ViewerTransport for BlockingHost {
        fn call(&self, command: CommandEnvelope, _timeout: Duration) -> std::io::Result<WireReply> {
            self.sent.lock().unwrap().push(command.clone());
            let mut outcome = "accepted";
            if command.op == OP_TERMINAL_WRITE {
                let marker = command.payload.get("data").and_then(Value::as_str).unwrap_or("").contains("unknown-bytes");
                let unknown = marker || { let mut flag = self.unknown_next.lock().unwrap(); let was = *flag; *flag = false; was };
                if unknown {
                    outcome = "unknown";
                } else {
                    let (lock, cv) = &*self.gate;
                    let mut released = lock.lock().unwrap();
                    while !*released { released = cv.wait(released).unwrap(); }
                }
            }
            let session = session_of(&command).to_string();
            let result = match command.op.as_str() {
                OP_SESSION_INSPECT => session_view(&session),
                OP_TERMINAL_ATTACH | OP_TERMINAL_OPEN => serde_json::json!({
                    "terminal_id": format!("term-{session}"),
                    "renderer_token": format!("tok-{session}")
                }),
                _ => serde_json::json!({}),
            };
            Ok(WireReply {
                protocol: PROTOCOL, kind: "reply".into(),
                receipt: CommandReceipt {
                    request_id: command.request_id.clone(), op: command.op.clone(),
                    outcome: outcome.into(), code: String::new(), message: String::new(),
                    seq: 1, at_ms: 1, result,
                },
                snapshot_seq: 1, snapshot: None,
            })
        }
    }

    fn snapshot() -> Snapshot {
        let mut a = fractal_execution::Session::new("codex", "A");
        a.id = "A".into();
        let mut b = fractal_execution::Session::new("codex", "B");
        b.id = "B".into();
        let mut project = fractal_execution::Project::default();
        project.id = "proj".into();
        project.path = "C:/tmp/fast-project".into();
        project.sessions = vec![a, b];
        let mut state = AppState::default();
        state.projects = vec![project];
        state.active_project = Some("proj".into());
        state.active_session = Some("B".into());
        Snapshot {
            protocol: PROTOCOL, kind: "snapshot".into(), home: "C:/tmp/fast-home".into(),
            host_epoch: EPOCH, seq: 1, state, catalogs: Default::default(), contexts: Default::default(),
            connected_sessions: Vec::new(), permissions: Vec::new(), status_line: String::new(),
            process_label: String::new(), process_text: String::new(), notices: Vec::new(),
            history_truncated: false, runtime: Default::default(), runtime_truncated: false,
        }
    }

    fn attach_count(host: &BlockingHost, session: &str) -> usize {
        host.sent().iter().filter(|c| {
            matches!(c.op.as_str(), OP_TERMINAL_ATTACH | OP_TERMINAL_OPEN) && session_of(c) == session
        }).count()
    }

    fn pump(ui: &mut Ui, host: &BlockingHost, want: impl Fn(&Ui, &BlockingHost) -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(6);
        loop {
            ui.poll_host();
            if want(ui, host) { return true; }
            if Instant::now() >= deadline { return false; }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn wait_attached(ui: &mut Ui, host: &BlockingHost, session: &str) {
        assert!(pump(ui, host, |ui, host| attach_count(host, session) >= 1 && ui.terminals.contains_key(session)),
            "{session} did not attach: {:?}", host.sent().iter().map(|c| c.op.clone()).collect::<Vec<_>>());
    }

    fn be_writable(ui: &mut Ui, host: &BlockingHost, session: &str) {
        host.hold();
        let deadline = Instant::now() + Duration::from_secs(6);
        loop {
            ui.poll_host();
            if ui.terminal_owned_by_active() { break; }
            assert!(Instant::now() < deadline, "{session} never became writable: {}", ui.terminal_status);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn send_until_ready(ui: &mut Ui, host: &BlockingHost, text: &str) {
        let deadline = Instant::now() + Duration::from_secs(6);
        loop {
            ui.poll_host();
            if ui.terminal_send_input(text) { return; }
            assert!(Instant::now() < deadline, "terminal never became writable: active={:?} terminals={:?} status={}", ui.state.active_session, ui.terminals.keys().collect::<Vec<_>>(), ui.terminal_status);
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    fn write_bytes(host: &BlockingHost, session: &str) -> String {
        host.sent().iter()
            .filter(|c| c.op == OP_TERMINAL_WRITE && session_of(c) == session)
            .filter_map(|c| c.payload.get("data").and_then(Value::as_str).map(str::to_string))
            .collect()
    }

    fn write_targets(host: &BlockingHost, session: &str) -> Vec<(String, String)> {
        host.sent().iter()
            .filter(|c| c.op == OP_TERMINAL_WRITE && session_of(c) == session)
            .map(|c| (
                c.payload.get("terminal_id").and_then(Value::as_str).unwrap_or("").to_string(),
                c.payload.get("renderer_token").and_then(Value::as_str).unwrap_or("").to_string(),
            )).collect()
    }

    #[test]
    fn fast_input_burst_is_admitted_fifo_and_never_silently_lost() {
        let host = BlockingHost::new();
        let viewer = Viewer::over_transport(EPOCH, Box::new(host.clone()), Box::new(host.clone()))
            .expect("in-memory viewer lanes");
        let mut ui = Ui::from_snapshot(PathBuf::from("C:/tmp/fast-home"), viewer, snapshot(), None);
        ui.select_session("B");
        ui.open_terminal_with_input(None);
        wait_attached(&mut ui, &host, "B");

        // The host holds write replies, so the real bounded control lane fills.
        host.hold();
        let mut chunks: Vec<String> = (0..16).map(|n| format!("qa-route-b-only[{n:02}]")).collect();
        chunks.insert(3, "\n".into());
        chunks.insert(5, "你".into());
        chunks.insert(7, "\x1b[200~paste line 1\npaste line 2\x1b[201~".into());
        chunks.insert(9, "é".into());
        let expected: String = chunks.concat();
        let mut refused = Vec::new();
        let mut first_admitted = false;
        let deadline = Instant::now() + Duration::from_secs(6);
        loop {
            ui.poll_host();
            if ui.terminal_send_input(&chunks[0]) { first_admitted = true; break; }
            assert!(Instant::now() < deadline, "B never became writable: {}", ui.terminal_status);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(first_admitted);
        for (n, chunk) in chunks.iter().enumerate().skip(1) {
            if !ui.terminal_send_input(chunk) { refused.push(n); }
        }
        let status_during = ui.terminal_status.clone();
        host.release();
        let got = pump(&mut ui, &host, |_, host| write_bytes(host, "B") == expected);
        let received = write_bytes(&host, "B");
        assert!(got && received == expected,
            "fast burst lost/reordered/duplicated bytes: got {} of {} bytes; refused at {:?}; status={:?}",
            received.len(), expected.len(), refused, status_during);
        assert!(refused.is_empty(), "known-not-admitted chunks were dropped instead of deferred: {:?}", refused);
        assert!(write_targets(&host, "B").iter().all(|(id, token)| id == "term-B" && token == "tok-B"),
            "burst was redirected to another terminal: {:?}", write_targets(&host, "B"));
    }

    #[test]
    fn deferred_input_is_frozen_to_its_receipt_terminal() {
        let host = BlockingHost::new();
        let viewer = Viewer::over_transport(EPOCH, Box::new(host.clone()), Box::new(host.clone()))
            .expect("in-memory viewer lanes");
        let mut ui = Ui::from_snapshot(PathBuf::from("C:/tmp/fast-home"), viewer, snapshot(), None);
        ui.select_session("B");
        ui.open_terminal_with_input(None);
        wait_attached(&mut ui, &host, "B");
        ui.select_session("A");
        ui.open_terminal_with_input(None);
        wait_attached(&mut ui, &host, "A");
        ui.select_session("B");

        // Queue a tail on B while its first write is held, then switch tabs.
        host.hold();
        send_until_ready(&mut ui, &host, "fast-b:");
        assert!(ui.terminal_send_input("tail-b"));
        ui.select_session("A");
        ui.select_session("B");
        // An explicit return must wait for the unsent tail.
        let closes = host.sent().iter().filter(|c| c.op == OP_TERMINAL_CLOSE).count();
        ui.terminal_close();
        assert_eq!(host.sent().iter().filter(|c| c.op == OP_TERMINAL_CLOSE).count(), closes,
            "terminal.close was sent with an unsent tail");
        assert!(ui.terminal_status.contains("отложен"), "return did not surface the deferred tail: {}", ui.terminal_status);

        host.release();
        assert!(pump(&mut ui, &host, |_, host| write_bytes(host, "B") == "fast-b:tail-b"),
            "B tail was not delivered after resume: {:?}", write_bytes(&host, "B"));
        assert!(write_targets(&host, "B").iter().all(|(id, token)| id == "term-B" && tok_is(token)),
            "deferred bytes were redirected: {:?}", write_targets(&host, "B"));

        // A replaced PTY must never receive the old queue.
        host.hold();
        send_until_ready(&mut ui, &host, "old:");
        assert!(ui.terminal_send_input("tail-old"));
        let mut replaced = ui.terminals.get("B").expect("B terminal").clone();
        replaced.terminal_id = "term-B2".into();
        replaced.renderer_token = "tok-B2".into();
        ui.set_terminal_for_test(replaced);
        host.release();
        assert!(pump(&mut ui, &host, |ui, _| ui.terminal_status.contains("заменён")),
            "replaced PTY did not surface the undeliverable tail: {}", ui.terminal_status);
        assert!(write_targets(&host, "B").iter().all(|(_, token)| token != "tok-B2"),
            "old bytes were redirected to the new PTY: {:?}", write_targets(&host, "B"));
    }

    fn tok_is(token: &str) -> bool { token == "tok-B" }

    #[test]
    fn unknown_write_is_not_retried_and_following_bytes_keep_order() {
        let host = BlockingHost::new();
        let viewer = Viewer::over_transport(EPOCH, Box::new(host.clone()), Box::new(host.clone()))
            .expect("in-memory viewer lanes");
        let mut ui = Ui::from_snapshot(PathBuf::from("C:/tmp/fast-home"), viewer, snapshot(), None);
        ui.select_session("B");
        ui.open_terminal_with_input(None);
        wait_attached(&mut ui, &host, "B");

        host.hold();
        send_until_ready(&mut ui, &host, "unknown-bytes");
        assert!(ui.terminal_send_input("after-unknown"));
        host.unknown_next_write();
        host.release();
        assert!(pump(&mut ui, &host, |_, host| write_bytes(host, "B").contains("after-unknown")),
            "following bytes were not sent after an unknown reply");
        let bytes = write_bytes(&host, "B");
        assert_eq!(bytes.matches("unknown-bytes").count(), 1, "unknown bytes were retried: {bytes:?}");
        assert!(bytes.ends_with("after-unknown"), "order changed after unknown: {bytes:?}");
        assert!(ui.terminal_status.contains("неизвестн") || ui.status.contains("неизвестн"),
            "unknown outcome was not held honestly: terminal={:?} status={:?}", ui.terminal_status, ui.status);
    }
}

// POST-AUDIT-20261119-r21 · mixed-close race: first-prepare binding/thread
// advance between accepted terminal.lease and the confirming SessionView,
// with a late A background verify receipt during B's open.
#[cfg(test)]
mod lifecycle_mixed_close_tests {
    use super::*;
    use fractal_execution::model::CommandReceipt;
    use fractal_execution::protocol::WireReply;
    use fractal_execution::viewer::ViewerTransport;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    const EPOCH: u64 = 3;

    #[derive(Default)]
    struct Script {
        sent: Vec<CommandEnvelope>,
        inspect_b: usize,
        lease_b: bool,
    }

    #[derive(Clone)]
    struct LifecycleHost { state: Arc<Mutex<Script>> }

    impl LifecycleHost {
        fn new() -> Self { Self { state: Arc::new(Mutex::new(Script::default())) } }
        fn sent(&self) -> Vec<CommandEnvelope> { self.state.lock().unwrap().sent.clone() }
        fn count(&self, op: &str, session: &str) -> usize {
            self.sent().iter().filter(|c| c.op == op && session_of(c) == session).count()
        }
    }

    fn session_of(command: &CommandEnvelope) -> &str {
        command.target.get("session_id").and_then(Value::as_str).unwrap_or("")
    }

    fn terminal_view(endpoint: &str, thread: &str, lease: &str, managed: &str, alive: bool, background: bool, available: bool, reason: &str) -> Value {
        serde_json::json!({
            "endpoint": endpoint, "thread_id": thread, "cwd": "C:/tmp/mixed-project",
            "available": available, "lease": lease, "input_generation": 5,
            "peer_generation": 1, "connection_seq": 1, "lease_token": format!("{endpoint}:tok"),
            "peer_connected": true, "managed_terminal_id": managed, "hosted_alive": alive,
            "renderer_available": false, "background": background, "history": true, "reason": reason
        })
    }

    fn session_view(session: &str, ready: bool, terminal: Value) -> Value {
        serde_json::json!({
            "summary": {"id": session, "project_id": "proj", "title": session, "provider": "codex",
                "updated_at": 1, "message_count": 0, "draft_revision": 0, "config_revision": 0,
                "mode": "chat", "work_id": null, "recovery_state": "idle", "terminal_id": "",
                "terminal_alive": false, "terminal_background": false},
            "draft": "", "draft_revision": 0, "attachment_refs": [],
            "config": {"revision": 0, "requested_model": "m", "requested_effort": "high",
                "requested_mode": null, "effective_model": null, "effective_effort": null,
                "effective_mode": null, "pending": false, "models": [], "modes": [], "session_trust": true},
            "runtime": {"outcome": null, "native_background_pending": false, "actor_pinned": null,
                "scope_hold_reason": null, "owned_active_processes": null, "owned_baseline_processes": null,
                "session_id": session, "actor_id": null, "attempt_id": null, "connection_epoch": null,
                "host_epoch": EPOCH, "phase": if ready {"idle"} else {"preparing"}, "busy": false,
                "ready": ready, "observed_at": 1, "cause": null, "timings": []},
            "permissions": [], "commands_status": "", "commands": [], "attachment_capabilities": [],
            "recovery": {"state": "idle", "reason": null, "can_reattach": false, "can_continue": false,
                "continuation_kind": null, "basis_revision": 0, "outcome": "", "linked_id": "",
                "source_attempt": ""},
            "instructions": [], "terminal": terminal
        })
    }

    impl ViewerTransport for LifecycleHost {
        fn call(&self, command: CommandEnvelope, _timeout: Duration) -> std::io::Result<WireReply> {
            let mut state = self.state.lock().unwrap();
            state.sent.push(command.clone());
            let session = session_of(&command).to_string();
            let result = match command.op.as_str() {
                OP_SESSION_INSPECT if session == "B" => {
                    state.inspect_b += 1;
                    match state.inspect_b {
                        1 => session_view("B", false, terminal_view("", "", "gui", "", false, false, false, "socket backend is not active")),
                        2 => session_view("B", true, terminal_view("ep-B", "th-B-old", "gui", "", false, false, true, "")),
                        _ => session_view("B", true, terminal_view("ep-B", "th-B-new", "terminal", "term-B", true, false, true, "")),
                    }
                }
                OP_SESSION_INSPECT if session == "A" => session_view("A", true,
                    terminal_view("ep-A", "th-A", "terminal", "term-A", true, true, true, "")),
                OP_TERMINAL_LEASE if session == "B" => {
                    state.lease_b = true;
                    serde_json::json!({
                        "session_id": "B", "host_epoch": EPOCH, "owner": "terminal",
                        "endpoint": "ep-B", "thread_id": "th-B-old", "input_generation": 5,
                        "peer_generation": 1, "connection_seq": 1, "peer_connected": true,
                        "lease_token": "B:3:5", "history": false
                    })
                }
                OP_TERMINAL_BACKGROUND => serde_json::json!({
                    "session_id": session, "host_epoch": EPOCH, "owner": "gui",
                    "terminal_id": format!("term-{session}"), "background": true
                }),
                OP_TERMINAL_ATTACH | OP_TERMINAL_OPEN => serde_json::json!({
                    "terminal_id": format!("term-{session}"), "renderer_token": format!("tok-{session}")
                }),
                _ => serde_json::json!({}),
            };
            Ok(WireReply {
                protocol: PROTOCOL, kind: "reply".into(),
                receipt: CommandReceipt {
                    request_id: command.request_id.clone(), op: command.op.clone(),
                    outcome: "accepted".into(), code: String::new(), message: String::new(),
                    seq: 1, at_ms: 1, result,
                },
                snapshot_seq: 1, snapshot: None,
            })
        }
    }

    fn snapshot() -> Snapshot {
        let mut a = fractal_execution::Session::new("codex", "A");
        a.id = "A".into();
        a.native_session_id = Some("th-A".into());
        a.native_binding_provisional = true;
        a.terminal_id = "term-A".into();
        a.terminal_alive = true;
        let mut b = fractal_execution::Session::new("codex", "B");
        b.id = "B".into();
        b.native_session_id = Some("th-B-old".into());
        b.native_binding_provisional = true;
        let mut project = fractal_execution::Project::default();
        project.id = "proj".into();
        project.path = "C:/tmp/mixed-project".into();
        project.sessions = vec![a, b];
        let mut state = AppState::default();
        state.projects = vec![project];
        state.active_project = Some("proj".into());
        state.active_session = Some("A".into());
        Snapshot {
            protocol: PROTOCOL, kind: "snapshot".into(), home: "C:/tmp/mixed-home".into(),
            host_epoch: EPOCH, seq: 1, state, catalogs: Default::default(), contexts: Default::default(),
            connected_sessions: Vec::new(), permissions: Vec::new(), status_line: String::new(),
            process_label: String::new(), process_text: String::new(), notices: Vec::new(),
            history_truncated: false, runtime: Default::default(), runtime_truncated: false,
        }
    }

    fn pump(ui: &mut Ui, host: &LifecycleHost, want: impl Fn(&Ui, &LifecycleHost) -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(6);
        loop {
            ui.poll_host();
            if want(ui, host) { return true; }
            if Instant::now() >= deadline { return false; }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn mixed_background_then_b_open_survives_provisional_thread_advance() {
        let host = LifecycleHost::new();
        let viewer = Viewer::over_transport(EPOCH, Box::new(host.clone()), Box::new(host.clone()))
            .expect("in-memory viewer lanes");
        let mut ui = Ui::from_snapshot(PathBuf::from("C:/tmp/mixed-home"), viewer, snapshot(), None);
        ui.select_session("A");
        let a = RemoteTerminal {
            session_id: "A".into(), terminal_id: "term-A".into(), renderer_token: "tok-A".into(),
            binding: TerminalBinding { endpoint: "ep-A".into(), thread_id: "th-A".into() },
            host_epoch: EPOCH,
            contract: TerminalContract { input_generation: Some(5), lease_token: Some("ep-A:tok".into()), ..Default::default() },
            snapshot: terminal::RemoteSnapshot { terminal_id: "term-A".into(), ..Default::default() },
            background: false,
        };
        ui.set_terminal_for_test(a);
        assert!(ui.terminal_owned_by_active());

        // A is explicitly backgrounded; its verify reply is still in flight
        // when the user selects B and opens B (mixed lifecycle).
        ui.terminal_background_action();
        ui.select_session("B");
        ui.open_terminal_with_input(None);

        let opened = pump(&mut ui, &host, |ui, _| ui.terminals.contains_key("B"));
        let status = ui.terminal_status.clone();
        assert!(opened, "B did not obtain its own PTY in the mixed lifecycle: status={status:?} ops={:?}", host.sent().iter().map(|c| (c.op.clone(), session_of(c).to_string())).collect::<Vec<_>>());
        assert_eq!(host.count(OP_TERMINAL_ATTACH, "B") + host.count(OP_TERMINAL_OPEN, "B"), 1,
            "B did not reach exactly one terminal open/attach");
        let b = ui.terminals.get("B").expect("B terminal");
        assert_eq!(b.terminal_id, "term-B");
        assert_eq!(b.binding.endpoint, "ep-B");
        assert_eq!(b.binding.thread_id, "th-B-new", "confirmed thread was not adopted");

        // A keeps its exact background PTY/id; the late A verify is applied.
        let a = ui.terminals.get("A").expect("A must keep its PTY");
        assert_eq!(a.terminal_id, "term-A");
        assert_eq!(a.binding, TerminalBinding { endpoint: "ep-A".into(), thread_id: "th-A".into() });
        assert!(a.background, "A's accepted background was lost: ops={:?} status={:?}", host.sent().iter().map(|c| (c.op.clone(), session_of(c).to_string())).collect::<Vec<_>>(), ui.terminal_status);
        assert_eq!(host.count(OP_TERMINAL_LEASE, "B"), 1, "B lease must not be retried");
    }
}
