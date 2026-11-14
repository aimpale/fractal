#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]

#[path = "../ui/session-tabs.rs"]
mod session_tabs;
mod desk;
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
    OP_SESSION_CLOSE, OP_SESSION_CREATE, OP_SESSION_SELECT, OP_WORK_REVOKE, OP_WORK_START, PROTOCOL,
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
fn empty_dash(text: &str) -> &str { if text.is_empty() { "—" } else { text } }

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
    pending: HashMap<String, Option<(String, String)>>,
    prepared: HashSet<String>,
    inspect_inflight: HashSet<String>,
    activity_inflight: bool,
    pending_inputs: HashSet<String>,
    draft_save_at: Instant,
    last_snapshot_req: Instant,
    last_feed_sig: u64,
    suggested_page: Option<i32>,
    force_help: bool,
    force_scroll: bool,
    read_history: bool,
    catalogue_asked: bool,
    desk: desk::Desk,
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
            pending: HashMap::new(),
            prepared: HashSet::new(),
            inspect_inflight: HashSet::new(),
            activity_inflight: false,
            pending_inputs: HashSet::new(),
            draft_save_at: Instant::now(),
            last_snapshot_req: Instant::now(),
            last_feed_sig: 0,
            suggested_page: None,
            force_help: false,
            force_scroll: false,
            read_history: false,
            catalogue_asked: false,
            desk: desk::Desk::new(),
            smoke,
        }
    }

    fn active(&self) -> Option<&fractal_execution::Session> {
        let id = self.state.active_session.as_deref()?;
        self.state.session(id)
    }
    fn active_mut(&mut self) -> Option<&mut fractal_execution::Session> {
        let id = self.state.active_session.clone()?;
        self.state.session_mut(&id)
    }
    fn provider(&self) -> String {
        self.active().map(|s| s.provider.clone()).unwrap_or_else(|| "codex".into())
    }
    fn active_id(&self) -> Option<String> {
        self.state.active_session.clone()
    }

    fn session_is_busy(&self, id: &str) -> bool {
        let in_flight = self.state.session(id).is_some_and(|session| session.in_flight.is_some());
        let pending_send = self.pending.iter().any(|(request, source)| {
            self.pending_inputs.contains(request) && source.as_ref().is_some_and(|(session_id, _)| session_id == id)
        });
        in_flight || pending_send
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
        self.overlay_observed_sessions(&mut snapshot);
        self.desk.adopt_view(
            snapshot.state.presentation.revision,
            &snapshot.state.presentation.open_sessions,
            snapshot.state.presentation.selected_session.clone(),
        );
        self.snapshot = snapshot;
        self.state = self.snapshot.state.clone();
        let active = self.active_id();
        self.models = active
            .as_ref()
            .and_then(|id| self.snapshot.catalogs.get(id))
            .map(|c| c.models.clone())
            .unwrap_or_default();
        self.efforts = active.as_ref().and_then(|id| self.snapshot.catalogs.get(id)).map(|catalog| {
            let model = self.state.session(id).map(|session| session.model.as_str()).unwrap_or("");
            let specific = self.models.iter().find(|choice| choice.id == model).filter(|choice| !choice.efforts.is_empty());
            let efforts = specific.map(|choice| choice.efforts.as_slice()).unwrap_or(catalog.efforts.as_slice());
            efforts.iter().map(|effort| ChoiceEntryModel {
                id: effort.id.clone(), label: effort.label.clone(), detail: effort.detail.clone(),
            }).collect()
        }).unwrap_or_default();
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
        if self.snapshot.status_line.is_empty() {
            // Keep a consumer notice already shown in the window.
        } else if self.status.is_empty() {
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
            self.pending_inputs.remove(&event.command.request_id);
            let source = self.pending.remove(&event.command.request_id).flatten();
            match event.result {
                Ok(reply) => {
                    if event.command.op == fractal_execution::protocol::OP_HISTORY {
                        let _ = self.desk.observe_history(&contract_reply(&reply));
                        self.last_feed_sig = 0;
                    } else {
                        self.route_contract(&event.command, &reply);
                    }
                    let accepted = reply.receipt.outcome == "accepted";
                    if reply.receipt.outcome == "unknown" {
                        self.status = format!("Исход неизвестен ({}); повтора нет", reply.receipt.code);
                    }
                    let _ = source;
                    if let Some(snapshot) = reply.snapshot { self.apply_snapshot(snapshot); }
                    if !self.desk.last_notice.is_empty() {
                        self.status = self.desk.last_notice.clone();
                        self.desk.last_notice.clear();
                    } else if !accepted {
                        self.status = format!("{}: {}; ввод сохранён", reply.receipt.code, reply.receipt.message);
                    } else if self.status.is_empty() {
                        self.status = reply.receipt.message.clone();
                    }
                }
                Err(error) => { self.status = format!("IPC исход неизвестен; автоматического повтора нет: {}", short_chars(&error, 260)); }
            }
            changed = true;
        }
        if let Some(snapshot) = self.client.snapshot() {
            changed |= self.apply_snapshot(snapshot);
        }
        if self.draft_dirty && self.draft_save_at.elapsed() >= Duration::from_millis(450) {
            self.draft_save_at = Instant::now();
            let dirty = self.desk.dirty_sessions();
            for (id, text) in dirty {
                self.flush_draft(&id, &text);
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
        if self.client.send(req.clone()).is_ok() {
            self.pending.insert(req.request_id, Some((id.to_string(), text.to_string())));
            self.desk.mark_draft_queued(id, text);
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

    fn pump_history(&mut self) {
        let Some(session_id) = self.active_id() else { return; };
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
        self.ask_page("sessions", self.desk.list_sessions_intent(None, None), false);
        self.ask_page("projects", self.desk.list_projects_intent(None), false);
        self.ask_page("activity", desk::Desk::activity_intent(None), false);
    }

    fn ask_page(&mut self, kind: &str, intent: desk::Intent, append: bool) {
        let generation = self.desk.begin_page(kind);
        match desk::admit(&intent, PROTOCOL) {
            Ok(intent) => match self.command(&intent.op, intent.target.clone(), intent.payload.clone()) {
                Ok(request_id) => {
                    self.desk.note_page(request_id, kind, generation, append);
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
            desk::OP_SESSION_LIST => self.take_list("sessions", &command.request_id, &host),
            desk::OP_PROJECT_LIST => self.take_list("projects", &command.request_id, &host),
            desk::OP_ACTIVITY_PAGE => {
                self.activity_inflight = false;
                self.take_list("activity", &command.request_id, &host);
            }
            desk::OP_ATTACHMENT_PREPARE => self.desk.observe_attachment(&host),
            desk::OP_ATTACHMENT_REMOVE => self.desk.observe_remove(&host),
            desk::OP_SESSION_INSPECT => {
                self.inspect_inflight.remove(session);
                let _ = self.desk.observe_inspect(session, &host);
            }
            desk::OP_VIEWER_SAVE => self.desk.observe_viewer_save(&host),
            "draft.set" => { let _ = self.desk.observe_draft_ack(&host); }
            OP_CHAT_SEND => { let _ = self.desk.observe_send(&host); }
            OP_CHAT_CONFIG => self.desk.observe_config(session, &host),
            OP_CHAT_STOP => { let _ = self.desk.observe_stop(&host); }
            desk::OP_SESSION_CONTINUE => {
                self.desk.last_notice = if host.outcome == "accepted" {
                    "Продолжение принято host как новый выбор. Это не завершение native и не повтор старого хода.".into()
                } else if host.outcome == "unknown" {
                    format!("Исход продолжения неизвестен ({}); повтор не отправлен", host.code)
                } else {
                    format!("Продолжение отклонено ({}); автоматического повтора нет", host.code)
                };
            }
            "session.create" => {
                if host.outcome == "accepted" {
                    if let Some(id) = host.result.get("session_id").and_then(|value| value.as_str()) {
                        self.desk.select_local(id);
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
        let Some(append) = self.desk.take_page(request_id, kind) else { return; };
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
        let Some(id) = self.active_id() else { return; };
        if !self.inspect_inflight.contains(&id) && self.desk.runtime_lines.get(&id).is_none() {
            let intent = self.desk.inspect_intent(&id);
            if let Ok(request_id) = self.dispatch_intent(intent) {
                self.desk.note_inspect(request_id, &id, false);
                self.inspect_inflight.insert(id.clone());
            }
        }
        if self.prepared.insert(id.clone()) {
            let intent = desk::Desk::prepare_intent(&id, true);
            let _ = self.dispatch_intent(intent);
        }
    }

    fn save_view(&mut self) {
        let project = self.state.active_project().map(|project| project.id.clone());
        let intent = self.desk.viewer_save_intent(project.as_deref());
        let _ = self.dispatch_intent(intent);
    }

    fn draft_changed(&mut self, text: String) {
        let Some(id) = self.active_id() else { return; };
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
            if let Some(session_id) = self.active_id() {
                match self.desk.native_submit(&session_id, &text) {
                    Ok(None) => { self.slash(&text); return; }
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
            self.slash(&text);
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
                    self.desk.note_inspect(request_id, &session.id, false);
                    self.inspect_inflight.insert(session.id.clone());
                }
                return;
            }
        };
        let capture = match self.desk.capture_send(&session.id, &text, config_revision) {
            Ok(capture) => capture,
            Err(error) => { self.status = error; return; }
        };
        let session_id = capture.session_id.clone();
        let payload = serde_json::json!({
            "text": capture.text,
            "model": session.model,
            "effort": session.effort,
            "expected_draft_revision": capture.draft_revision,
            "expected_config_revision": capture.config_revision,
            "client_edit_id": capture.edit_id.to_string(),
            "attachment_refs": capture.attachment_refs,
        });
        match self.command(OP_CHAT_SEND, serde_json::json!({"session_id": session_id}), payload) {
            Ok(request_id) => {
                self.desk.remember_send(request_id, capture);
                self.status = "Ожидаю подтверждение host; ввод сохранён".into();
                self.suggested_page = Some(1);
                self.force_scroll = true;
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
            _ => self.status = format!("Команда {command} не из списка Fractal и не подтверждена native-каталогом; ввод сохранён"),
        }
    }

    fn start_unbound(&mut self) {
        let intent = desk::Desk::unbound_session_intent(&self.provider());
        if let Err(error) = self.dispatch_intent(intent) {
            self.status = error;
        }
    }

    fn create_project(&mut self, parent: String, name: String) {
        match desk::Desk::create_project_intent(&parent, &name) {
            Err(error) => self.status = error,
            Ok(intent) => {
                if let Err(error) = self.dispatch_intent(intent) {
                    self.status = error;
                } else {
                    self.status = "Создание каталога отправлено host. Имя сохранено до ответа.".into();
                }
            }
        }
    }

    fn attach_file(&mut self, path: String) {
        let Some(session_id) = self.active_id() else {
            self.status = "Нет сессии для вложения".into();
            return;
        };
        match self.desk.stage_attachment(&session_id, &path) {
            Err(error) => self.status = error,
            Ok((local_id, intent)) => match self.dispatch_intent(intent) {
                Ok(request_id) => {
                    if let Err(error) = self.desk.bind_prepare(request_id, &session_id, &local_id) {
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
        self.draft_changed(text);
        self.status = "Команда подставлена в черновик и не отправлена.".into();
    }

    fn continue_selected(&mut self) {
        let Some(session_id) = self.active_id() else { return; };
        match self.desk.confirm_continue(&session_id) {
            Err(error) => self.status = error,
            Ok(intent) => {
                if let Err(error) = self.dispatch_intent(intent) {
                    self.status = error;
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

    fn open_activity(&mut self, row_id: String) {
        let primary = self.active_id();
        if let Some(intent) = self.desk.open_activity_row(&row_id) {
            let session = self.desk.side_session.clone().unwrap_or_default();
            match self.dispatch_intent(intent) {
                Ok(request_id) => {
                    self.desk.note_inspect(request_id, &session, true);
                    self.inspect_inflight.insert(session);
                }
                Err(error) => self.desk.side_reason = error,
            }
        } else if self.desk.activity.iter().any(|row| row.id == row_id) || self.desk.side_body.is_empty() {
            if self.desk.side_reason.is_empty() {
                self.desk.open_side(&row_id);
                self.desk.side_reason = "У этой записи нет отдельного session id. Основная вкладка не меняется.".into();
            }
        }
        self.status = format!(
            "Фон справа. Основная вкладка {} не сменена и новых прав нет. {}",
            primary.unwrap_or_else(|| "—".into()),
            self.desk.side_reason
        );
    }

    fn new_session(&mut self) {
        if self.state.active_project().is_none() {
            self.start_unbound();
            return;
        }
        let project = self.state.active_project.clone();
        match self.command(OP_SESSION_CREATE, Value::Null, serde_json::json!({"provider": self.provider(), "project_id": project})) {
            Ok(_) => self.status = "Новая logical session создана".into(),
            Err(e) => { eprintln!("fractal-window new session: {e}"); self.status = short_chars(&e, 300); }
        }
    }

    fn select_session(&mut self, id: &str) {
        if let Some(previous) = self.active_id() {
            if previous != id {
                if let Some(text) = self.desk.composer(&previous).map(str::to_string) {
                    if self.desk.dirty_sessions().iter().any(|(session, _)| session == &previous) {
                        self.flush_draft(&previous, &text);
                    }
                }
            }
        }
        self.desk.select_local(id);
        self.desk.mark_view_dirty();
        self.inspect_inflight.remove(id);
        self.desk.runtime_lines.remove(id);
        match self.command(OP_SESSION_SELECT, serde_json::json!({"session_id": id}), Value::Null) {
            Ok(_) => self.status = "Сессия выбрана. Это не Prompt и не Stop.".into(),
            Err(e) => { eprintln!("fractal-window select session: {e}"); self.status = short_chars(&e, 300); }
        }
        self.save_view();
        self.reconcile_selected();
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
        let Some(session_id) = self.active_id() else { return; };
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
                Err(error) => self.status = short_chars(&error, 300),
            },
        }
    }

    fn stop(&mut self) {
        let Some(session) = self.active().cloned() else { return; };
        if session.is_work() {
            match self.command(OP_CHAT_STOP, serde_json::json!({"session_id": session.id}), Value::Null) {
                Ok(request_id) => {
                    self.desk.note_stop(request_id, &session.id, "");
                    self.status = "Stop coordinated native attempt запрошен; revoke отдельно".into();
                }
                Err(e) => self.status = short_chars(&e, 300),
            }
            return;
        }
        let Some(attempt) = session.in_flight.clone() else {
            self.status = "Нет активного хода".into();
            return;
        };
        match self.command(OP_CHAT_STOP, serde_json::json!({"session_id": session.id}), serde_json::json!({"attempt_id": attempt})) {
            Ok(request_id) => {
                self.desk.note_stop(request_id, &session.id, &attempt);
                self.stopping = true;
                self.status = format!("Останавливаю attempt {attempt} сессии {}. Смена вкладки цель не переносит.", session.id);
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
            None => format!("{} · native ещё не создана{}", self.provider(), mode.map(|text| format!(" · {text}")).unwrap_or_default()),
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

    fn message_card(&self, session_id: &str, m: &ChatMessage) -> EventExample {
        let body = self.shown_body(session_id, m);
        match m.role.as_str() {
            "you" => card("user", if m.author.is_empty() { format!("ВЫ · {}", provider_display(&self.provider())) } else { m.author.clone() }, body, self.provider()),
            "assistant" => {
                let body = if m.status == "streaming" { format!("{body}▌") } else { body };
                let title = if m.author.is_empty() { provider_display(&self.provider()).to_string() } else { m.author.clone() };
                card("text", title, body, "")
            }
            "tool" => {
                if m.author.eq_ignore_ascii_case("thought") || m.author.eq_ignore_ascii_case("reasoning") {
                    reasoning_card(format!("Мысли · {}", tool_state_label(&m.status)), desk::bounded_tool_text(&body))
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
        for entry in self.desk.history_entries(&session.id) {
            if known.contains(entry.message_id.as_str()) { continue; }
            let message = ChatMessage {
                id: entry.message_id, role: entry.role, author: entry.author, body: entry.body,
                status: if entry.complete { entry.status } else { format!("{} · фрагмент", entry.status) },
                meta: String::new(), updated_at: 0,
            };
            page1.push(self.message_card(&session.id, &message));
        }
        let history_note = self.desk.history_note(&session.id);
        if !history_note.is_empty() { page1.push(meta_card(history_note)); }
        if self.snapshot.history_truncated {
            page1.push(meta_card("Снимок истории неполный. Недостающие сообщения дочитываются через history.page."));
        }
        for m in &session.messages {
            let entry = self.message_card(&session.id, m);
            if m.role == "tool" { page2.push(entry.clone()); }
            page1.push(entry);
            if m.role == "error" || m.role == "notice" { page3.push(self.message_card(&session.id, m)); }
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
                detail: row.provider.clone().into(),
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
        let selected = self.state.active_session.clone().or(self.desk.selected.clone()).unwrap_or_default();
        ui.set_selected_session(selected.into());
        let Some(session) = self.active().cloned() else {
            self.paint_empty(ui);
            return;
        };
        let provider = self.provider();
        ui.set_provider(provider.clone().into());
        ui.set_active_tab(provider_index(&provider));
        ui.set_connected(self.connected);
        ui.set_busy(self.busy);
        ui.set_session_busy(self.busy);
        ui.set_navigation_open(true);
        ui.set_stopping(self.stopping);
        ui.set_status(self.status.clone().into());
        ui.set_note(self.status.clone().into());
        ui.set_process_label(self.process_label.clone().into());
        ui.set_process_text(short_chars(&self.process_text, 360).into());
        ui.set_permission_pending(self.current_permission().is_some());
        ui.set_can_allow_once(self.current_permission().is_some_and(|p| pick_permission_option(p, "allow-once").is_some()));
        ui.set_can_deny(self.current_permission().is_some_and(|p| pick_permission_option(p, "deny").is_some()));
        if let Some(permission) = self.current_permission() {
            ui.set_permission_options(ui_choices(ui.get_permission_options(), permission.options.iter().map(|option| ChoiceEntry {
                id: option.id.clone().into(),
                title: if option.label.is_empty() { option.id.clone().into() } else { option.label.clone().into() },
                detail: option.kind.clone().into(),
            }).collect()));
        } else {
            ui.set_permission_options(ui_choices(ui.get_permission_options(), Vec::new()));
        }
        ui.set_session_title(session.display_title().into());
        ui.set_session_title_short(short_chars(&session.display_title(), 26).into());
        ui.set_status_short(short_chars(&self.status, 28).into());
        ui.set_selected_model(session.model.clone().into());
        ui.set_selected_effort(session.effort.clone().into());
        ui.set_native_note(self.native_note().into());
        if let Some(project) = self.state.active_project() {
            ui.set_project_name(project.name.clone().into());
            ui.set_project_name_short(short_chars(&project.name, 24).into());
            ui.set_project_path(project.path.clone().into());
        } else {
            ui.set_project_name("".into());
            ui.set_project_name_short("".into());
            ui.set_project_path("".into());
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
                slint::Timer::single_shot(Duration::from_millis(60), move || {
                    if let Some(ui) = weak.upgrade() { ui.invoke_scroll_bottom(); }
                });
            }
        }
    }

    fn paint_empty(&mut self, ui: &AppWindow) {
        ui.set_draft("".into());
        ui.set_busy(false);
        ui.set_session_busy(false);
        ui.set_stopping(false);
        ui.set_connected(false);
        ui.set_permission_pending(false);
        ui.set_can_allow_once(false);
        ui.set_can_deny(false);
        ui.set_permission_options(ui_choices(ui.get_permission_options(), Vec::new()));
        ui.set_session_title("".into());
        ui.set_session_title_short("".into());
        ui.set_project_name("".into());
        ui.set_project_name_short("".into());
        ui.set_project_path("".into());
        ui.set_selected_model("".into());
        ui.set_selected_effort("".into());
        ui.set_native_note("Нет выбранной сессии".into());
        ui.set_recovery_note("".into());
        ui.set_recovery_can_continue(false);
        ui.set_effective_line("".into());
        ui.set_modes_line("".into());
        ui.set_capability_line("".into());
        ui.set_runtime_line("".into());
        ui.set_instruction_line("".into());
        ui.set_attachments(ui_choices(ui.get_attachments(), Vec::new()));
        ui.set_status(self.status.clone().into());
        ui.set_note(self.status.clone().into());
        ui.set_navigation_open(true);
        ui.set_live(true);
        let (activity_rows, activity_note) = self.activity_rows();
        ui.set_activity(ui_choices(ui.get_activity(), activity_rows));
        ui.set_activity_note(activity_note.into());
        ui.set_side_title(self.desk.side_session.as_deref().unwrap_or("").into());
        ui.set_side_body(self.desk.side_body.clone().into());
        ui.set_catalogue_note(self.catalogue_note().into());
        ui.set_catalogue_can_more(self.desk.sessions_can_continue() || self.desk.projects_can_continue() || self.desk.activity_can_continue());
        ui.set_history_note("".into());
        ui.set_history_can_earlier(false);
        ui.set_history_can_later(false);
        ui.set_reading_body("".into());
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
        ui.set_catalogue_note(self.catalogue_note().into());
        ui.set_catalogue_can_more(self.desk.sessions_can_continue() || self.desk.projects_can_continue() || self.desk.activity_can_continue());
        let config = self.desk.config.get(&session.id);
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
        ui.set_effective_line(effective.into());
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
        let reading = self.desk.reading_text(&session.id);
        ui.set_reading_body(if reading.chars().count() > 12_000 {
            let mut text: String = reading.chars().rev().take(12_000).collect();
            text = text.chars().rev().collect();
            text.into()
        } else { reading.into() });
        let commands = self.desk.commands.get(&session.id);
        let (command_note, command_rows) = if let Some(face) = commands {
            let note = match face.status.as_str() {
                "available" => "Native-команды этой сессии. Выбор только подставляет текст.".to_string(),
                "unsupported" => "Native-команды не поддержаны этим binding.".to_string(),
                other => format!("Каталог команд: {other}. Пустой список не значит, что команд нет."),
            };
            let rows = face.commands.iter().map(|command| ChoiceEntry {
                id: command.id.clone().into(),
                title: format!("/{} {}", command.name, if command.supported { "" } else { "· не поддержано" }).into(),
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
            title: format!("{} · {}", chip.name, chip.note).into(),
            detail: if chip.path.is_empty() { chip.state.clone().into() } else { format!("{} · {}", chip.state, chip.path).into() },
        }).collect()));
        let unknown_message = session.messages.iter().any(|message| message.status == "unknown");
        let recovery = match self.desk.recovery_offer(&session.id, session.in_flight.is_some(), unknown_message) {
            desk::RecoveryOffer::Reattach => ("Ход этой сессии жив. Повторная отправка не выполняется.".into(), false),
            desk::RecoveryOffer::Continue => ("Работа прервана. Продолжение только явной кнопкой, без слепого повтора.".into(), true),
            desk::RecoveryOffer::Reconcile => ("Исход неизвестен. Автоматического повтора нет.".into(), false),
            desk::RecoveryOffer::Idle => (String::new(), false),
        };
        ui.set_recovery_note(recovery.0.into());
        ui.set_recovery_can_continue(recovery.1);
        let (activity_rows, activity_note) = self.activity_rows();
        ui.set_activity(ui_choices(ui.get_activity(), activity_rows));
        ui.set_activity_note(activity_note.into());
        if let Some(side) = &self.desk.side_session {
            ui.set_side_title(format!("Просмотр {side}. Основная вкладка не меняется, новых прав нет.").into());
        } else {
            ui.set_side_title("".into());
        }
        ui.set_side_body(self.desk.side_body.clone().into());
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
            let rows = self.desk.activity.iter().map(|row| ChoiceEntry {
                id: row.id.clone().into(),
                title: format!("{} · attempt {}", empty_dash(&row.phase), empty_dash(&row.attempt_id)).into(),
                detail: format!(
                    "id {} · session {} · work {} · actor {} · parent {} · source {} · outcome {} · observed {}",
                    row.id, empty_dash(&row.session_id), empty_dash(&row.work_id), empty_dash(&row.actor_id),
                    empty_dash(&row.parent_id), empty_dash(&row.source), empty_dash(&row.outcome), row.observed_at
                ).into(),
            }).collect();
            return (rows, note);
        }
        let rows = self.state.works.iter().map(|work| ChoiceEntry {
            id: work.work_id.clone().into(),
            title: format!("{} · attempt {}", Self::display_stage(&work.stage), short_chars(&work.attempt_id, 18)).into(),
            detail: format!(
                "work {} · session {} · stage {} · result {} · delivery {}",
                work.work_id, work.session_id, work.stage, empty_dash(&work.result_status), empty_dash(&work.delivery_state)
            ).into(),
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
    let smoke_requested = args.iter().any(|a| a == "--ui-self-test");
    let smoke = smoke_requested.then(|| Smoke {
        stage: 0,
        deadline: Instant::now() + Duration::from_secs(30),
    });
    let boot = Ui::attach(home.clone(), cwd, smoke);
    let ui = AppWindow::new()?;
    let mut bridge = match boot {
        Ok(mut ready) => { ready.read_history = true; ready }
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
                    st.desk.close_local(id.as_str());
                    st.desk.mark_view_dirty();
                    st.save_view();
                    drop(st);
                    ui.invoke_session_picked(next.into());
                }
                session_tabs::CloseAction::Empty => {
                    let mut st = state.borrow_mut();
                    let _ = st.command(OP_SESSION_CLOSE, serde_json::json!({"session_id": id.as_str()}), Value::Null);
                    st.desk.close_local(id.as_str());
                    st.desk.mark_view_dirty();
                    if st.desk.selected.is_none() { st.state.active_session = None; }
                    st.save_view();
                    st.status = "Вкладка закрыта. Фокус пуст. История на месте, новая сессия не создана.".into();
                    st.sync(&ui);
                }
                session_tabs::CloseAction::Hide => {
                    let mut st = state.borrow_mut();
                    let _ = st.command(OP_SESSION_CLOSE, serde_json::json!({"session_id": id.as_str()}), Value::Null);
                    st.desk.close_local(id.as_str());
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
        ui.on_open_existing(move |path| { if let Some(ui) = weak.upgrade() {
            state.borrow_mut().open_project(path.to_string()); state.borrow_mut().sync(&ui);
        }});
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
