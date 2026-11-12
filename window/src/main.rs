#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]

mod backend;
mod diagnostics;
mod handoff;
mod mascot;
mod model;
mod memory;
mod store;
#[path = "../ui/session-tabs.rs"]
mod session_tabs;
#[cfg(test)]
mod ux_tests;

use backend::{Backend, Command, Event, PermissionRequest};
use diagnostics::{Diagnostic, Kind as DiagKind, Stage as DiagStage};
use handoff::{
    MemoryHooks, NormalizedEvent, ToolRecord, TurnContext, TurnOutcome,
};
use model::{
    choose_effort, new_id, now_ms, AppState, ChatMessage, Choice, ModelChoice, PROVIDERS,
};
use serde_json::Value;
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

slint::include_modules!();

static EXIT_CODE: AtomicI32 = AtomicI32::new(0);

#[cfg(test)]
thread_local! {
    static NEXT_SNAPSHOT_WORKER: std::cell::RefCell<Option<diagnostics::SnapshotWorker>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn install_snapshot_worker_for_test(worker: diagnostics::SnapshotWorker) {
    NEXT_SNAPSHOT_WORKER.with(|slot| *slot.borrow_mut() = Some(worker));
}

fn open_snapshot_worker(home: &std::path::Path) -> diagnostics::SnapshotWorker {
    #[cfg(test)]
    {
        if let Some(worker) = NEXT_SNAPSHOT_WORKER.with(|slot| slot.borrow_mut().take()) {
            return worker;
        }
    }
    diagnostics::SnapshotWorker::fs(home.to_path_buf())
}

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

// Retain unchanged menu/tab models so the periodic sync preserves keyboard focus.
fn ui_choices(current: ModelRc<ChoiceEntry>, entries: Vec<ChoiceEntry>) -> ModelRc<ChoiceEntry> {
    if current.iter().eq(entries.iter().cloned()) { current }
    else { ModelRc::new(VecModel::from(entries)) }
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
    }
}

fn meta_card(title: impl Into<String>) -> EventExample {
    card("meta", title, "", "")
}

fn tool_card(tool: &ToolRecord) -> EventExample {
    let first_line = tool.detail.lines().next().unwrap_or("").trim();
    let path = short_chars(first_line, 96);
    let one = ToolExample {
        call_id: short_id(&tool.call_id).into(),
        name: tool.name.clone().into(),
        path: path.into(),
        state: tool.status.clone().into(),
        state_label: tool_state_label(&tool.status).into(),
        args: short_chars(&tool.detail, 900).into(),
        result: short_chars(&tool.status, 160).into(),
        changes: empty_changes(),
    };
    let mut out = card("tools", "", "", "");
    out.tools = ModelRc::from(Rc::new(VecModel::from(vec![one])));
    out
}

fn reasoning_card(title: impl Into<String>, body: impl Into<String>) -> EventExample {
    card("reasoning", title, body, "")
}

fn permission_card(p: &PermissionRequest) -> EventExample {
    let choices = p
        .options
        .iter()
        .map(|o| o.label.clone())
        .collect::<Vec<_>>()
        .join(" · ");
    let detail = if choices.is_empty() {
        p.detail.clone()
    } else {
        format!("{}\nCLI предлагает: {}", p.detail, choices)
    };
    card("permission", p.title.clone(), detail, "")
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
    if id.chars().count() <= 12 {
        return id.to_string();
    }
    id.chars().take(12).collect::<String>() + "…"
}

fn provider_index(provider: &str) -> i32 {
    match provider {
        "grok" => 1,
        "dsh" => 2,
        _ => 0,
    }
}

fn provider_display(provider: &str) -> &'static str {
    match provider {
        "grok" => "GROK",
        "dsh" => "DSH",
        _ => "CODEX",
    }
}

fn looks_like_allow(option: &str) -> bool {
    matches!(option, "allow-once" | "allow_once" | "accept" | "grant")
}

fn looks_like_deny(option: &str) -> bool {
    matches!(option, "reject-once" | "reject_once" | "deny" | "decline" | "cancel" | "cancelled")
}

fn pick_permission_option(p: &PermissionRequest, action: &str) -> Option<String> {
    let wants_deny = action == "deny"
        || action.starts_with("decline")
        || action.starts_with("reject")
        || action.starts_with("cancel");
    if wants_deny {
        return p
            .options
            .iter()
            .find(|o| o.kind == "reject_once")
            .or_else(|| p.options.iter().find(|o| o.kind.is_empty() && looks_like_deny(&o.id)))
            .map(|o| o.id.clone());
    }
    p.options
        .iter()
        .find(|o| o.kind == "allow_once")
        .or_else(|| p.options.iter().find(|o| o.kind.is_empty() && looks_like_allow(&o.id)))
        .map(|o| o.id.clone())
}

#[derive(Clone, Default)]
struct Catalog {
    models: Vec<ModelChoice>,
    efforts: Vec<Choice>,
}

struct ActiveDiagnostic {
    event: Diagnostic,
    display: String,
}

struct Smoke {
    provider: String,
    prompt: String,
    followup: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    stage: u8,
    deadline: Instant,
    stop_after: Option<Duration>,
    stop_at: Option<Instant>,
    auto_permission: Option<String>,
    permission_seen: bool,
}

struct Ui {
    home: PathBuf,
    state: AppState,
    backend: Rc<Backend>,
    handoff: Box<dyn MemoryHooks>,
    catalogs: HashMap<String, Catalog>,
    models: Vec<ModelChoice>,
    efforts: Vec<Choice>,
    connected: bool,
    connection_epoch: u64,
    accepting_events: bool,
    busy: bool,
    stopping: bool,
    selection_valid: bool,
    status: String,
    diagnostics: VecDeque<Diagnostic>,
    stage_diagnostics: VecDeque<Diagnostic>,
    diagnostics_dropped: u64,
    diagnostics_lost: u64,
    active_diagnostic: Option<ActiveDiagnostic>,
    diagnostic_attempt: Option<String>,
    snapshots: diagnostics::SnapshotWorker,
    snapshot_fault: bool,
    pending_attempt: Option<String>,
    current_attempt: Option<String>,
    pending_text: Option<String>,
    pending_ctx: Option<TurnContext>,
    current_turn_id: String,
    turn_id_source: String,
    permissions: VecDeque<PermissionRequest>,
    context_used: u64,
    context_size: u64,
    capabilities: HashMap<String, Value>,
    dirty: bool,
    last_feed_sig: u64,
    suggested_page: Option<i32>,
    force_help: bool,
    turn_started_at: Option<Instant>,
    turn_confirmed: bool,
    turn_tools: Vec<ToolRecord>,
    turn_assistant: String,
    turn_finished: bool,
    last_turn_status: String,
    last_turn_detail: String,
    smoke: Option<Smoke>,
}

impl Ui {
    fn new(home: PathBuf, smoke: Option<Smoke>, cwd_override: Option<String>) -> (Self, Receiver<Event>) {
        let (tx, rx) = mpsc::channel();
        let backend = Rc::new(Backend::spawn(home.clone(), tx));
        (Self::load(home, smoke, cwd_override, backend), rx)
    }

    fn load(home: PathBuf, smoke: Option<Smoke>, cwd_override: Option<String>, backend: Rc<Backend>) -> Self {
        let _ = std::fs::create_dir_all(home.join("projects"));
        let default_cwd = cwd_override.as_ref().map(PathBuf::from)
            .or_else(|| std::env::current_dir().ok()).unwrap_or_else(|| home.join("projects").join("default"));
        let (mut state, note) = store::load_or_default(&home, &default_cwd);
        if state.active_project().is_none() {
            state = AppState::default_for(&default_cwd);
        }
        if let Some(cwd) = cwd_override {
            let p = PathBuf::from(cwd);
            let _ = std::fs::create_dir_all(&p);
            state.ensure_project(&p);
        }

        let provider = smoke
            .as_ref()
            .map(|s| s.provider.clone())
            .or_else(|| state.active_session().map(|s| s.provider.clone()))
            .unwrap_or_else(|| {
                if PROVIDERS.contains(&state.last_provider.as_str()) {
                    state.last_provider.clone()
                } else {
                    "codex".into()
                }
            });

        if smoke.is_some()
            || state.active_session().is_none()
            || state
                .active_session()
                .map(|s| s.provider != provider)
                .unwrap_or(true)
        {
            state.new_session(&provider);
        }
        if let Some(smoke) = &smoke {
            if let Some(s) = state.active_session_mut() {
                if let Some(model) = &smoke.model {
                    s.model = model.clone();
                }
                if let Some(effort) = &smoke.effort {
                    s.effort = effort.clone();
                }
            }
        }
        for project in &mut state.projects {
            for session in &mut project.sessions {
                let interrupted_attempt = session.in_flight.take();
                let mut unfinished = interrupted_attempt.is_some();
                for message in &mut session.messages {
                    let interrupted_user = interrupted_attempt.as_ref().map(|attempt|
                        message.id == format!("user-{attempt}")).unwrap_or(false);
                    if interrupted_user || matches!(message.status.as_str(), "pending" | "streaming" | "running" | "in_progress") {
                        message.status = "unknown".into();
                        unfinished = true;
                        if message.role == "you" && session.draft.is_empty() {
                            session.draft = message.body.clone();
                        }
                    }
                }
                if unfinished {
                    session.messages.push(ChatMessage::new("notice", "Система",
                        "Предыдущий запуск завершился во время хода; исход неизвестен. Частичный результат сохранён, автоматического повтора нет."));
                }
            }
        }

        let snapshots = open_snapshot_worker(&home);
        let mut ui = Self {
            handoff: Box::new(memory::AutomaticMemory::new(&home)),
            home,
            state,
            backend,
            catalogs: HashMap::new(),
            models: Vec::new(),
            efforts: Vec::new(),
            connected: false,
            connection_epoch: 0,
            accepting_events: false,
            busy: false,
            stopping: false,
            selection_valid: false,
            status: note.unwrap_or_else(|| "Запуск…".into()),
            diagnostics: VecDeque::new(),
            stage_diagnostics: VecDeque::new(),
            diagnostics_dropped: 0,
            diagnostics_lost: 0,
            active_diagnostic: None,
            diagnostic_attempt: None,
            snapshots,
            snapshot_fault: false,
            pending_attempt: None,
            current_attempt: None,
            pending_text: None,
            pending_ctx: None,
            current_turn_id: String::new(),
            turn_id_source: String::new(),
            permissions: VecDeque::new(),
            context_used: 0,
            context_size: 0,
            capabilities: HashMap::new(),
            dirty: false,
            last_feed_sig: 0,
            suggested_page: None,
            force_help: false,
            turn_started_at: None,
            turn_confirmed: false,
            turn_tools: Vec::new(),
            turn_assistant: String::new(),
            turn_finished: false,
            last_turn_status: String::new(),
            last_turn_detail: String::new(),
            smoke,
        };
        ui.connect();
        ui
    }

