#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]

#[path = "../ui/session-tabs.rs"]
mod session_tabs;
#[cfg(test)]
mod ux_tests;

use fractal_execution::backend::{PermissionOption, PermissionRequest};
use fractal_execution::client::ensure_host;
use fractal_execution::viewer::Viewer;
use fractal_execution::model::{
    new_id, now_ms, AppState, ChatMessage, ModelChoice, WorkRecord,
};
use fractal_execution::protocol::{
    CommandEnvelope, PermissionView, Snapshot,
    OP_CHAT_CONFIG, OP_CHAT_PERMISSION, OP_CHAT_SEND, OP_CHAT_STOP, OP_PROJECT_ENSURE,
    OP_SESSION_CREATE, OP_SESSION_SELECT, OP_WORK_REVOKE, OP_WORK_START, PROTOCOL,
};
use serde_json::Value;
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::{Duration, Instant};

slint::include_modules!();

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
fn tool_card(tool: &fractal_execution::handoff::ToolRecord) -> EventExample {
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
    let choices = p.options.iter().map(|o| o.label.clone()).collect::<Vec<_>>().join(" · ");
    let detail = if choices.is_empty() { p.detail.clone() } else { format!("{}\nCLI предлагает: {}", p.detail, choices) };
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
    if id.chars().count() <= 12 { id.to_string() } else { id.chars().take(12).collect::<String>() + "…" }
}
fn provider_index(provider: &str) -> i32 {
    match provider { "grok" => 1, "dsh" => 2, _ => 0 }
}
fn provider_display(provider: &str) -> &'static str {
    match provider { "grok" => "GROK", "dsh" => "DSH", _ => "CODEX" }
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
fn ui_choices(current: ModelRc<ChoiceEntry>, entries: Vec<ChoiceEntry>) -> ModelRc<ChoiceEntry> {
    if current.iter().eq(entries.iter().cloned()) { current } else { ModelRc::new(VecModel::from(entries)) }
}

struct Smoke {
    stage: u8,
    deadline: Instant,
}

struct Ui {
    home: PathBuf,
    client: Viewer,
    snapshot: Snapshot,
    state: AppState,
    models: Vec<ModelChoice>,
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
    last_session: Option<String>,
    draft_dirty: bool,
    local_drafts: HashMap<String, String>,
    pending: HashMap<String, Option<(String, String)>>,
    pending_inputs: HashSet<String>,
    draft_save_at: Instant,
    last_snapshot_req: Instant,
    last_feed_sig: u64,
    suggested_page: Option<i32>,
    force_help: bool,
    smoke: Option<Smoke>,
}