    fn save(&mut self) {
        match store::save(&self.home, &self.state) {
            Ok(()) => self.dirty = false,
            Err(e) => {
                self.status = format!("Не удалось сохранить состояние: {e}");
                self.dirty = true;
                eprintln!("{}", self.status);
            }
        }
    }

    fn active(&self) -> Option<&model::Session> {
        self.state.active_session()
    }

    fn active_mut(&mut self) -> Option<&mut model::Session> {
        self.state.active_session_mut()
    }

    fn provider(&self) -> String {
        self.active()
            .map(|s| s.provider.clone())
            .unwrap_or_else(|| "codex".into())
    }

    fn reset_for_session(&mut self) {
        self.diagnostic_attempt = None;
        self.connected = false;
        self.busy = false;
        self.stopping = false;
        self.pending_attempt = None;
        self.current_attempt = None;
        self.pending_text = None;
        self.pending_ctx = None;
        self.current_turn_id.clear();
        self.turn_id_source.clear();
        self.permissions.clear();
        self.context_used = 0;
        self.context_size = 0;
        self.turn_finished = false;
        self.turn_started_at = None;
        self.turn_confirmed = false;
        self.turn_tools.clear();
        self.turn_assistant.clear();
        self.last_turn_status.clear();
        self.last_turn_detail.clear();
        self.suggested_page = None;
        let provider = self.provider();
        let cat = self.catalogs.get(&provider);
        self.models = cat.map(|c| c.models.clone()).unwrap_or_default();
        self.efforts = cat.map(|c| c.efforts.clone()).unwrap_or_default();
        self.recompute_selection();
    }

    fn connect(&mut self) {
        self.diagnostic_attempt = None;
        let Some(project) = self.state.active_project().cloned() else {
            self.status = "Нет проекта".into();
            return;
        };
        let Some(session) = self.state.active_session().cloned() else {
            self.status = "Нет сессии".into();
            return;
        };
        self.models = self
            .catalogs
            .get(&session.provider)
            .map(|c| c.models.clone())
            .unwrap_or_default();
        self.efforts = self
            .catalogs
            .get(&session.provider)
            .map(|c| c.efforts.clone())
            .unwrap_or_default();
        self.connected = false;
        self.busy = false;
        self.stopping = false;
        self.pending_attempt = None;
        self.current_attempt = None;
        self.pending_text = None;
        self.pending_ctx = None;
        self.current_turn_id.clear();
        self.turn_id_source.clear();
        self.turn_finished = false;
        self.turn_confirmed = false;
        self.status = format!("Подключение {}…", session.provider);
        self.recompute_selection();
        self.connection_epoch = self.connection_epoch.wrapping_add(1);
        self.accepting_events = false;
        self.backend.send(Command::Connect {
            provider: session.provider,
            cwd: project.path,
            model: session.model,
            effort: session.effort,
            resume: session.native_session_id,
        });
    }

    fn find_provider_session(&self, provider: &str) -> Option<String> {
        self.state
            .active_project()
            .and_then(|p| {
                p.sessions
                    .iter()
                    .filter(|s| s.provider == provider)
                    .max_by_key(|s| s.updated_at)
                    .map(|s| s.id.clone())
            })
    }

    fn switch_provider(&mut self, provider: String) -> bool {
        if !PROVIDERS.contains(&provider.as_str()) {
            self.status = "Неизвестный CLI".into();
            return false;
        }
        if self.busy {
            self.status = "Сначала завершите или остановите текущий ход".into();
            return false;
        }
        if self.provider() == provider {
            if !self.connected {
                self.connect();
            }
            return true;
        }
        if let Some(id) = self.find_provider_session(&provider) {
            self.state.select_session(&id);
        } else {
            self.state.new_session(&provider);
        }
        self.reset_for_session();
        self.connect();
        self.save();
        true
    }

    fn new_session(&mut self) -> bool {
        if self.busy {
            self.status = "Сначала завершите или остановите текущий ход".into();
            return false;
        }
        let provider = self.provider();
        self.state.new_session(&provider);
        self.reset_for_session();
        self.connect();
        self.save();
        true
    }

    fn select_session(&mut self, id: &str) -> bool {
        if self.busy {
            self.status = "Сначала завершите или остановите текущий ход".into();
            return false;
        }
        if self.state.select_session(id) {
            self.reset_for_session();
            self.connect();
            self.save();
            true
        } else {
            self.status = "Сессия не найдена в активном проекте".into();
            false
        }
    }

    fn open_project(&mut self, path: String) -> bool {
        if self.busy {
            self.status = "Сначала завершите или остановите текущий ход".into();
            return false;
        }
        let path = path.trim().trim_matches('"').trim_matches('\'').to_string();
        if path.is_empty() {
            self.status = "Укажите путь к проекту".into();
            return false;
        }
        let p = PathBuf::from(&path);
        if !p.is_dir() {
            self.status = format!("Каталог не найден: {path}");
            return false;
        }
        let provider = self.provider();
        self.state.ensure_project(&p);
        if self.state.active_session().is_none() {
            self.state.new_session(&provider);
        }
        self.reset_for_session();
        self.connect();
        self.save();
        true
    }

    fn draft_changed(&mut self, text: String) {
        if let Some(s) = self.active_mut() {
            s.draft = text;
            s.updated_at = now_ms();
        }
        self.dirty = true;
    }

    fn clear_draft(&mut self) {
        if let Some(s) = self.active_mut() {
            s.draft.clear();
            s.updated_at = now_ms();
        }
        self.dirty = true;
    }

    fn recompute_selection(&mut self) {
        let Some(s) = self.active() else {
            self.selection_valid = false;
            return;
        };
        let model_ok = !self.models.is_empty() && self.models.iter().any(|m| m.id == s.model);
        let effort_ok = self.efforts.is_empty() || self.efforts.iter().any(|e| e.id == s.effort);
        self.selection_valid = model_ok && effort_ok;
    }

    fn model_efforts(&self, model: &str) -> Vec<Choice> {
        self.models
            .iter()
            .find(|m| m.id == model)
            .map(|m| {
                if m.efforts.is_empty() {
                    self.efforts.clone()
                } else {
                    m.efforts.clone()
                }
            })
            .unwrap_or_else(|| self.efforts.clone())
    }

    fn apply_catalog(
        &mut self,
        provider: String,
        models: Vec<ModelChoice>,
        efforts: Vec<Choice>,
        current_model: String,
        current_effort: String,
    ) {
        self.catalogs.insert(
            provider.clone(),
            Catalog {
                models: models.clone(),
                efforts: efforts.clone(),
            },
        );
        if self.provider() != provider {
            return;
        }
        self.models = models;
        self.efforts = efforts;
        let models = self.models.clone();
        let (current, wanted_effort) = self
            .active()
            .map(|s| (s.model.clone(), s.effort.clone()))
            .unwrap_or_default();
        let chosen_model = if !models.is_empty() && !models.iter().any(|m| m.id == current) {
            if !current_model.is_empty() && models.iter().any(|m| m.id == current_model) {
                current_model.clone()
            } else {
                models.first().map(|m| m.id.clone()).unwrap_or_default()
            }
        } else {
            current
        };
        let available = models
            .iter()
            .find(|m| m.id == chosen_model)
            .map(|m| {
                if m.efforts.is_empty() {
                    self.efforts.clone()
                } else {
                    m.efforts.clone()
                }
            })
            .unwrap_or_else(|| self.efforts.clone());
        let chosen_effort = if !available.is_empty() && !available.iter().any(|e| e.id == wanted_effort) {
            choose_effort(&available, &current_effort)
        } else if wanted_effort.is_empty() && !available.is_empty() {
            choose_effort(&available, &current_effort)
        } else {
            wanted_effort
        };
        let changed = self
            .active()
            .map(|x| x.model != chosen_model || x.effort != chosen_effort)
            .unwrap_or(false);
        if let Some(s) = self.active_mut() {
            s.model = chosen_model;
            s.effort = chosen_effort;
        }
        self.efforts = available;
        if changed {
            let model = self.active().map(|s| s.model.clone()).unwrap_or_default();
            let effort = self.active().map(|s| s.effort.clone()).unwrap_or_default();
            self.backend.send(Command::SetConfig { model, effort });
        }
        self.dirty = true;
        self.recompute_selection();
    }

    fn apply_efforts(&mut self, model: String, efforts: Vec<Choice>, default_effort: String) {
        if let Some(s) = self.active_mut() {
            s.model = model;
            if !efforts.is_empty() && !efforts.iter().any(|e| e.id == s.effort) {
                s.effort = if !default_effort.is_empty() {
                    default_effort
                } else {
                    choose_effort(&efforts, &s.effort)
                };
            }
        }
        self.efforts = efforts;
        self.dirty = true;
        self.recompute_selection();
    }

    fn model_picked(&mut self, model: String) {
        let Some(choice) = self.models.iter().find(|m| m.id == model).cloned() else {
            self.status = "Эта модель не предлагается текущим CLI".into();
            return;
        };
        let efforts = self.model_efforts(&model);
        let Some(s) = self.active_mut() else {
            return;
        };
        s.model = model.clone();
        if !efforts.is_empty() && !efforts.iter().any(|e| e.id == s.effort) {
            s.effort = if !choice.default_effort.is_empty() {
                choice.default_effort.clone()
            } else {
                choose_effort(&efforts, &s.effort)
            };
        }
        let effort = s.effort.clone();
        self.efforts = efforts;
        self.backend.send(Command::SetConfig {
            model: model.clone(),
            effort: effort.clone(),
        });
        self.backend.send(Command::ModelSelected {
            model: model.clone(),
        });
        self.status = format!(
            "Следующий ход: {} / {}",
            short_chars(&model, 40),
            short_chars(&effort, 20)
        );
        self.dirty = true;
        self.recompute_selection();
    }

    fn effort_picked(&mut self, effort: String) {
        if !self.efforts.iter().any(|e| e.id == effort) {
            self.status = "Это усилие не предлагается текущей моделью".into();
            return;
        }
        let Some(s) = self.active_mut() else {
            return;
        };
        s.effort = effort.clone();
        let model = s.model.clone();
        self.backend.send(Command::SetConfig { model, effort });
        self.status = "Усилие следующего хода обновлено".into();
        self.dirty = true;
        self.recompute_selection();
    }

    fn cycle_model(&mut self) {
        if self.models.is_empty() {
            self.status = "Каталог моделей ещё не получен".into();
            return;
        }
        let current = self.active().map(|s| s.model.clone()).unwrap_or_default();
        let index = self
            .models
            .iter()
            .position(|m| m.id == current)
            .map(|i| (i + 1) % self.models.len())
            .unwrap_or(0);
        let id = self.models[index].id.clone();
        self.model_picked(id);
    }

    fn cycle_effort(&mut self) {
        if self.efforts.is_empty() {
            self.status = "Усилия ещё не получены от CLI".into();
            return;
        }
        let current = self.active().map(|s| s.effort.clone()).unwrap_or_default();
        let index = self
            .efforts
            .iter()
            .position(|e| e.id == current)
            .map(|i| (i + 1) % self.efforts.len())
            .unwrap_or(0);
        let id = self.efforts[index].id.clone();
        self.effort_picked(id);
    }

    fn chosen_model(&self, wanted: &str) -> Option<String> {
        if wanted.is_empty() {
            return None;
        }
        if let Ok(index) = wanted.parse::<usize>() {
            if index >= 1 && index <= self.models.len() {
                return Some(self.models[index - 1].id.clone());
            }
        }
        let lower = wanted.to_ascii_lowercase();
        self.models
            .iter()
            .find(|m| m.id == wanted)
            .or_else(|| self.models.iter().find(|m| m.id.eq_ignore_ascii_case(wanted)))
            .or_else(|| {
                self.models
                    .iter()
                    .find(|m| m.id.to_ascii_lowercase().starts_with(&lower))
            })
            .or_else(|| {
                self.models
                    .iter()
                    .find(|m| m.label.to_ascii_lowercase().contains(&lower))
            })
            .map(|m| m.id.clone())
    }

    fn chosen_effort(&self, wanted: &str) -> Option<String> {
        if wanted.is_empty() {
            return None;
        }
        if let Ok(index) = wanted.parse::<usize>() {
            if index >= 1 && index <= self.efforts.len() {
                return Some(self.efforts[index - 1].id.clone());
            }
        }
        self.efforts
            .iter()
            .find(|e| e.id == wanted)
            .or_else(|| self.efforts.iter().find(|e| e.id.eq_ignore_ascii_case(wanted)))
            .map(|e| e.id.clone())
    }

    fn submit(&mut self, text: String) {
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        if text.starts_with('/') {
            self.command(&text);
            return;
        }
        if text.chars().count() > MAX_PROMPT_CHARS {
            self.status = "Слишком длинный ввод; текст сохранён".into();
            return;
        }
        if self.busy || self.stopping {
            self.status = "Ход уже идёт; ввод сохранён".into();
            return;
        }
        if !self.connected {
            self.status = "Нет соединения с CLI; ввод сохранён".into();
            return;
        }
        self.recompute_selection();
        if !self.selection_valid {
            self.status = "Выберите доступную модель и усилие; ввод сохранён".into();
            return;
        }
        let Some(session) = self.active().cloned() else {
            self.status = "Нет активной сессии".into();
            return;
        };
        let Some(project) = self.state.active_project().cloned() else {
            self.status = "Нет активного проекта".into();
            return;
        };
        let attempt_id = new_id("turn");
        let mut ctx = TurnContext {
            schema: handoff::SCHEMA,
            at_ms: now_ms(),
            project_id: project.id,
            project_path: project.path,
            session_id: session.id,
            provider: session.provider.clone(),
            native_session_id: session.native_session_id.clone(),
            model: session.model.clone(),
            effort: session.effort.clone(),
            attempt_id: attempt_id.clone(),
            user_text: text.clone(),
            sent_text: text.clone(),
            capabilities: self
                .capabilities
                .get(&session.provider)
                .cloned()
                .unwrap_or(Value::Null),
        };
        let prefix = self.handoff.before_send(&ctx);
        self.flush_memory_notices();
        let sent_text = match prefix {
            Some(prefix) if !prefix.trim().is_empty() => format!("{prefix}\n\n{text}"),
            _ => text.clone(),
        };
        ctx.sent_text = sent_text.clone();
        self.pending_text = Some(text);
        if let Some(session) = self.active_mut() {
            session.in_flight = Some(attempt_id.clone());
        }
        self.pending_attempt = Some(attempt_id.clone());
        self.current_attempt = Some(attempt_id.clone());
        self.pending_ctx = Some(ctx);
        self.display_pending_user();
        self.busy = true;
        self.stopping = false;
        self.turn_finished = false;
        self.turn_confirmed = false;
        self.turn_started_at = Some(Instant::now());
        self.turn_tools.clear();
        self.turn_assistant.clear();
        self.current_turn_id.clear();
        self.turn_id_source.clear();
        self.status = "Отправка…".into();
        self.suggested_page = Some(1);
        let queued = self.backend.send(Command::Prompt {
            attempt_id,
            text: sent_text,
            model: session.model,
            effort: session.effort,
        });
        if queued {
            self.clear_draft();
        } else {
            self.finish_turn("unknown".into(), "Подключение не приняло запрос; автоматического повтора нет".into());
        }
        self.dirty = true;
    }

    fn stop(&mut self) {
        if !self.busy {
            self.status = "Нет активного хода".into();
            return;
        }
        let Some(attempt_id) = self.current_attempt.clone() else {
            self.status = "Попытка ещё не подтверждена; остановка недоступна".into();
            return;
        };
        self.stopping = true;
        self.status = "Останавливаю…".into();
        self.backend.send(Command::Cancel { attempt_id });
    }

    fn command(&mut self, text: &str) {
        let source_session = self.state.active_session.clone();
        let source_draft = self.active().map(|session| session.draft.clone()).unwrap_or_default();
        let mut navigation_succeeded = false;
        let mut parts = text.splitn(2, char::is_whitespace);
        let command = parts.next().unwrap_or("").to_ascii_lowercase();
        let rest = parts.next().unwrap_or("").trim().to_string();
        match command.as_str() {
            "/help" | "/?" => {
                self.force_help = true;
                self.clear_draft();
                self.status = "Справка открыта".into();
            }
            "/new" => {
                if rest == "session" || rest.is_empty() {
                    navigation_succeeded = self.new_session();
                }
            }
            "/project" => {
                if rest.is_empty() {
                    self.status = "Использование: /project <абсолютный путь>".into();
                    self.suggested_page = Some(3);
                } else if self.open_project(rest) {
                    navigation_succeeded = true;
                    self.status = "Проект открыт; сессия восстановлена".into();
                }
            }
            "/provider" => {
                if rest.is_empty() {
                    self.status = "Использование: /provider codex|grok|dsh".into();
                    self.suggested_page = Some(3);
                } else if self.switch_provider(rest.to_ascii_lowercase()) {
                    navigation_succeeded = true;
                }
            }
            "/session" => {
                if rest.is_empty() || rest == "new" {
                    if self.new_session() {
                        self.consume_source_command(&source_session, &source_draft, text);
                    }
                    return;
                }
                let Some(project) = self.state.active_project() else {
                    return;
                };
                let chosen = rest
                    .parse::<usize>()
                    .ok()
                    .filter(|n| *n >= 1 && *n <= project.sessions.len())
                    .map(|n| project.sessions[n - 1].id.clone())
                    .or_else(|| {
                        project
                            .sessions
                            .iter()
                            .find(|s| s.id == rest || s.id.starts_with(&rest))
                            .map(|s| s.id.clone())
                    });
                if let Some(id) = chosen {
                    if self.select_session(&id) {
                        navigation_succeeded = true;
                        self.status = "Сессия выбрана".into();
                    }
                } else {
                    self.status = "Сессия не найдена; /sessions покажет номера".into();
                }
            }
            "/sessions" => {
                self.suggested_page = Some(3);
                self.status = "Сессии проекта показаны в 03 Границы".into();
                self.clear_draft();
            }
            "/model" => {
                if rest.is_empty() {
                    self.suggested_page = Some(3);
                    self.status = "Модели показаны в 03 Границы; /model <id|номер>".into();
                } else if let Some(id) = self.chosen_model(&rest) {
                    self.model_picked(id);
                    self.clear_draft();
                } else {
                    self.status = "Модель не найдена в текущем каталоге; ввод сохранён".into();
                }
            }
            "/effort" => {
                if rest.is_empty() {
                    self.suggested_page = Some(3);
                    self.status = "Усилия показаны в 03 Границы; /effort <id|номер>".into();
                } else if let Some(id) = self.chosen_effort(&rest) {
                    self.effort_picked(id);
                    self.clear_draft();
                } else {
                    self.status = "Усилие не найдено; ввод сохранён".into();
                }
            }
            "/stop" => {
                self.stop();
                self.clear_draft();
            }
            _ => {
                self.status = format!("Неизвестная команда {command}; ввод сохранён");
            }
        }
        if navigation_succeeded {
            self.consume_source_command(&source_session, &source_draft, text);
        }
    }

    fn consume_source_command(&mut self, source: &Option<String>, original: &str, command: &str) {
        if original.trim() == command.trim() {
            if let Some(session) = self.state.projects.iter_mut().flat_map(|project| project.sessions.iter_mut())
                .find(|session| Some(&session.id) == source.as_ref()) {
                session.draft.clear();
                self.dirty = true;
            }
        }
    }

    fn answer_permission(&mut self, action: String) {
        let Some(p) = self.permissions.front() else {
            self.status = "Нет активного запроса разрешения".into();
            return;
        };
        let Some(option) = pick_permission_option(p, &action) else {
            self.status = "У CLI нет подходящего варианта разрешения".into();
            return;
        };
        let id = p.id.clone();
        self.backend.send(Command::Permission { id, option });
        self.status = "Ответ на разрешение отправлен".into();
    }

    fn current_permission(&self) -> Option<&PermissionRequest> {
        self.permissions.front()
    }

    fn log_normalized(
        &mut self,
        kind: &str,
        role: &str,
        text: &str,
        status: &str,
        detail: &str,
        tool: Option<ToolRecord>,
    ) {
        let Some(ctx) = self.pending_ctx.as_ref() else {
            return;
        };
        let mut ev = NormalizedEvent::new(kind, ctx);
        ev.turn_id = self.current_turn_id.clone();
        ev.turn_id_source = self.turn_id_source.clone();
        ev.role = role.into();
        ev.text = text.into();
        ev.status = status.into();
        ev.detail = detail.into();
        ev.tool = tool;
        self.handoff.normalized(&ev);
    }