#[derive(Clone, Debug)]
struct ChoiceEntryModel {
    id: String,
    label: String,
    detail: String,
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
        Self {
            home,
            client,
            snapshot,
            state,
            models: Vec::new(),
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
            last_session: None,
            draft_dirty: false,
            local_drafts: HashMap::new(),
            pending: HashMap::new(),
            pending_inputs: HashSet::new(),
            draft_save_at: Instant::now(),
            last_snapshot_req: Instant::now(),
            last_feed_sig: 0,
            suggested_page: None,
            force_help: false,
            smoke,
        }
    }

    fn active(&self) -> Option<&fractal_execution::Session> {
        self.state.active_session()
    }
    fn active_mut(&mut self) -> Option<&mut fractal_execution::Session> {
        self.state.active_session_mut()
    }
    fn provider(&self) -> String {
        self.active().map(|s| s.provider.clone()).unwrap_or_else(|| "codex".into())
    }
    fn active_id(&self) -> Option<String> {
        self.state.active_session.clone()
    }

    fn apply_snapshot(&mut self, mut snapshot: Snapshot) -> bool {
        if snapshot.host_epoch != self.snapshot.host_epoch {
            self.status = "Host epoch сменился; viewer reattach без native replay".into();
            self.connected = false;
            return false;
        }
        if snapshot.seq < self.snapshot.seq {
            return false;
        }
        let previous_session = self.last_session.clone();
        for (id, draft) in &self.local_drafts {
            if let Some(session) = snapshot.state.session_mut(id) { session.draft = draft.clone(); }
        }
        self.snapshot = snapshot;
        self.state = self.snapshot.state.clone();
        let active = self.active_id();
        self.models = active
            .as_ref()
            .and_then(|id| self.snapshot.catalogs.get(id))
            .map(|c| c.models.clone())
            .unwrap_or_default();
        self.efforts = active
            .as_ref()
            .and_then(|id| self.snapshot.catalogs.get(id))
            .map(|c| c.efforts.iter().map(|e| ChoiceEntryModel {
                id: e.id.clone(), label: e.label.clone(), detail: e.detail.clone(),
            }).collect())
            .unwrap_or_default();
        let ctx = active.as_ref().and_then(|id| self.snapshot.contexts.get(id)).cloned().unwrap_or_default();
        self.context_used = ctx.used;
        self.context_size = ctx.size;
        self.connected = active.as_ref().map(|id| self.snapshot.connected_sessions.contains(id)).unwrap_or(false);
        self.busy = self.active().map(|s| s.in_flight.is_some()).unwrap_or(false) || !self.pending_inputs.is_empty();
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
            self.draft_dirty = !self.local_drafts.is_empty();
        }
        self.status = self.snapshot.status_line.clone();
        true
    }

    fn command(&mut self, op: &str, target: Value, mut payload: Value) -> Result<(), String> {
        let source = target.get("session_id").and_then(Value::as_str)
            .or_else(|| payload.get("from_session").and_then(Value::as_str))
            .or(self.state.active_session.as_deref())
            .and_then(|id| self.state.session(id).map(|s| (s.id.clone(), s.draft.clone())));
        if let Some((id, draft)) = &source {
            if draft.starts_with('/') {
                if !payload.is_object() { payload = serde_json::json!({}); }
                payload["source_session_id"] = serde_json::json!(id);
                payload["source_draft"] = serde_json::json!(draft);
            }
        }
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
        if matches!(op, OP_CHAT_SEND | OP_WORK_START) { self.pending_inputs.insert(id.clone()); self.busy = true; }
        self.pending.insert(id, source);
        Ok(())
    }

    fn poll_host(&mut self) -> bool {
        let mut changed = false;
        for event in self.client.replies() {
            self.pending_inputs.remove(&event.command.request_id);
            let source = self.pending.remove(&event.command.request_id).flatten();
            match event.result {
                Ok(reply) => {
                    let accepted = reply.receipt.outcome == "accepted";
                    if accepted {
                        if let Some((id, original)) = source {
                            if matches!(event.command.op.as_str(), OP_CHAT_SEND | OP_WORK_START) || original.starts_with('/') {
                                if self.local_drafts.get(&id).is_some_and(|draft| draft == &original) {
                                    self.local_drafts.remove(&id);
                                }
                            } else if event.command.op == fractal_execution::protocol::OP_DRAFT_SET {
                                let saved = event.command.payload.get("text").and_then(Value::as_str).unwrap_or("");
                                if self.local_drafts.get(&id).is_some_and(|draft| draft == saved) { self.local_drafts.remove(&id); }
                            }
                        }
                    }
                    if let Some(snapshot) = reply.snapshot { self.apply_snapshot(snapshot); }
                    self.status = if accepted { reply.receipt.message } else {
                        format!("{}: {}; ввод сохранён", reply.receipt.code, reply.receipt.message)
                    };
                }
                Err(error) => { self.status = format!("IPC исход неизвестен; автоматического повтора нет: {}", short_chars(&error, 260)); }
            }
            changed = true;
        }
        if let Some(snapshot) = self.client.snapshot() {
            changed |= self.apply_snapshot(snapshot);
        }
        if self.snapshot.history_truncated {
            self.status = "Показана часть истории; длинные сообщения отмечены как фрагменты.".into();
        }
        if self.draft_dirty && self.draft_save_at.elapsed() >= Duration::from_millis(450) {
            self.draft_save_at = Instant::now();
            if let Some(id) = self.active_id() {
                let text = self.active().map(|s| s.draft.clone()).unwrap_or_default();
                let req = CommandEnvelope {
                    protocol: PROTOCOL,
                    kind: "command".into(),
                    request_id: new_id("draft"),
                    op: fractal_execution::protocol::OP_DRAFT_SET.into(),
                    target: serde_json::json!({"session_id": id}),
                    payload: serde_json::json!({"text": text}),
                    expected_seq: None,
                    expected_epoch: Some(self.client.host_epoch),
                };
                if self.client.send(req.clone()).is_ok() {
                    self.pending.insert(req.request_id, Some((id, text)));
                    self.draft_dirty = false;
                }
            }
        }
        if self.client.is_closed() {
            self.connected = false;
            self.status = "Host endpoint закрыт; viewer больше не attached. Перезапустите окно для reattach.".into();
            changed = true;
        }
        changed
    }

    fn draft_changed(&mut self, text: String) {
        if let Some(session) = self.active_mut() {
            if session.draft != text {
                session.draft = text;
                session.updated_at = now_ms();
                let id = session.id.clone();
                let text = session.draft.clone();
                self.local_drafts.insert(id, text);
                self.draft_dirty = true;
                self.draft_save_at = Instant::now();
            }
        }
    }

    fn clear_local_draft(&mut self) {
        self.draft_changed(String::new());
    }

    fn submit(&mut self, text: String) {
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        if text.starts_with("/work ") || text == "/work" {
            self.work_command(&text);
            return;
        }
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
        if text.starts_with('/') {
            self.slash(&text);
            return;
        }
        if text.chars().count() > MAX_PROMPT_CHARS {
            self.status = "Слишком длинный ввод; текст сохранён".into();
            return;
        }
        if self.busy {
            self.status = "Ход/work уже идёт; ввод сохранён".into();
            return;
        }
        let Some(session) = self.active().cloned() else {
            self.status = "Нет активной сессии".into();
            return;
        };
        if session.is_work() {
            self.status = "Coordinated session не принимает обычный второй input".into();
            return;
        }
        match self.command(
            OP_CHAT_SEND,
            serde_json::json!({"session_id": session.id}),
            serde_json::json!({"text": text, "model": session.model, "effort": session.effort}),
        ) {
            Ok(_) => {
                self.status = "Ожидаю подтверждение host; ввод сохранён".into();
                self.suggested_page = Some(1);
            }
            Err(e) => {
                eprintln!("fractal-window submit: {e}");
                self.status = format!("Ввод не принят: {}", short_chars(&e, 300));
            }
        }
    }

    fn work_command(&mut self, text: &str) {
        let goal = text.trim_start_matches("/work").trim().to_string();
        if goal.is_empty() {
            self.status = "Использование: /work <general task>".into();
            return;
        }
        if goal.len() > 16 * 1024 {
            self.status = "Work goal больше 16 KiB; ввод сохранён".into();
            return;
        }
        let Some(session) = self.active().cloned() else {
            self.status = "Нет выбранной сессии".into();
            return;
        };
        if session.provider != "codex" {
            self.status = "/work доступен только для selected Codex; скрытый primary не запускается".into();
            return;
        }
        if self.state.live_work().is_some() {
            self.status = "Уже есть незавершённая coordinated work".into();
            return;
        }
        if !self.pending_inputs.is_empty() {
            self.status = "Ожидаю исход предыдущего ввода; новый work input сохранён".into();
            return;
        }
        let payload = serde_json::json!({
            "project_id": self.state.project_of_session(&session.id).map(|p| p.id.clone()),
            "goal": goal,
            "criteria": "",
            "model": session.model,
            "effort": session.effort,
            "from_session": session.id,
        });
        match self.command(OP_WORK_START, Value::Null, payload) {
            Ok(_) => {
                self.status = "Ожидаю выдачу новой work в mode codex-dsh-private-v1; ввод сохранён".into();
                self.suggested_page = Some(1);
            }
            Err(e) => {
                eprintln!("fractal-window /work: {e}");
                self.status = format!("/work не принят: {}", short_chars(&e, 300));
            }
        }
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
            "/help" | "/?" => { self.force_help = true; self.clear_local_draft(); self.status = "Справка открыта".into(); }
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
                    self.status = "Использование: /provider codex|grok|dsh".into();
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
                    self.set_config(model, self.active().map(|s| s.effort.clone()).unwrap_or_default());
                } else {
                    self.status = "Модель не найдена в реальном каталоге".into();
                }
            }
            "/effort" => {
                if rest.is_empty() {
                    self.suggested_page = Some(3);
                } else if self.efforts.iter().any(|e| e.id == rest) {
                    let model = self.active().map(|s| s.model.clone()).unwrap_or_default();
                    self.set_config(model, rest);
                } else {
                    self.status = "Усилие не найдено в реальном каталоге".into();
                }
            }
            "/stop" => self.stop(),
            "/compact" => self.status = "Ручное сжатие не подключено; контекст не изменён".into(),
            _ => self.status = format!("Неизвестная команда {command}; ввод сохранён"),
        }
    }

    fn new_session(&mut self) {
        if self.busy {
            self.status = "Сначала завершите/остановите ход; ввод сохранён".into();
            return;
        }
        match self.command(OP_SESSION_CREATE, Value::Null, serde_json::json!({"provider": self.provider(), "project_id": self.state.active_project})) {
            Ok(_) => self.status = "Новая logical session создана".into(),
            Err(e) => { eprintln!("fractal-window new session: {e}"); self.status = short_chars(&e, 300); }
        }
    }

    fn select_session(&mut self, id: &str) {
        match self.command(OP_SESSION_SELECT, serde_json::json!({"session_id": id}), Value::Null) {
            Ok(_) => self.status = "Сессия выбрана; native owner не перезапускается".into(),
            Err(e) => { eprintln!("fractal-window select session: {e}"); self.status = short_chars(&e, 300); }
        }
    }

    fn switch_provider(&mut self, provider: String) {
        if !["codex", "grok", "dsh"].contains(&provider.as_str()) {
            self.status = "Неизвестный CLI".into();
            return;
        }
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
        match self.command(OP_PROJECT_ENSURE, Value::Null, serde_json::json!({"path": p.display().to_string()})) {
            Ok(_) => self.status = "Проект открыт; host authority не переизбран".into(),
            Err(e) => { eprintln!("fractal-window project: {e}"); self.status = short_chars(&e, 300); }
        }
    }

    fn set_config(&mut self, model: String, effort: String) {
        let Some(session) = self.active().cloned() else { return };
        match self.command(
            OP_CHAT_CONFIG,
            serde_json::json!({"session_id": session.id}),
            serde_json::json!({"model": model, "effort": effort}),
        ) {
            Ok(_) => self.status = "Следующий ход: параметры приняты реальным каталогом".into(),
            Err(e) => { eprintln!("fractal-window config: {e}"); self.status = short_chars(&e, 300); }
        }
    }

    fn stop(&mut self) {
        let Some(session) = self.active().cloned() else { return };
        if session.is_work() {
            match self.command(OP_CHAT_STOP, serde_json::json!({"session_id": session.id}), Value::Null) {
                Ok(_) => self.status = "Stop coordinated native attempt запрошен; revoke отдельно".into(),
                Err(e) => self.status = short_chars(&e, 300),
            }
            return;
        }
        let Some(attempt) = session.in_flight.clone() else {
            self.status = "Нет активного хода".into();
            return;
        };
        self.stopping = true;
        match self.command(OP_CHAT_STOP, serde_json::json!({"session_id": session.id}), serde_json::json!({"attempt_id": attempt})) {
            Ok(_) => self.status = "Останавливаю точный native attempt…".into(),
            Err(e) => { self.stopping = false; self.status = short_chars(&e, 300); }
        }
    }

    fn answer_permission(&mut self, action: String) {
        let Some(p) = self.current_permission().cloned() else {
            self.status = "Нет активного запроса разрешения".into();
            return;
        };
        let Some(option) = pick_permission_option(&p, &action) else {
            self.status = "У CLI нет подходящего варианта разрешения".into();
            return;
        };
        let session = self.active_id().unwrap_or_default();
        let epoch = self.permissions.first().map(|p| p.connection_epoch).unwrap_or(0);
        let payload = serde_json::json!({"session_id": session, "connection_epoch": epoch, "permission_id": p.id, "option": option});
        match self.command(OP_CHAT_PERMISSION, Value::Null, payload) {
            Ok(_) => self.status = "Ответ на exact native permission отправлен".into(),
            Err(e) => { eprintln!("fractal-window permission: {e}"); self.status = short_chars(&e, 300); }
        }
    }

    fn current_permission(&self) -> Option<&PermissionRequest> {
        self.permissions.first().map(|p| &p.request)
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
        if let Some(work) = self.active().and_then(|session| session.work_id.as_deref()).and_then(|id| self.state.work(id)) {
            return if work.native_thread_id.is_empty() {
                "Codex read-only · native binding ещё не получен".into()
            } else {
                format!("Codex read-only · {}", short_id(&work.native_thread_id))
            };
        }
        match self.active().and_then(|s| s.native_session_id.as_deref()) {
            Some(id) => format!("{} · {}", self.provider(), short_id(id)),
            None => format!("{} · native ещё не создана", self.provider()),
        }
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

    fn message_card(&self, m: &ChatMessage) -> EventExample {
        match m.role.as_str() {
            "you" => card("user", format!("ВЫ · {}", provider_display(&self.provider())), m.body.clone(), self.provider()),
            "assistant" => {
                let body = if m.status == "streaming" { format!("{}▌", m.body) } else { m.body.clone() };
                card("text", provider_display(&self.provider()), body, "")
            }
            "tool" => {
                if m.author.eq_ignore_ascii_case("thought") || m.author.eq_ignore_ascii_case("reasoning") {
                    reasoning_card(format!("Мысли · {}", tool_state_label(&m.status)), short_chars(&m.body, 2400))
                } else {
                    tool_card(&fractal_execution::handoff::ToolRecord {
                        call_id: m.id.clone(), name: m.author.clone(), status: m.status.clone(),
                        detail: m.body.clone(), evidence: None,
                    })
                }
            }
            "notice" => card("notice", m.body.clone(), "", ""),
            "error" => {
                let lower = m.body.to_ascii_lowercase();
                let kind = if lower.contains("quota") || m.body.contains("квот") { "quota" }
                    else if lower.contains("auth") || m.body.contains("авторизац") { "auth" }
                    else { "interrupted" };
                card(kind, m.body.clone(), "", "")
            }
            _ => card("text", m.author.clone(), m.body.clone(), ""),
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
        if session.messages.is_empty() {
            page1.push(meta_card(format!("{} · новая сессия. Введите задачу или /help.", provider_display(&self.provider()))));
        }
        for m in &session.messages {
            let entry = self.message_card(m);
            if m.role == "tool" { page2.push(entry.clone()); }
            page1.push(entry);
            if m.role == "error" || m.role == "notice" { page3.push(self.message_card(m)); }
        }
        for work in self.state.works.iter().filter(|w| w.session_id == session.id) {
            page1.push(self.work_card(work));
        }
        if let Some(p) = self.current_permission() {
            page1.push(permission_card(p));
            page3.push(permission_card(p));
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
        page3.push(meta_card("Команды: /help · /project <путь> · /session <n> · /new · /model <id> · /effort <id> · /work <task> · /revoke <work-key>"));
        (page1, page2, page3)
    }

    fn sync(&mut self, ui: &AppWindow) {
        ui.set_available_models(ui_choices(ui.get_available_models(), self.models.iter().map(|m| ChoiceEntry {
            id: m.id.clone().into(), title: m.label.clone().into(), detail: m.detail.clone().into(),
        }).collect()));
        ui.set_available_efforts(ui_choices(ui.get_available_efforts(), self.efforts.iter().map(|e| ChoiceEntry {
            id: e.id.clone().into(), title: e.label.clone().into(), detail: e.detail.clone().into(),
        }).collect()));
        ui.set_available_projects(ui_choices(ui.get_available_projects(), self.state.projects.iter().map(|p| ChoiceEntry {
            id: p.path.clone().into(), title: p.name.clone().into(), detail: p.path.clone().into(),
        }).collect()));
        let sessions = self.state.active_project().map(|p| p.sessions.iter().map(|s| ChoiceEntry {
            id: s.id.clone().into(), title: s.display_title().into(), detail: s.provider.clone().into(),
        }).collect::<Vec<_>>()).unwrap_or_default();
        let project_key = self.state.active_project().map(|p| p.path.as_str()).unwrap_or("");
        let (open, closed) = session_tabs::visible_tabs(&sessions, &ui.get_closed_tabs().iter().collect::<Vec<_>>(), project_key, self.state.active_session.as_deref().unwrap_or(""));
        ui.set_closed_tabs(ui_choices(ui.get_closed_tabs(), closed));
        ui.set_open_sessions(ui_choices(ui.get_open_sessions(), open));
        ui.set_available_sessions(ui_choices(ui.get_available_sessions(), sessions));
        ui.set_selected_session(self.state.active_session.clone().unwrap_or_default().into());
        let Some(session) = self.active().cloned() else { return; };
        let provider = self.provider();
        ui.set_provider(provider.clone().into());
        ui.set_active_tab(provider_index(&provider));
        ui.set_connected(self.connected);
        ui.set_busy(self.busy);
        ui.set_stopping(self.stopping);
        ui.set_status(self.status.clone().into());
        ui.set_note(self.status.clone().into());
        ui.set_process_label(self.process_label.clone().into());
        ui.set_process_text(short_chars(&self.process_text, 360).into());
        ui.set_permission_pending(self.current_permission().is_some());
        ui.set_can_allow_once(self.current_permission().is_some_and(|p| pick_permission_option(p, "allow-once").is_some()));
        ui.set_can_deny(self.current_permission().is_some_and(|p| pick_permission_option(p, "deny").is_some()));
        ui.set_session_title(session.display_title().into());
        ui.set_session_title_short(short_chars(&session.display_title(), 26).into());
        ui.set_status_short(short_chars(&self.status, 28).into());
        ui.set_selected_model(session.model.clone().into());
        ui.set_selected_effort(session.effort.clone().into());
        ui.set_native_note(self.native_note().into());
        if let Some(project) = self.state.active_project() {
            ui.set_project_name(project.name.clone().into());
            ui.set_project_name_short(short_chars(&project.name, 24).into());
            ui.set_project_path(short_path(&project.path, 48).into());
        }
        let context = if self.context_size > 0 { (self.context_used as f32 / self.context_size as f32 * 100.0).clamp(0.0, 100.0) } else { 0.0 };
        ui.set_context(context);
        ui.set_context_known(self.context_size > 0);
        ui.set_models_text(format!("модель · {}", if session.model.is_empty() { "—".to_string() } else { short_chars(&session.model, 18) }).into());
        ui.set_efforts_text(format!("усилие · {}", if session.effort.is_empty() { "—".to_string() } else { short_chars(&session.effort, 26) }).into());
        if let Some(page) = self.suggested_page.take() { ui.set_event_page(page); }
        if self.force_help { ui.set_help_open(true); self.force_help = false; }
        ui.set_event_demo(true);
        ui.set_live(true);
        if !self.draft_dirty && ui.get_draft().as_str() != session.draft {
            ui.set_draft(session.draft.clone().into());
        }
        let sig = self.feed_signature(&session);
        if sig != self.last_feed_sig {
            let (p1, p2, p3) = self.build_feed(&session);
            ui.set_live_page1(ModelRc::from(Rc::new(VecModel::from(p1))));
            ui.set_live_page2(ModelRc::from(Rc::new(VecModel::from(p2))));
            ui.set_live_page3(ModelRc::from(Rc::new(VecModel::from(p3))));
            self.last_feed_sig = sig;
            let weak = ui.as_weak();
            slint::Timer::single_shot(Duration::from_millis(60), move || {
                if let Some(ui) = weak.upgrade() { ui.invoke_scroll_bottom(); }
            });
        }
    }

    fn smoke_tick(&mut self, ui: &AppWindow) {
        let Some(smoke) = &mut self.smoke else { return };
        if Instant::now() > smoke.deadline {
            eprintln!("SMOKE TIMEOUT");
            EXIT_CODE.store(2, Ordering::SeqCst);
            let _ = slint::quit_event_loop();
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

fn main() -> Result<(), slint::PlatformError> {
    let args: Vec<String> = std::env::args().collect();
    let explicit_home = parse_arg(&args, "--home").map(PathBuf::from);
    let home = explicit_home.unwrap_or_else(|| {
        std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.join("state")))
            .unwrap_or_else(|| PathBuf::from("state"))
    });
    let cwd = parse_arg(&args, "--cwd");
    let smoke = args.iter().any(|a| a == "--ui-self-test").then(|| Smoke {
        stage: 0,
        deadline: Instant::now() + Duration::from_secs(30),
    });
    let mut bridge = match Ui::attach(home, cwd, smoke) {
        Ok(ui) => ui,
        Err(e) => {
            eprintln!("fractal-window: cannot attach to authority host: {e}");
            std::process::exit(2);
        }
    };
    let ui = AppWindow::new()?;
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
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_model_picked(move |id| { if let Some(ui) = weak.upgrade() {
            let mut st = state.borrow_mut();
            let effort = st.active().map(|s| s.effort.clone()).unwrap_or_default();
            st.set_config(id.to_string(), effort); st.sync(&ui);
        }});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_effort_picked(move |id| { if let Some(ui) = weak.upgrade() {
            let mut st = state.borrow_mut();
            let model = st.active().map(|s| s.model.clone()).unwrap_or_default();
            st.set_config(model, id.to_string()); st.sync(&ui);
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
        ui.on_model_cycle(move || { if let Some(ui) = weak.upgrade() {
            let mut st = state.borrow_mut();
            if !st.models.is_empty() {
                let current = st.active().map(|s| s.model.clone()).unwrap_or_default();
                let idx = st.models.iter().position(|m| m.id == current).map(|i| (i + 1) % st.models.len()).unwrap_or(0);
                let id = st.models[idx].id.clone();
                let effort = st.active().map(|s| s.effort.clone()).unwrap_or_default();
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
                let current = st.active().map(|s| s.effort.clone()).unwrap_or_default();
                let idx = st.efforts.iter().position(|e| e.id == current).map(|i| (i + 1) % st.efforts.len()).unwrap_or(0);
                let id = st.efforts[idx].id.clone();
                let model = st.active().map(|s| s.model.clone()).unwrap_or_default();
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
    ui.on_window_action(move |action| match action {
        0 => { if let Some(ui) = ui_handle.upgrade() { ui.window().set_minimized(true); } }
        1 => { if let Some(ui) = ui_handle.upgrade() { ui.window().set_maximized(!ui.window().is_maximized()); } }
        _ => {
            if let Some(ui) = ui_handle.upgrade() { let _ = ui.hide(); }
            let _ = slint::quit_event_loop();
        }
    });

    let mascot_timer = slint::Timer::default();
    let mut mascot_clock = fractal_execution::model::now_ms();
    let weak_mascot = ui.as_weak();
    mascot_timer.start(slint::TimerMode::Repeated, Duration::from_micros(62_500), move || {
        if let Some(ui) = weak_mascot.upgrade() {
            let now = fractal_execution::model::now_ms();
            if now.saturating_sub(mascot_clock) > 0 { mascot_clock = now; }
            let frame = ((now / 62) % ui.get_mascot_light_frames().row_count().max(1) as u64) as i32;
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
            st.smoke_tick(&ui);
            if had { st.sync(&ui); }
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