    fn finish_turn(&mut self, status: String, detail: String) {
        // A delayed diagnostic for the latest failed/unknown attempt can still
        // explain that outcome, but cannot become current after success or a
        // newer attempt. This is UI-only provenance, never persisted state.
        self.diagnostic_attempt = self.current_attempt.clone().or(self.pending_attempt.clone());
        if let Some(session) = self.active_mut() {
            session.in_flight = None;
        }
        if !self.turn_confirmed || matches!(status.as_str(), "failed" | "error" | "refused" | "unknown") {
            let original = self.pending_ctx.as_ref().map(|ctx| ctx.user_text.clone());
            if let (Some(original), Some(session)) = (original, self.active_mut()) {
                if session.draft.is_empty() { session.draft = original; }
            }
        }
        let started = self.turn_confirmed;
        self.turn_confirmed = false;
        if !started {
            self.pending_user_status("unconfirmed");
            self.busy = false;
            self.stopping = false;
            self.turn_finished = true;
            self.status = if detail.is_empty() {
                "Подтверждение хода не получено; ввод сохранён".into()
            } else {
                format!("Подтверждение хода не получено: {detail}")
            };
            self.pending_attempt = None;
            self.current_attempt = None;
            self.pending_text = None;
            let outcome = TurnOutcome {
                status: status.clone(),
                detail: detail.clone(),
                assistant_text: String::new(),
                tool_calls: Vec::new(),
                context_used: self.context_used,
                context_size: self.context_size,
                duration_ms: self
                    .turn_started_at
                    .map(|t| t.elapsed().as_millis() as u64)
                    .unwrap_or(0),
                turn_id: String::new(),
                turn_id_source: "none".into(),
            };
            let ctx = self.pending_ctx.take();
            if let Some(ctx) = ctx {
                self.handoff.after_turn(&ctx, &outcome);
            }
            self.last_turn_status = status;
            self.last_turn_detail = detail;
            self.turn_started_at = None;
            self.dirty = true;
            return;
        }
        self.commit_pending_user();

        let ok = status == "completed" || status == "end_turn" || status == "done";
        let cancelled = status == "cancelled" || status == "interrupted";
        let user_id = self.current_attempt.as_ref().map(|attempt| format!("user-{attempt}"));
        if let Some(session) = self.active_mut() {
            let start = session.messages.iter().rposition(|message| Some(&message.id) == user_id.as_ref())
                .map(|index| index + 1).unwrap_or(session.messages.len());
            for message in session.messages.iter_mut().skip(start) {
                if message.status == "streaming" {
                    message.status = if ok { "done" } else { "partial" }.into();
                } else if matches!(message.status.as_str(), "running" | "in_progress" | "pending") {
                    let thought = message.author.eq_ignore_ascii_case("thought") || message.author.eq_ignore_ascii_case("reasoning");
                    message.status = if thought && ok { "done" } else if cancelled { "cancelled" } else { "unknown" }.into();
                }
            }
        }
        for tool in &mut self.turn_tools {
            if matches!(tool.status.as_str(), "running" | "in_progress" | "pending") {
                let thought = tool.name.eq_ignore_ascii_case("thought") || tool.name.eq_ignore_ascii_case("reasoning");
                tool.status = if thought && ok { "completed" } else if cancelled { "cancelled" } else { "unknown" }.into();
            }
        }
        if ok {
            self.status = "Готово".into();
        } else if cancelled {
            self.status = "Ход остановлен".into();
            self.push_system("Ход остановлен; позднее событие не переписывает другую работу", "notice");
            self.suggested_page = Some(3);
        } else {
            let label = if detail.is_empty() {
                format!("Ход не завершён: {status}")
            } else {
                format!("Ход не завершён: {status} · {detail}")
            };
            self.status = label.clone();
            self.push_system(&label, "error");
            self.suggested_page = Some(3);
        }

        let outcome = TurnOutcome {
            status: status.clone(),
            detail: detail.clone(),
            assistant_text: self.turn_assistant.clone(),
            tool_calls: self.turn_tools.clone(),
            context_used: self.context_used,
            context_size: self.context_size,
            duration_ms: self
                .turn_started_at
                .map(|t| t.elapsed().as_millis() as u64)
                .unwrap_or(0),
            turn_id: self.current_turn_id.clone(),
            turn_id_source: self.turn_id_source.clone(),
        };
        let ctx = self.pending_ctx.take();
        if let Some(ctx) = ctx {
            self.handoff.after_turn(&ctx, &outcome);
            let mut ev = NormalizedEvent::new("turn_outcome", &ctx);
            ev.turn_id = outcome.turn_id.clone();
            ev.turn_id_source = outcome.turn_id_source.clone();
            ev.status = outcome.status.clone();
            ev.detail = outcome.detail.clone();
            ev.text = outcome.assistant_text.clone();
            ev.tool = None;
            self.handoff.normalized(&ev);
        }
        self.busy = false;
        self.stopping = false;
        self.turn_finished = true;
        self.pending_attempt = None;
        self.current_attempt = None;
        self.pending_text = None;
        self.permissions.clear();
        self.last_turn_status = status;
        self.last_turn_detail = detail;
        self.turn_started_at = None;
        self.dirty = true;
    }

    fn record_diagnostic(&mut self, event: Diagnostic) {
        if !self.accepting_events || event.epoch != self.connection_epoch {
            return;
        }
        if event.kind == DiagKind::Stage {
            while self.stage_diagnostics.len() >= diagnostics::STAGE_CAP {
                self.stage_diagnostics.pop_front();
                self.diagnostics_dropped = self.diagnostics_dropped.saturating_add(1);
            }
            self.stage_diagnostics.push_back(event.clone());
        }
        while self.diagnostics.len() >= diagnostics::HISTORY_CAP {
            self.diagnostics.pop_front();
            self.diagnostics_dropped = self.diagnostics_dropped.saturating_add(1);
        }
        self.diagnostics.push_back(event.clone());
        if event.kind == DiagKind::QueueLoss {
            self.diagnostics_lost = self.diagnostics_lost.saturating_add(event.lost.unwrap_or(0));
        }
        if event.kind.is_cause() && !event.history_only {
            let terminal_recovered = !self.busy && self.current_attempt.is_none()
                && self.pending_attempt.is_none()
                && matches!(self.last_turn_status.as_str(),
                    "completed" | "done" | "end_turn" | "cancelled" | "interrupted");
            let phase_recovered = (self.connected && matches!(event.stage,
                DiagStage::Spawn | DiagStage::Handshake | DiagStage::Catalog | DiagStage::Session))
                || (event.stage == DiagStage::Turn && terminal_recovered);
            let attempt_matches = event
                .attempt
                .as_deref()
                .map(|attempt| {
                    self.current_attempt.as_deref() == Some(attempt)
                        || self.pending_attempt.as_deref() == Some(attempt)
                        || (!self.busy && self.current_attempt.is_none()
                            && self.pending_attempt.is_none() && !terminal_recovered
                            && self.diagnostic_attempt.as_deref() == Some(attempt))
                })
                .unwrap_or(true);
            let preserve_known_cause = self.active_diagnostic.as_ref().is_some_and(|active| {
                active.event.severity == diagnostics::Severity::Error
                    && matches!(event.kind,
                        DiagKind::Eof | DiagKind::Exit | DiagKind::Unknown | DiagKind::Retry)
                    && (event.attempt.is_none() || active.event.attempt.is_none()
                        || event.attempt == active.event.attempt)
            });
            if attempt_matches && !phase_recovered && !preserve_known_cause {
                let display = event.summary();
                self.status = display.clone();
                self.active_diagnostic = Some(ActiveDiagnostic { event, display });
            }
        } else if event.kind == DiagKind::ServiceOutput
            && !self.busy
            && self.active_diagnostic.is_none()
        {
            // A service/stderr fact is shown as a status fact while idle, but
            // never as a red error and never above a current thought.
            self.status = event.summary();
        }
        self.request_snapshot();
    }

    fn apply_diagnostic_batch(&mut self, batch: diagnostics::DiagBatch) -> bool {
        let changed = batch.lost > 0 || !batch.events.is_empty();
        if batch.lost > 0 {
            // Mailbox loss is global across its epochs/providers, not a new
            // native failure attributed to whichever provider is active now.
            self.diagnostics_lost = self.diagnostics_lost.saturating_add(batch.lost);
            self.request_snapshot();
        }
        for event in batch.events {
            self.record_diagnostic(event);
        }
        changed
    }

    fn request_snapshot(&mut self) {
        self.refresh_snapshot_note();
        match diagnostics::render_snapshot(
            &self.diagnostics,
            &self.stage_diagnostics,
            self.diagnostics_dropped,
            self.diagnostics_lost,
            now_ms(),
        ) {
            Ok(bytes) => self.snapshots.submit(bytes),
            Err(_) => self.snapshot_fault = true,
        }
    }

    fn refresh_snapshot_note(&mut self) -> bool {
        // A failure note is not itself written again. Native causes stay put.
        let previous = self.snapshot_fault;
        match self.snapshots.poll_note() {
            Some(diagnostics::SnapNote::Failed) => self.snapshot_fault = true,
            Some(diagnostics::SnapNote::Saved) => self.snapshot_fault = false,
            None => {}
        }
        previous != self.snapshot_fault
    }

    fn clear_diagnostic(&mut self) {
        self.active_diagnostic = None;
    }

    fn status_line(&self) -> String {
        let base = self
            .active_diagnostic
            .as_ref()
            .map(|active| active.display.clone())
            .unwrap_or_else(|| self.status.clone());
        if self.snapshot_fault {
            format!("{base} · {}", diagnostics::SNAPSHOT_FAULT_LABEL)
        } else {
            base
        }
    }

    /// The existing process/status surface. A current system cause has priority
    /// over the latest thought; a thought/update can never hide it. The text is
    /// the safe diagnostic summary, not native stderr/stdout.
    fn process_surface(&self, session: &model::Session) -> (String, String) {
        if let Some(active) = &self.active_diagnostic {
            return ("Система".into(), self.with_snapshot_fault(&active.display));
        }
        let thought = session.messages.iter().rev().take_while(|m| m.role != "you").find(|m| {
            m.role == "tool"
                && (m.author.eq_ignore_ascii_case("thought")
                    || m.author.eq_ignore_ascii_case("reasoning"))
        });
        let progress = if self.busy {
            thought.map(|m| m.body.as_str()).unwrap_or(&self.status)
        } else {
            &self.status
        };
        let label = if self.busy && thought.is_some() {
            session.display_title()
        } else {
            String::new()
        };
        (label, self.with_snapshot_fault(progress))
    }

    fn with_snapshot_fault(&self, text: &str) -> String {
        if self.snapshot_fault {
            format!("{text} · {}", diagnostics::SNAPSHOT_FAULT_LABEL)
        } else {
            text.to_string()
        }
    }

    fn apply_event(&mut self, ev: Event) {
        if let Event::ConnectionEpoch(epoch) = ev {
            if epoch < self.connection_epoch {
                // A late marker from an already retired attempt/epoch must not
                // gate or mutate the new connection.
                return;
            }
            let current = epoch == self.connection_epoch;
            self.accepting_events = current;
            if current {
                // Only the matching new epoch retires the current cause; a
                // late old-epoch marker must not change the new connection.
                self.active_diagnostic = None;
                self.diagnostic_attempt = None;
            }
            return;
        }
        if !self.accepting_events { return; }
        match ev {
            Event::ConnectionEpoch(_) => unreachable!(),
            Event::Diagnostic(event) => {
                self.record_diagnostic(event);
            }
            Event::Status(text) => self.status = text,
            Event::Capabilities {
                provider,
                capabilities,
            } => {
                self.capabilities.insert(provider.clone(), capabilities.clone());
                self.handoff.connection(&provider, None, &capabilities);
            }
            Event::Catalog {
                provider,
                models,
                efforts,
                current_model,
                current_effort,
            } => self.apply_catalog(provider, models, efforts, current_model, current_effort),
            Event::Efforts {
                model,
                efforts,
                default_effort,
            } => self.apply_efforts(model, efforts, default_effort),
            Event::SessionReady { native_id } => {
                if let Some(s) = self.active_mut() {
                    s.native_session_id = Some(native_id.clone());
                    // Connection failures are shown while they are current,
                    // but must not become durable conversation history after a
                    // successful resume/fallback.
                    s.messages.retain(|m| {
                        !(m.role == "error"
                            && (m.body.contains("thread/start|resume")
                                || m.body.contains("session/resume")
                                || m.body.contains("session/new")
                                || m.body.contains("no rollout found")
                                || m.body.contains("native Codex thread")))
                    });
                }
                self.connected = true;
                self.status = "Соединение готово".into();
                // A successful session/thread handshake resolves a
                // connection-stage cause. A turn-stage cause is scoped to the
                // turn and is cleared by its outcome/new attempt instead.
                if self
                    .active_diagnostic
                    .as_ref()
                    .is_some_and(|active| active.event.stage != DiagStage::Turn)
                {
                    self.clear_diagnostic();
                }
                let provider = self.provider();
                if let Some(caps) = self.capabilities.get(&provider).cloned() {
                    self.handoff
                        .connection(&provider, Some(native_id.as_str()), &caps);
                }
                self.dirty = true;
            }
            Event::AssistantStart { id } => {
                self.commit_pending_user();
                let provider = self.provider();
                let author = provider_display(&provider);
                if let Some(s) = self.active_mut() {
                    if let Some(m) = s.messages.iter_mut().find(|m| m.id == id) {
                        m.status = "streaming".into();
                        m.updated_at = now_ms();
                    } else {
                        let mut m = ChatMessage::new("assistant", author, "");
                        m.id = id;
                        m.status = "streaming".into();
                        s.messages.push(m);
                    }
                }
                self.status = "Печатает…".into();
                self.dirty = true;
            }
            Event::AssistantDelta { id, delta } => {
                self.commit_pending_user();
                let provider = self.provider();
                let author = provider_display(&provider);
                if let Some(s) = self.active_mut() {
                    if let Some(m) = s.messages.iter_mut().find(|m| m.id == id) {
                        m.body.push_str(&delta);
                        m.status = "streaming".into();
                        m.updated_at = now_ms();
                    } else {
                        let mut m = ChatMessage::new("assistant", author, &delta);
                        m.id = id;
                        m.status = "streaming".into();
                        s.messages.push(m);
                    }
                }
                self.turn_assistant.push_str(&delta);
                self.status = "Печатает…".into();
                self.dirty = true;
            }
            Event::AssistantDone { id, text } => {
                if let Some(s) = self.active_mut() {
                    if let Some(m) = s.messages.iter_mut().find(|m| m.id == id) {
                        if !text.is_empty() {
                            m.body = text.clone();
                        }
                        m.status = "done".into();
                        m.updated_at = now_ms();
                    }
                }
                if !text.is_empty() {
                    self.turn_assistant = text;
                }
                self.log_normalized(
                    "assistant_message",
                    "assistant",
                    &self.turn_assistant.clone(),
                    "completed",
                    "",
                    None,
                );
                self.dirty = true;
            }
            Event::Tool {
                id,
                title,
                detail,
                status,
                evidence,
            } => {
                let status = if evidence.as_ref().map(|e| !e.success).unwrap_or(false) {
                    "failed".to_string()
                } else { status };
                self.commit_pending_user();
                if let Some(s) = self.active_mut() {
                    if let Some(m) = s.messages.iter_mut().find(|m| m.id == id) {
                        m.author = title.clone();
                        m.body = detail.clone();
                        m.status = status.clone();
                        m.updated_at = now_ms();
                    } else {
                        let mut m = ChatMessage::new("tool", &title, &detail);
                        m.id = id.clone();
                        m.status = status.clone();
                        m.meta = "tool".into();
                        s.messages.push(m);
                    }
                }
                let rec = ToolRecord {
                    call_id: id,
                    name: title,
                    status: status.clone(),
                    detail: detail.clone(),
                    evidence,
                };
                if let Some(existing) = self.turn_tools.iter_mut().find(|t| t.call_id == rec.call_id) {
                    *existing = rec.clone();
                } else {
                    self.turn_tools.push(rec.clone());
                }
                self.log_normalized(
                    if rec.name.eq_ignore_ascii_case("thought") || rec.name.eq_ignore_ascii_case("reasoning") {
                        "progress"
                    } else {
                        "tool"
                    },
                    "tool",
                    &rec.detail,
                    &rec.status,
                    "",
                    Some(rec.clone()),
                );
                self.status = "Инструмент: ".to_string() + &short_chars(&self.turn_tools.last().map(|t| t.name.clone()).unwrap_or_default(), 40);
                self.dirty = true;
            }
            Event::Notice(text) => {
                self.status = text.clone();
                if text.starts_with("разрешение")
                    || text.starts_with("сессия")
                    || text.starts_with("остановка")
                    || text.starts_with("параметры")
                {
                    self.push_system(&text, "notice");
                }
                self.dirty = true;
            }
            Event::Error(text) => {
                self.status = text.clone();
                self.push_system(&text, "error");
                self.log_normalized("error", "system", &text, "error", "", None);
                self.dirty = true;
            }
            Event::TurnStarted {
                turn_id,
                attempt_id,
            } => {
                let matches = self.current_attempt.as_deref() == Some(attempt_id.as_str())
                    || self.pending_attempt.as_deref() == Some(attempt_id.as_str());
                if !matches {
                    return;
                }
                // A new accepted attempt retires an older cause. A cause that
                // is explicitly scoped to this exact attempt stays visible.
                let same_attempt = self
                    .active_diagnostic
                    .as_ref()
                    .and_then(|active| active.event.attempt.as_deref())
                    .is_some_and(|active_attempt| active_attempt == attempt_id);
                if !same_attempt {
                    self.clear_diagnostic();
                }
                self.current_attempt = Some(attempt_id);
                self.current_turn_id = turn_id;
                self.turn_id_source = if self.provider() == "codex" {
                    "native".into()
                } else {
                    "attempt".into()
                };
                self.busy = true;
                self.stopping = false;
                self.turn_finished = false;
                self.turn_confirmed = true;
                self.commit_pending_user();
                self.status = "Ход идёт".into();
                self.suggested_page = Some(1);
                let ctx = self.pending_ctx.clone();
                if let Some(ctx) = ctx {
                    let mut event = NormalizedEvent::new("turn_started", &ctx);
                    event.turn_id = self.current_turn_id.clone();
                    event.turn_id_source = self.turn_id_source.clone();
                    event.status = "running".into();
                    self.handoff.normalized(&event);
                }
                self.dirty = true;
            }
            Event::TurnDone {
                attempt_id,
                status,
                detail,
            } => {
                let matches = self.current_attempt.as_deref() == Some(attempt_id.as_str())
                    || self.pending_attempt.as_deref() == Some(attempt_id.as_str());
                if !matches {
                    // A late outcome for an older attempt must not rewrite the
                    // current one.
                    return;
                }
                let resolved = matches!(status.as_str(), "completed" | "cancelled" | "interrupted");
                self.finish_turn(status, detail);
                if resolved {
                    // A confirmed terminal outcome resolves the current
                    // turn-stage cause; a failed turn keeps it for diagnosis.
                    self.clear_diagnostic();
                }
            }
            Event::StopPending { attempt_id } => {
                if self.current_attempt.as_deref() == Some(attempt_id.as_str()) {
                    self.stopping = true;
                    self.status = "Останавливаю…".into();
                }
            }
            Event::StopUnknown { attempt_id } => {
                if self.current_attempt.as_deref() == Some(attempt_id.as_str())
                    || self.pending_attempt.as_deref() == Some(attempt_id.as_str())
                {
                    self.stopping = false;
                    self.status = "Остановка не подтверждена; жду позднее событие".into();
                    self.push_system(
                        "Остановка не подтверждена за 10 с; ход может ещё идти",
                        "notice",
                    );
                    self.suggested_page = Some(3);
                }
            }
            Event::Permission(p) => {
                if !self.permissions.iter().any(|x| x.id == p.id) {
                    self.permissions.push_back(p.clone());
                }
                self.status = p.title.clone();
                self.suggested_page = Some(3);
                self.log_normalized(
                    "permission_request",
                    "system",
                    &p.title,
                    "waiting",
                    &p.detail,
                    None,
                );
                self.dirty = true;
            }
            Event::PermissionResolved { id } => {
                self.permissions.retain(|p| p.id != id);
                self.status = "Разрешение обработано".into();
                self.log_normalized("permission_resolved", "system", "", "done", "", None);
                self.dirty = true;
            }
            Event::Context { used, size } => {
                self.context_used = used;
                self.context_size = size;
                self.dirty = true;
            }
            Event::Disconnected(text) => {
                if self.pending_ctx.is_some() {
                    self.finish_turn("unknown".into(), text.clone());
                }
                self.connected = false;
                self.busy = false;
                self.stopping = false;
                self.pending_attempt = None;
                self.current_attempt = None;
                self.pending_text = None;
                self.pending_ctx = None;
                self.turn_confirmed = false;
                self.permissions.clear();
                self.status = text.clone();
                self.push_system(&format!("Соединение закрыто: {text}"), "error");
                self.turn_finished = true;
                self.dirty = true;
            }
        }
        self.flush_memory_notices();
    }

    fn display_pending_user(&mut self) {
        let (Some(text), Some(attempt)) = (self.pending_text.clone(), self.current_attempt.clone()) else { return };
        let id = format!("user-{attempt}");
        let author = format!("ВЫ · {}", provider_display(&self.provider()));
        if let Some(session) = self.active_mut() {
            if !session.messages.iter().any(|m| m.id == id) {
                let mut message = ChatMessage::new("you", &author, &text);
                message.id = id;
                message.status = "pending".into();
                session.messages.push(message);
            }
        }
    }

    fn pending_user_status(&mut self, status: &str) {
        let Some(attempt) = self.current_attempt.clone().or_else(|| self.pending_attempt.clone()) else { return };
        let id = format!("user-{attempt}");
        if let Some(session) = self.active_mut() {
            if let Some(message) = session.messages.iter_mut().find(|m| m.id == id) {
                message.status = status.into();
                message.updated_at = now_ms();
            }
        }
    }

    fn commit_pending_user(&mut self) {
        if !self.turn_confirmed { return; }
        self.display_pending_user();
        let Some(_text) = self.pending_text.take() else { return };
        self.pending_user_status("done");
        self.status = "Ход принят".into();
        self.dirty = true;
    }

    fn flush_memory_notices(&mut self) {
        for notice in self.handoff.take_notices() {
            self.push_system(&notice, "notice");
        }
    }

    fn push_system(&mut self, text: &str, role: &str) {
        if let Some(s) = self.active_mut() {
            s.messages.push(ChatMessage::new(role, "СИСТЕМА", text));
            s.updated_at = now_ms();
        }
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
        match self.active().and_then(|s| s.native_session_id.as_deref()) {
            Some(id) => format!("{} · {}", self.provider(), short_id(id)),
            None => format!("{} · native ещё не создана", self.provider()),
        }
    }

    fn feed_signature(&self, session: &model::Session) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        session.id.hash(&mut h);
        session.provider.hash(&mut h);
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
        for m in &self.models {
            m.id.hash(&mut h);
            m.label.hash(&mut h);
        }
        for e in &self.efforts {
            e.id.hash(&mut h);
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

    fn message_card(&self, m: &ChatMessage) -> EventExample {
        match m.role.as_str() {
            "you" => card(
                "user",
                format!("ВЫ · {}", provider_display(&self.provider())),
                m.body.clone(),
                self.provider(),
            ),
            "assistant" => {
                let body = if m.status == "streaming" {
                    format!("{}▌", m.body)
                } else {
                    m.body.clone()
                };
                card("text", provider_display(&self.provider()), body, "")
            }
            "tool" => {
                if m.author.eq_ignore_ascii_case("thought") || m.author.eq_ignore_ascii_case("reasoning") {
                    reasoning_card(
                        format!("Мысли · {}", tool_state_label(&m.status)),
                        short_chars(&m.body, 2400),
                    )
                } else {
                    tool_card(&ToolRecord {
                        call_id: m.id.clone(),
                        name: m.author.clone(),
                        status: m.status.clone(),
                        detail: m.body.clone(),
                        evidence: None,
                    })
                }
            }
            "notice" => card("notice", m.body.clone(), "", ""),
            "error" => {
                let kind = if m.body.to_ascii_lowercase().contains("quota")
                    || m.body.contains("квот")
                {
                    "quota"
                } else if m.body.to_ascii_uppercase().contains("AUTH")
                    || m.body.contains("авторизац")
                {
                    "auth"
                } else {
                    "interrupted"
                };
                card(kind, m.body.clone(), "", "")
            }
            _ => card("text", m.author.clone(), m.body.clone(), ""),
        }
    }

    fn build_feed(&self, session: &model::Session) -> (Vec<EventExample>, Vec<EventExample>, Vec<EventExample>) {
        let mut page1 = Vec::new();
        let mut page2 = Vec::new();
        let mut page3 = Vec::new();
        if session.messages.is_empty() {
            page1.push(meta_card(format!(
                "{} · новая сессия. Введите задачу или /help.",
                provider_display(&self.provider())
            )));
        }
        for m in &session.messages {
            let entry = self.message_card(m);
            if m.role == "tool" {
                page2.push(entry.clone());
            }
            page1.push(entry);
            if m.role == "error" || m.role == "notice" {
                page3.push(self.message_card(m));
            }
        }
        if let Some(p) = self.current_permission() {
            page1.push(permission_card(p));
            page3.push(permission_card(p));
        }
        if page2.is_empty() {
            page2.push(meta_card("Действий текущего хода пока нет"));
        }
        if page3.is_empty() {
            page3.push(meta_card("Границы: разрешения, ошибки и каталог"));
        }
        let models = if self.models.is_empty() {
            "Модели · каталог не получен".to_string()
        } else {
            format!(
                "Модели · {}: {}",
                self.models.len(),
                self.models
                    .iter()
                    .map(|m| {
                        let detail = short_chars(m.detail.trim(), 60);
                        format!(
                            "{} [{}]{}",
                            short_chars(&m.label, 36),
                            short_chars(&m.id, 48),
                            if detail.is_empty() {
                                String::new()
                            } else {
                                format!(" — {detail}")
                            }
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(" · ")
            )
        };
        let efforts = if self.efforts.is_empty() {
            "Усилия · не объявлены или ещё не получены".to_string()
        } else {
            format!(
                "Усилия · {}: {}",
                self.efforts.len(),
                self.efforts
                    .iter()
                    .map(|e| {
                        let detail = short_chars(e.detail.trim(), 44);
                        format!(
                            "{} [{}]{}",
                            short_chars(&e.label, 30),
                            short_chars(&e.id, 30),
                            if detail.is_empty() {
                                String::new()
                            } else {
                                format!(" — {detail}")
                            }
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(" · ")
            )
        };
        page3.push(meta_card(models));
        page3.push(meta_card(efforts));
        page3.push(meta_card(format!("Контекст · {}", self.context_text())));
        page3.push(meta_card(format!(
            "Проект · {} · {}",
            session.provider, session.model
        )));
        page3.push(meta_card(format!("native · {}", self.native_note())));
        if let Some(project) = self.state.active_project() {
            page3.push(meta_card(format!("Каталог работы · {}", project.path)));
            let mut list = Vec::new();
            for (i, s) in project.sessions.iter().enumerate() {
                let mark = if Some(s.id.as_str()) == self.state.active_session.as_deref() {
                    "→"
                } else {
                    " "
                };
                list.push(format!(
                    "{} {}. {} [{}]{}",
                    mark,
                    i + 1,
                    short_chars(&s.display_title(), 42),
                    s.provider,
                    if s.native_session_id.is_some() { " · native" } else { "" }
                ));
            }
            page3.push(meta_card(format!(
                "Сессии · {}. Переключение: /session <номер>",
                list.join(" · ")
            )));
        }
        page3.push(meta_card(
            "Команды: /help · /project <путь> · /session <n> · /new · /model <id> · /effort <id>"
                .to_string(),
        ));
        (page1, page2, page3)
    }

    fn sync(&mut self, ui: &AppWindow) {
        ui.set_available_models(ui_choices(ui.get_available_models(), self.models.iter().map(|model| ChoiceEntry {
            id: model.id.clone().into(), title: model.label.clone().into(), detail: model.detail.clone().into(),
        }).collect::<Vec<_>>()));
        ui.set_available_efforts(ui_choices(ui.get_available_efforts(), self.efforts.iter().map(|effort| ChoiceEntry {
            id: effort.id.clone().into(), title: effort.label.clone().into(), detail: effort.detail.clone().into(),
        }).collect::<Vec<_>>()));
        ui.set_available_projects(ui_choices(ui.get_available_projects(), self.state.projects.iter().map(|project| ChoiceEntry {
            id: project.path.clone().into(), title: project.name.clone().into(), detail: project.path.clone().into(),
        }).collect::<Vec<_>>()));
        let sessions = self.state.active_project().map(|project| project.sessions.iter().map(|session| ChoiceEntry {
            id: session.id.clone().into(), title: session.display_title().into(), detail: session.provider.clone().into(),
        }).collect::<Vec<_>>()).unwrap_or_default();
        // Closing a tab only hides its presentation, scoped to this exact project.
        // An explicit session selection (including /session) restores that tab.
        let project_key = self.state.active_project().map(|p| p.path.as_str()).unwrap_or("");
        let (open, closed) = session_tabs::visible_tabs(&sessions,
            &ui.get_closed_tabs().iter().collect::<Vec<_>>(), project_key,
            self.state.active_session.as_deref().unwrap_or(""));
        ui.set_closed_tabs(ui_choices(ui.get_closed_tabs(), closed));
        ui.set_open_sessions(ui_choices(ui.get_open_sessions(), open));
        ui.set_available_sessions(ui_choices(ui.get_available_sessions(), sessions));
        ui.set_selected_session(self.state.active_session.clone().unwrap_or_default().into());
        let Some(session) = self.active().cloned() else {
            return;
        };
        let provider = self.provider();
        ui.set_provider(provider.clone().into());
        ui.set_active_tab(provider_index(&provider));
        ui.set_connected(self.connected);
        ui.set_busy(self.busy);
        ui.set_stopping(self.stopping);
        let status_line = self.status_line();
        ui.set_status(status_line.clone().into());
        ui.set_note(status_line.clone().into());
        let (process_label, process_text) = self.process_surface(&session);
        ui.set_process_label(process_label.into());
        ui.set_process_text(short_chars(&process_text.split_whitespace().collect::<Vec<_>>().join(" "), 360).into());
        ui.set_permission_pending(self.current_permission().is_some());
        ui.set_can_allow_once(self.current_permission().is_some_and(|p| pick_permission_option(p, "allow-once").is_some()));
        ui.set_can_deny(self.current_permission().is_some_and(|p| pick_permission_option(p, "deny").is_some()));
        ui.set_session_title(session.display_title().into());
        ui.set_session_title_short(short_chars(&session.display_title(), 26).into());
        ui.set_status_short(short_chars(&status_line, 28).into());
        ui.set_selected_model(session.model.clone().into());
        ui.set_selected_effort(session.effort.clone().into());
        ui.set_native_note(self.native_note().into());
        if let Some(project) = self.state.active_project() {
            ui.set_project_name(project.name.clone().into());
            ui.set_project_name_short(short_chars(&project.name, 24).into());
            ui.set_project_path(short_path(&project.path, 48).into());
        }
        let context = if self.context_size > 0 {
            (self.context_used as f32 / self.context_size as f32 * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };
        ui.set_context(context);
        ui.set_context_known(self.context_size > 0);
        ui.set_models_text(
            format!(
                "модель · {}",
                if session.model.is_empty() {
                    "—".to_string()
                } else {
                    short_chars(&session.model, 18)
                }
            )
            .into(),
        );
        ui.set_efforts_text(
            format!(
                "усилие · {}",
                if session.effort.is_empty() {
                    "—".to_string()
                } else {
                    short_chars(&session.effort, 26)
                }
            )
            .into(),
        );

        if let Some(page) = self.suggested_page.take() {
            ui.set_event_page(page);
        }
        if self.force_help {
            ui.set_help_open(true);
            self.force_help = false;
        }
        ui.set_event_demo(true);
        ui.set_live(true);

        if ui.get_draft() != session.draft {
            ui.set_draft(session.draft.clone().into());
        }

        let sig = self.feed_signature(&session);
        let feed_changed = sig != self.last_feed_sig;
        if feed_changed {
            let (p1, p2, p3) = self.build_feed(&session);
            ui.set_live_page1(ModelRc::from(Rc::new(VecModel::from(p1))));
            ui.set_live_page2(ModelRc::from(Rc::new(VecModel::from(p2))));
            ui.set_live_page3(ModelRc::from(Rc::new(VecModel::from(p3))));
            self.last_feed_sig = sig;
            let weak = ui.as_weak();
            slint::Timer::single_shot(Duration::from_millis(60), move || {
                if let Some(ui) = weak.upgrade() {
                    ui.invoke_scroll_bottom();
                }
            });
        }
    }

    fn smoke_tick(&mut self) {
        if self.smoke.is_none() {
            return;
        }
        let now = Instant::now();
        let (stage, deadline, followup, stop_at, stop_after, auto_permission, permission_seen) = {
            let s = self.smoke.as_ref().unwrap();
            (
                s.stage,
                s.deadline,
                s.followup.clone(),
                s.stop_at,
                s.stop_after,
                s.auto_permission.clone(),
                s.permission_seen,
            )
        };
        if now > deadline {
            eprintln!("SMOKE TIMEOUT");
            EXIT_CODE.store(2, Ordering::SeqCst);
            self.save();
            let _ = slint::quit_event_loop();
            return;
        }
        if let Some(at) = stop_at {
            if now >= at && self.busy && !self.stopping {
                self.smoke.as_mut().unwrap().stop_at = None;
                self.stop();
            }
        }
        if !permission_seen {
            if self.current_permission().is_some() {
                if let Some(action) = auto_permission.clone() {
                    self.smoke.as_mut().unwrap().permission_seen = true;
                    self.answer_permission(action);
                }
            }
        }
        if stage == 0 && self.connected && !self.models.is_empty() && self.selection_valid && !self.busy {
            let prompt = self.smoke.as_ref().unwrap().prompt.clone();
            self.smoke.as_mut().unwrap().stage = 1;
            if stop_after.is_some() {
                self.smoke.as_mut().unwrap().stop_at = stop_after.map(|d| Instant::now() + d);
            }
            self.submit(prompt);
        } else if stage == 1 && self.turn_finished {
            let ok = self.last_turn_status == "completed";
            if let Some(followup) = followup {
                if ok {
                    self.smoke.as_mut().unwrap().stage = 2;
                    self.smoke.as_mut().unwrap().stop_at = None;
                    self.submit(followup);
                } else {
                    self.finish_smoke();
                }
            } else {
                self.finish_smoke();
            }
        } else if stage == 2 && self.turn_finished {
            self.finish_smoke();
        }
    }

    fn finish_smoke(&mut self) {
        self.smoke.as_mut().unwrap().stage = 3;
        self.print_transcript();
        self.save();
        if self.last_turn_status != "completed"
            && self.last_turn_status != "cancelled"
            && self.last_turn_status != "interrupted"
        {
            EXIT_CODE.store(2, Ordering::SeqCst);
        }
        let _ = slint::quit_event_loop();
    }

    fn print_transcript(&self) {
        println!("SMOKE TRANSCRIPT provider={}", self.provider());
        if let Some(s) = self.active() {
            println!("SESSION {}", s.id);
            println!("NATIVE {:?}", s.native_session_id);
            println!("MODEL {} EFFORT {}", s.model, s.effort);
            println!(
                "CATALOG_MODELS {}",
                self.models
                    .iter()
                    .map(|m| m.id.clone())
                    .collect::<Vec<_>>()
                    .join(" | ")
            );
            println!(
                "CATALOG_EFFORTS {}",
                self.efforts
                    .iter()
                    .map(|e| e.id.clone())
                    .collect::<Vec<_>>()
                    .join(" | ")
            );
            println!("STATUS {}", self.last_turn_status);
            println!("DETAIL {}", self.last_turn_detail);
            for m in &s.messages {
                println!("--- {} [{}] {}", m.role, m.status, m.author);
                println!("{}", m.body);
            }
            if let Some(smoke) = &self.smoke {
                println!("PERMISSION_SEEN {}", smoke.permission_seen);
            }
        }
    }
}

fn parse_arg(args: &[String], name: &str) -> Option<String> {
    let prefix = format!("{name}=");
    for (i, arg) in args.iter().enumerate() {
        if let Some(value) = arg.strip_prefix(&prefix) {
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
        if arg == name {
            return args.get(i + 1).cloned();
        }
    }
    None
}

fn parse_smoke(args: &[String]) -> Option<Smoke> {
    let idx = args.iter().position(|a| a == "--smoke")?;
    let provider = args.get(idx + 1).cloned().unwrap_or_else(|| "codex".into());
    let prompt = parse_arg(args, "--prompt").unwrap_or_else(|| {
        format!(
            "Reply with exactly {}_PROBE_OK. Do not use any tools.",
            provider.to_ascii_uppercase()
        )
    });
    let followup = parse_arg(args, "--followup");
    let stop_after = parse_arg(args, "--stop-after-ms")
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_millis);
    let auto_permission = parse_arg(args, "--auto-permission").or_else(|| {
        args.iter()
            .any(|a| a == "--auto-permission-first")
            .then(|| "allow-once".to_string())
    });
    let timeout = parse_arg(args, "--timeout-ms")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(240_000);
    Some(Smoke {
        provider,
        prompt,
        followup,
        model: parse_arg(args, "--model"),
        effort: parse_arg(args, "--effort"),
        stage: 0,
        deadline: Instant::now() + Duration::from_millis(timeout),
        stop_after,
        stop_at: None,
        auto_permission,
        permission_seen: false,
    })
}

fn main() -> Result<(), slint::PlatformError> {
    let args: Vec<String> = std::env::args().collect();
    let smoke = parse_smoke(&args);
    let explicit_home = parse_arg(&args, "--home").map(PathBuf::from);
    let mut home = explicit_home.clone().unwrap_or_else(model::default_home);
    let mut smoke_cwd = parse_arg(&args, "--cwd");
    if let Some(smoke) = &smoke {
        if explicit_home.is_none() && std::env::var_os("FRACTAL_WINDOW_HOME").is_none() {
            home = home.join(format!("smoke-{}-{}", smoke.provider, now_ms()));
        }
        let cwd = parse_arg(&args, "--cwd").unwrap_or_else(|| {
            home.join("projects")
                .join(format!("{}-smoke", smoke.provider))
                .to_string_lossy()
                .to_string()
        });
        let _ = std::fs::create_dir_all(&cwd);
        smoke_cwd = Some(cwd);
    }
    let _home_lease = match store::claim_home(&home) {
        Ok(lease) => lease,
        Err(error) => {
            eprintln!("Cannot open window data home: {error}");
            if matches!(error.raw_os_error(), Some(32 | 33)) { return Ok(()); }
            std::process::exit(2);
        }
    };

    let ui = AppWindow::new()?;
    if !args.iter().any(|a| a == "--no-maximize") {
        ui.window().set_maximized(true);
    }
    ui.set_motion(!args.iter().any(|a| a == "--still"));
    if args.iter().any(|a| a == "--dark") {
        ui.set_dark(true);
        ui.global::<Palette>().set_phase(1.0);
    }
    let (mut bridge, events) = Ui::new(home.clone(), smoke, smoke_cwd);
    bridge.sync(&ui);
    if let Some(page) = parse_arg(&args, "--page").and_then(|v| v.parse::<i32>().ok()) {
        ui.set_event_page(page.clamp(1, 3));
    }

    let state = Rc::new(RefCell::new(bridge));
    let events = Rc::new(RefCell::new(events));

    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_model_picked(move |id| { if let Some(ui) = weak.upgrade() {
            state.borrow_mut().model_picked(id.to_string()); state.borrow_mut().sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_effort_picked(move |id| { if let Some(ui) = weak.upgrade() {
            state.borrow_mut().effort_picked(id.to_string()); state.borrow_mut().sync(&ui);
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
                let Some(project) = st.state.active_project() else { return; };
                session_tabs::plan_close(&ui.get_open_sessions().iter().collect::<Vec<_>>(),
                    &ui.get_closed_tabs().iter().collect::<Vec<_>>(), &project.path,
                    st.state.active_session.as_deref().unwrap_or(""), id.as_str(),
                    st.busy, st.current_permission().is_some())
            };
            let Some(plan) = plan else { return; };
            ui.set_closed_tabs(ModelRc::new(VecModel::from(plan.closed)));
            match plan.action {
                session_tabs::CloseAction::Select(next) => ui.invoke_session_picked(next.into()),
                session_tabs::CloseAction::New => ui.invoke_new_session(),
                session_tabs::CloseAction::Hide => state.borrow_mut().sync(&ui),
            }
        }});
    }

    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_submit(move |text| {
            if let Some(ui) = weak.upgrade() {
                state.borrow_mut().submit(text.to_string());
                state.borrow_mut().sync(&ui);
            }
        });
    }
    {
        let state = state.clone();
        ui.on_draft_changed(move |text| {
            state.borrow_mut().draft_changed(text.to_string());
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_stop(move || {
            if let Some(ui) = weak.upgrade() {
                state.borrow_mut().stop();
                state.borrow_mut().sync(&ui);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_provider_picked(move |provider| {
            if let Some(ui) = weak.upgrade() {
                state.borrow_mut().switch_provider(provider.to_string());
                state.borrow_mut().sync(&ui);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_new_session(move || {
            if let Some(ui) = weak.upgrade() {
                state.borrow_mut().new_session();
                state.borrow_mut().sync(&ui);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_model_cycle(move || {
            if let Some(ui) = weak.upgrade() {
                state.borrow_mut().cycle_model();
                state.borrow_mut().sync(&ui);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_effort_cycle(move || {
            if let Some(ui) = weak.upgrade() {
                state.borrow_mut().cycle_effort();
                state.borrow_mut().sync(&ui);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_compact(move || {
            if let Some(ui) = weak.upgrade() {
                state.borrow_mut().status = "Ручное сжатие в этом прототипе не подключено; контекст не изменён".into();
                state.borrow_mut().sync(&ui);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_clear_chat(move || {
            if let Some(ui) = weak.upgrade() {
                state.borrow_mut().status = "История сохранена; для чистого разговора используйте /new".into();
                state.borrow_mut().sync(&ui);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state = state.clone();
        ui.on_demo_action(move |action| {
            if let Some(ui) = weak.upgrade() {
                let action = action.to_string();
                match action.as_str() {
                    "allow-once" | "deny" => state.borrow_mut().answer_permission(action),
                    "page-3" => {
                        state.borrow_mut().suggested_page = Some(3);
                    }
                    "retry" => {
                        let mut st = state.borrow_mut();
                        if st.active().map(|s| s.draft.trim().is_empty()).unwrap_or(false) {
                            if let Some(last) = st
                                .active()
                                .and_then(|s| s.messages.iter().rev().find(|m| m.role == "you"))
                                .map(|m| m.body.clone())
                            {
                                if let Some(active) = st.active_mut() {
                                    active.draft = last;
                                }
                            }
                        }
                        st.status = "Повтор — вручную: проверьте ввод и нажмите ↑".into();
                    }
                    _ => {
                        state.borrow_mut().status = format!("Событие без действия: {action}");
                    }
                }
                state.borrow_mut().sync(&ui);
            }
        });
    }
    let state_for_close = state.clone();
    let ui_handle = ui.as_weak();
    ui.on_window_action(move |action| match action {
        0 => {
            if let Some(ui) = ui_handle.upgrade() {
                ui.window().set_minimized(true);
            }
        }
        1 => {
            if let Some(ui) = ui_handle.upgrade() {
                ui.window().set_maximized(!ui.window().is_maximized());
            }
        }
        _ => {
            state_for_close.borrow_mut().save();
            if let Some(ui) = ui_handle.upgrade() {
                let _ = ui.hide();
            }
            let _ = slint::quit_event_loop();
        }
    });

    let mascot_timer = slint::Timer::default();
    let mut mascot_clock = mascot::FrameClock::new(ui.get_mascot_light_frames().row_count(), 16);
    let mut mascot_last = Instant::now();
    let weak_mascot = ui.as_weak();
    mascot_timer.start(slint::TimerMode::Repeated, Duration::from_micros(62_500), move || {
        if let Some(ui) = weak_mascot.upgrade() {
            let now = Instant::now();
            let dt = now - mascot_last;
            mascot_last = now;
            let index = mascot_clock.advance(dt, ui.get_motion() && !ui.window().is_minimized()) as i32;
            if ui.get_mascot_frame() != index {
                ui.set_mascot_frame(index);
            }
        }
    });

    let ambient = slint::Timer::default();
    let weak_ambient = ui.as_weak();
    let mut theme = Tween::new(if ui.get_dark() { 1.0 } else { 0.0 }, 0.5);
    let mut previous_dark = ui.get_dark();
    let mut elapsed = 0.0f32;
    let mut last = Instant::now();
    let mut previous_pair = usize::MAX;
    let tiles = ui.get_grain_tiles();
    ambient.start(slint::TimerMode::Repeated, Duration::from_millis(40), move || {
        if let Some(ui) = weak_ambient.upgrade() {
            let now = Instant::now();
            let dt = (now - last).as_secs_f32().min(0.1);
            last = now;
            if ui.get_dark() != previous_dark {
                previous_dark = ui.get_dark();
                theme.to(if previous_dark { 1.0 } else { 0.0 });
            }
            ui.global::<Palette>().set_phase(theme.value());
            if ui.get_motion() && !ui.window().is_minimized() {
                elapsed += dt;
                ui.set_drift(elapsed * 2.8);
                let duration = ui.get_grain_seconds().max(1.6);
                let cycle = elapsed / duration;
                let pair = cycle.floor() as usize % 4;
                if pair != previous_pair {
                    ui.set_grain_a(tiles.row_data(pair).unwrap());
                    ui.set_grain_b(tiles.row_data((pair + 1) % 4).unwrap());
                    previous_pair = pair;
                }
                let local = cycle.fract() * duration;
                ui.set_grain_mix(smooth((local - (duration - 1.2)) / 1.2));
            }
        }
    });

    let event_timer = slint::Timer::default();
    let weak_events = ui.as_weak();
    let state_events = state.clone();
    event_timer.start(slint::TimerMode::Repeated, Duration::from_millis(50), move || {
        let mut batch = Vec::new();
        {
            let rx = events.borrow();
            while let Ok(ev) = rx.try_recv() {
                batch.push(ev);
            }
        }
        if let Some(ui) = weak_events.upgrade() {
            let mut st = state_events.borrow_mut();
            let mut had = !batch.is_empty();
            for ev in batch {
                st.apply_event(ev);
            }
            if st.accepting_events {
                let diag = st.backend.poll_diagnostics();
                had |= st.apply_diagnostic_batch(diag);
            }
            had |= st.refresh_snapshot_note();
            if had {
                st.sync(&ui);
            }
            st.smoke_tick();
            if had {
                st.sync(&ui);
            }
        }
    });

    let save_timer = slint::Timer::default();
    let weak_save = ui.as_weak();
    let state_save = state.clone();
    save_timer.start(slint::TimerMode::Repeated, Duration::from_millis(1000), move || {
        if let Some(ui) = weak_save.upgrade() {
            let mut st = state_save.borrow_mut();
            if st.dirty {
                st.save();
            }
            st.smoke_tick();
            st.sync(&ui);
        }
    });

    if let Some(ms) = parse_arg(&args, "--exit-after").and_then(|v| v.parse::<u64>().ok()) {
        let state_exit = state.clone();
        slint::Timer::single_shot(Duration::from_millis(ms), move || {
            state_exit.borrow_mut().save();
            let _ = slint::quit_event_loop();
        });
    }

    if let Some(spec) = args.iter().find_map(|a| a.strip_prefix("--snapshot-rgba=")) {
        let spec = spec.to_string();
        let delay = parse_arg(&args, "--snapshot-after-ms")
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(900);
        let weak = ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(delay), move || {
            if let Some(ui) = weak.upgrade() {
                if let Ok(pixels) = ui.window().take_snapshot() {
                    let path = PathBuf::from(&spec);
                    let _ = std::fs::write(&path, pixels.as_bytes());
                    let _ = std::fs::write(
                        path.with_extension("json"),
                        format!(
                            "{{\"width\":{},\"height\":{}}}",
                            pixels.width(),
                            pixels.height()
                        ),
                    );
                    eprintln!("SNAPSHOT {} {}x{}", spec, pixels.width(), pixels.height());
                }
                ui.window().request_redraw();
            }
        });
    }

    let ui_self_test_timer = slint::Timer::default();
    if args.iter().any(|a| a == "--ui-self-test") {
        let weak = ui.as_weak();
        let state_test = state.clone();
        let started = Instant::now();
        ui_self_test_timer.start(slint::TimerMode::Repeated, Duration::from_millis(250), move || {
            if let Some(ui) = weak.upgrade() {
                let ready = {
                    let state = state_test.borrow();
                    state.connected && !state.models.is_empty() && state.selection_valid
                };
                if !ready {
                    assert!(started.elapsed() < Duration::from_secs(30), "UI native catalog was not ready");
                    return;
                }
                let size = ui.window().size();
                assert!(size.width >= 1100 && size.height >= 740);
                let draft = "первая строка\nвторая строка";
                ui.set_draft(draft.into());
                assert_eq!(ui.get_draft().as_str(), draft);
                state_test
                    .borrow_mut()
                    .draft_changed(draft.to_string());
                state_test.borrow_mut().save();
                assert!(ui.get_live_page1().row_count() > 0);
                assert!(ui.get_available_models().row_count() > 0);
                assert!(ui.get_available_sessions().row_count() > 0);
                assert!(ui.get_mascot_frame() >= 0);
                let model_before = state_test
                    .borrow()
                    .active()
                    .map(|s| s.model.clone())
                    .unwrap_or_default();
                let effort_before = state_test
                    .borrow()
                    .active()
                    .map(|s| s.effort.clone())
                    .unwrap_or_default();
                let has_models = !state_test.borrow().models.is_empty();
                let has_efforts = !state_test.borrow().efforts.is_empty();
                if has_models {
                    ui.invoke_model_cycle();
                }
                if has_efforts {
                    ui.invoke_effort_cycle();
                }
                ui.invoke_model_picked(ui.get_selected_model());
                if has_efforts { ui.invoke_effort_picked(ui.get_selected_effort()); }
                assert!(state_test.borrow().selection_valid);
                println!(
                    "UI_SELF_TEST OK {}x{} feed={}x{} draft_lines=2 provider={} model={}->{} effort={}->{}",
                    size.width,
                    size.height,
                    ui.get_demo_feed_width(),
                    ui.get_demo_feed_height(),
                    ui.get_provider(),
                    short_chars(&model_before, 36),
                    short_chars(ui.get_selected_model().as_str(), 36),
                    short_chars(&effort_before, 20),
                    short_chars(ui.get_selected_effort().as_str(), 20)
                );
                state_test.borrow_mut().save();
                let _ = slint::quit_event_loop();
            }
        });
    }

    if args.iter().any(|a| a == "--provider-switch-test") {
        let weak = ui.as_weak();
        let state_switch = state.clone();
        slint::Timer::single_shot(Duration::from_millis(1000), move || {
            if let Some(ui) = weak.upgrade() {
                state_switch
                    .borrow_mut()
                    .draft_changed("switch-draft".into());
                ui.set_draft("switch-draft".into());
                println!("SWITCH starting provider={}", ui.get_provider());
            }
        });
        for (ms, provider) in [
            (5000u64, "grok"),
            (11000, "dsh"),
            (17000, "codex"),
        ] {
            let weak = ui.as_weak();
            let state_switch = state.clone();
            let provider = provider.to_string();
            slint::Timer::single_shot(Duration::from_millis(ms), move || {
                if let Some(ui) = weak.upgrade() {
                    ui.invoke_provider_picked(provider.clone().into());
                    state_switch.borrow_mut().sync(&ui);
                    let st = state_switch.borrow();
                    println!(
                        "SWITCH {} provider={} connected={} models={} draft={:?}",
                        provider,
                        st.provider(),
                        st.connected,
                        st.models.len(),
                        st.active().map(|s| s.draft.clone()).unwrap_or_default()
                    );
                }
            });
        }
        let weak = ui.as_weak();
        let state_switch = state.clone();
        slint::Timer::single_shot(Duration::from_millis(22000), move || {
            if let Some(ui) = weak.upgrade() {
                let st = state_switch.borrow();
                let draft = st.active().map(|s| s.draft.clone()).unwrap_or_default();
                println!(
                    "SWITCH_FINAL provider={} connected={} models={} draft={:?}",
                    st.provider(),
                    st.connected,
                    st.models.len(),
                    draft
                );
                assert_eq!(st.provider(), "codex");
                assert_eq!(draft, "switch-draft");
                drop(st);
                state_switch.borrow_mut().save();
                let _ = ui.hide();
                let _ = slint::quit_event_loop();
            }
        });
    }

    ui.run()?;
    if state.borrow().pending_ctx.is_some() {
        state.borrow_mut().finish_turn("unknown".into(), "Окно закрыто до подтверждённого завершения".into());
    }
    state.borrow_mut().backend.shutdown();
    state.borrow_mut().save();
    let code = EXIT_CODE.load(Ordering::SeqCst);
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

struct Tween {
    start: f32,
    end: f32,
    began: Instant,
    seconds: f32,
}

impl Tween {
    fn new(v: f32, seconds: f32) -> Self {
        Self {
            start: v,
            end: v,
            began: Instant::now(),
            seconds,
        }
    }
    fn value(&self) -> f32 {
        self.start
            + (self.end - self.start)
                * smooth(self.began.elapsed().as_secs_f32() / self.seconds.max(0.001))
    }
    fn to(&mut self, v: f32) {
        self.start = self.value();
        self.end = v;
        self.began = Instant::now();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use backend::PermissionOption;

    fn permission(ids: &[(&str, &str)]) -> PermissionRequest {
        PermissionRequest {
            id: "p1".into(),
            title: "Разрешение".into(),
            detail: "детали".into(),
            options: ids
                .iter()
                .map(|(id, label)| PermissionOption {
                    id: (*id).into(),
                    label: (*label).into(),
                    kind: String::new(),
                })
                .collect(),
        }
    }

    #[test]
    fn permission_buttons_map_to_real_codex_choices() {
        let p = permission(&[
            ("accept", "Разрешить"),
            ("acceptForSession", "Разрешить на сессию"),
            ("decline", "Отклонить"),
            ("cancel", "Остановить ход"),
        ]);
        assert_eq!(pick_permission_option(&p, "allow-once").as_deref(), Some("accept"));
        assert_eq!(pick_permission_option(&p, "deny").as_deref(), Some("decline"));
        assert_eq!(pick_permission_option(&p, "decline").as_deref(), Some("decline"));
    }

    #[test]
    fn permission_buttons_map_to_real_acp_choices() {
        let p = permission(&[("allow-once", "Allow once"), ("reject-once", "Reject")]);
        assert_eq!(
            pick_permission_option(&p, "allow-once").as_deref(),
            Some("allow-once")
        );
        assert_eq!(
            pick_permission_option(&p, "deny").as_deref(),
            Some("reject-once")
        );
    }

    #[test]
    fn short_strings_are_unicode_safe() {
        assert_eq!(short_chars("Привет", 4), "При…");
        assert_eq!(short_chars("ok", 4), "ok");
        assert!(short_path(r"C:\Users\admin\fractal\dev\window-prototype", 20).contains('…'));
    }
}
