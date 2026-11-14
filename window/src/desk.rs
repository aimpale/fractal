//! Viewer-side decisions for the frozen P1/P2 contract.
//!
//! The host owns sessions, drafts, files, permissions and native effects.
//! This module remembers presentation, routes replies by request id, and
//! refuses to treat a bounded snapshot as the whole catalogue. It does not
//! invent a second wire: operation names and JSON fields are the frozen
//! contract. A protocol-1 host journals an unknown operation as possibly-sent
//! before rejecting it, so those operations are withheld until protocol >= 2.

use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

pub const OP_PROJECT_LIST: &str = "project.list";
pub const OP_PROJECT_CREATE: &str = "project.create";
pub const OP_SESSION_LIST: &str = "session.list";
pub const OP_SESSION_INSPECT: &str = "session.inspect";
pub const OP_ACTIVITY_PAGE: &str = "activity.page";
pub const OP_VIEWER_SAVE: &str = "viewer.save";
pub const OP_SESSION_PREPARE: &str = "session.prepare";
pub const OP_NATIVE_COMMAND: &str = "chat.native_command";
pub const OP_SESSION_CONTINUE: &str = "session.continue";
pub const OP_ATTACHMENT_PREPARE: &str = "attachment.prepare";
pub const OP_ATTACHMENT_REMOVE: &str = "attachment.remove";

const HISTORY_BYTE_CAP: usize = 2_000_000;
const TOOL_PREVIEW_CHARS: usize = 24_000;

#[derive(Clone, Debug)]
pub struct Intent {
    pub op: String,
    pub target: Value,
    pub payload: Value,
    pub protocol_min: u32,
}

impl Intent {
    fn new(op: &str, target: Value, payload: Value, protocol_min: u32) -> Self {
        Self { op: op.into(), target, payload, protocol_min }
    }
}

/// Protocol 1 may send the operations the current host already classifies.
/// Contract queries and the new mutations stay withheld: the protocol-1 host
/// writes a presend "possibly sent" journal row before it rejects an unknown name.
pub fn protocol_admits(op: &str, protocol: u32) -> bool {
    let legacy = matches!(
        op,
        "history.page"
            | "snapshot"
            | "work.status"
            | "work.inspect"
            | "project.ensure"
            | "session.create"
            | "session.select"
            | "session.close"
            | "draft.set"
            | "chat.send"
            | "chat.stop"
            | "chat.permission"
            | "chat.config"
            | "work.start"
            | "work.revoke"
            | "work.stop"
            | "host.shutdown"
    );
    if legacy {
        // session.create with a JSON null project is the contract's no-project
        // form. The protocol-1 handler rejects that shape only after a presend
        // journal row, and it cannot represent an unbound session. Callers set
        // protocol_min = 2 on that particular intent.
        return true;
    }
    protocol >= 2
        && matches!(
            op,
            OP_PROJECT_LIST
                | OP_PROJECT_CREATE
                | OP_SESSION_LIST
                | OP_SESSION_INSPECT
                | OP_ACTIVITY_PAGE
                | OP_VIEWER_SAVE
                | OP_SESSION_PREPARE
                | OP_NATIVE_COMMAND
                | OP_SESSION_CONTINUE
                | OP_ATTACHMENT_PREPARE
                | OP_ATTACHMENT_REMOVE
        )
}

pub fn admit<'a>(intent: &'a Intent, protocol: u32) -> Result<&'a Intent, String> {
    if intent.protocol_min > protocol || !protocol_admits(&intent.op, protocol) {
        return Err(format!(
            "Операция {} удержана: host protocol {protocol} ещё не принимает этот контракт без журнала possibly-sent. Черновик и выбор сохранены.",
            intent.op
        ));
    }
    Ok(intent)
}

#[derive(Clone, Debug)]
pub struct HostReply {
    pub request_id: String,
    pub op: String,
    pub outcome: String,
    pub code: String,
    pub message: String,
    pub result: Value,
}

#[derive(Clone, Debug)]
struct Ticket {
    session_id: String,
    generation: u64,
    edit_id: u64,
    text: String,
}

#[derive(Clone, Debug, Default)]
struct Composer {
    text: String,
    edit_id: u64,
    host_revision: u64,
}

#[derive(Clone, Debug)]
pub struct SessionRow {
    pub id: String,
    pub project_id: Option<String>,
    pub title: String,
    pub provider: String,
    pub recovery_state: String,
    pub message_count: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct ProjectRow {
    pub id: String,
    pub name: String,
    pub path: String,
}

#[derive(Clone, Debug)]
pub struct AttachmentChip {
    pub id: String,
    pub name: String,
    pub revision: u64,
    pub sha256: String,
    pub mime: String,
    pub size_bytes: u64,
    pub origin: String,
    pub state: String,
    pub note: String,
}

#[derive(Clone, Debug, Default)]
struct Assembled {
    message_id: String,
    role: String,
    author: String,
    status: String,
    meta: String,
    sha: String,
    total: usize,
    body: String,
    covered: usize,
    complete: bool,
}

#[derive(Clone, Debug, Default)]
struct HistoryRead {
    generation: u64,
    messages: BTreeMap<usize, Assembled>,
    next: Option<Value>,
    started: bool,
    complete: bool,
    inflight: Option<String>,
    bytes: usize,
    hold: bool,
    note: String,
}

#[derive(Clone, Debug, Default)]
pub struct ConfigFace {
    pub requested_model: String,
    pub requested_effort: String,
    pub requested_mode: String,
    pub effective_model: String,
    pub effective_effort: String,
    pub effective_mode: String,
    pub pending: bool,
    pub known: bool,
    pub past_turn_label: String,
    pub models: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct NativeCommandRow {
    pub id: String,
    pub name: String,
    pub description: String,
    pub supported: bool,
    pub reason: String,
}

#[derive(Clone, Debug, Default)]
pub struct CommandFace {
    pub status: String,
    pub commands: Vec<NativeCommandRow>,
}

#[derive(Clone, Debug)]
pub struct ActivityRow {
    pub id: String,
    pub parent_id: String,
    pub session_id: String,
    pub work_id: String,
    pub attempt_id: String,
    pub actor_id: String,
    pub phase: String,
    pub outcome: String,
    pub source: String,
    pub observed_at: u64,
    pub details_available: bool,
}

#[derive(Clone, Debug, Default)]
struct RecoveryFace {
    state: String,
    reason: String,
    can_reattach: bool,
    can_continue: bool,
    continuation_kind: String,
    basis_revision: u64,
    known: bool,
}

#[derive(Clone, Debug)]
pub struct HistoryEntry {
    pub index: usize,
    pub message_id: String,
    pub role: String,
    pub author: String,
    pub status: String,
    pub body: String,
    pub complete: bool,
}

#[derive(Clone, Debug)]
pub struct SendCapture {
    pub session_id: String,
    pub text: String,
    pub edit_id: u64,
    pub draft_revision: u64,
    pub config_revision: u64,
    pub attachment_refs: Vec<Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryOffer {
    Reattach,
    Continue,
    Reconcile,
    Idle,
}

pub struct Desk {
    composers: HashMap<String, Composer>,
    pub sessions: Vec<SessionRow>,
    pub session_complete: bool,
    pub session_revision: u64,
    session_loaded: bool,
    pub session_error: String,
    pub projects: Vec<ProjectRow>,
    pub project_complete: bool,
    project_loaded: bool,
    pub project_error: String,
    pub selected: Option<String>,
    pub side_session: Option<String>,
    pub open_tabs: Vec<String>,
    history: HashMap<String, HistoryRead>,
    tickets: HashMap<String, Ticket>,
    pub attachments: HashMap<String, Vec<AttachmentChip>>,
    pub config: HashMap<String, ConfigFace>,
    pub commands: HashMap<String, CommandFace>,
    pub activity: Vec<ActivityRow>,
    pub activity_complete: bool,
    activity_loaded: bool,
    pub activity_error: String,
    recovery: HashMap<String, RecoveryFace>,
    pub sends: HashMap<String, SendCapture>,
    pub view_revision: u64,
    pub last_notice: String,
}

impl Default for Desk {
    fn default() -> Self { Self::new() }
}

impl Desk {
    pub fn new() -> Self {
        Self {
            composers: HashMap::new(),
            sessions: Vec::new(),
            session_complete: false,
            session_revision: 0,
            session_loaded: false,
            session_error: String::new(),
            projects: Vec::new(),
            project_complete: false,
            project_loaded: false,
            project_error: String::new(),
            selected: None,
            side_session: None,
            open_tabs: Vec::new(),
            history: HashMap::new(),
            tickets: HashMap::new(),
            attachments: HashMap::new(),
            config: HashMap::new(),
            commands: HashMap::new(),
            activity: Vec::new(),
            activity_complete: false,
            activity_loaded: false,
            activity_error: String::new(),
            recovery: HashMap::new(),
            sends: HashMap::new(),
            view_revision: 0,
            last_notice: String::new(),
        }
    }

    pub fn composer_text<'a>(local: &'a HashMap<String, String>, session: &'a str, host: &'a str) -> &'a str {
        local.get(session).map(String::as_str).unwrap_or(host)
    }

    pub fn set_composer(&mut self, session: &str, text: String) {
        let row = self.composers.entry(session.to_string()).or_default();
        if row.text != text {
            row.text = text;
            row.edit_id = row.edit_id.saturating_add(1);
        }
    }

    pub fn composer(&self, session: &str) -> Option<&str> {
        self.composers.get(session).map(|row| row.text.as_str())
    }

    pub fn edit_id(&self, session: &str) -> u64 {
        self.composers.get(session).map(|row| row.edit_id).unwrap_or(0)
    }

    /// A snapshot may refresh a saved draft. It must not replace a newer local edit.
    pub fn bind_host_draft(&mut self, session: &str, host_text: &str, host_revision: u64) {
        let row = self.composers.entry(session.to_string()).or_default();
        let pending_newer = self.tickets.values().any(|ticket| {
            ticket.session_id == session && ticket.edit_id == row.edit_id && ticket.edit_id != 0
        });
        if row.edit_id == 0 && !pending_newer {
            row.text = host_text.to_string();
            row.host_revision = host_revision;
        } else if !pending_newer && row.text == host_text {
            row.host_revision = host_revision;
        }
    }

    pub fn draft_intent(&self, session: &str, text: &str) -> Intent {
        let edit_id = self.edit_id(session);
        let revision = self.composers.get(session).map(|row| row.host_revision).unwrap_or(0);
        Intent::new(
            "draft.set",
            json!({"session_id": session}),
            json!({
                "text": text,
                "expected_draft_revision": revision,
                "client_edit_id": edit_id,
            }),
            1,
        )
    }

    pub fn note_draft_send(&mut self, request_id: String, session: &str, text: &str) {
        let edit_id = self.edit_id(session);
        self.tickets.insert(request_id, Ticket {
            session_id: session.to_string(),
            generation: 0,
            edit_id,
            text: text.to_string(),
        });
    }

    /// Late ACK clears only the same session and the same edit. Another tab is left alone.
    pub fn observe_draft_ack(&mut self, reply: &HostReply) -> bool {
        let Some(ticket) = self.tickets.remove(&reply.request_id) else { return false; };
        if reply.outcome != "accepted" {
            self.last_notice = format!("Черновик не принят ({}); текст сохранён", reply.code);
            return false;
        }
        let current = self.edit_id(&ticket.session_id);
        let acked_edit = reply.result.get("client_edit_id").and_then(Value::as_u64);
        if acked_edit.is_some_and(|id| id != current) || ticket.edit_id != current {
            return false;
        }
        let row = self.composers.entry(ticket.session_id).or_default();
        if row.text != ticket.text {
            return false;
        }
        if let Some(revision) = reply.result.get("draft_revision").and_then(Value::as_u64) {
            row.host_revision = revision;
        }
        if reply.result.get("cleared").and_then(Value::as_bool) == Some(true) {
            row.text.clear();
            row.edit_id = row.edit_id.saturating_add(1);
        }
        true
    }

    pub fn select_local(&mut self, session: &str) {
        self.selected = Some(session.to_string());
        if !self.open_tabs.iter().any(|id| id == session) {
            self.open_tabs.push(session.to_string());
        }
        if let Some(read) = self.history.get_mut(session) {
            read.hold = false;
        }
    }

    pub fn close_local(&mut self, session: &str) {
        self.open_tabs.retain(|id| id != session);
        if self.selected.as_deref() == Some(session) {
            self.selected = self.open_tabs.first().cloned();
        }
    }

    pub fn snapshot_is_full_catalogue(&self) -> bool { false }

    pub fn session_catalogue_loaded(&self) -> bool { self.session_loaded }

    pub fn session_display_count(&self) -> Option<usize> {
        if self.session_error.is_empty() && self.session_loaded && self.session_complete {
            Some(self.sessions.len())
        } else {
            None
        }
    }

    pub fn accept_session_page(&mut self, result: &Value, append: bool) -> Result<(), String> {
        let items = result.get("items").and_then(Value::as_array).ok_or("session.list: нет items")?;
        let complete = result.get("complete").and_then(Value::as_bool).ok_or("session.list: нет complete")?;
        let revision = result.get("revision").and_then(Value::as_u64).ok_or("session.list: нет revision")?;
        if self.session_loaded && revision < self.session_revision {
            self.session_error = "session.list: устаревшая revision, список не заменён".into();
            return Err(self.session_error.clone());
        }
        let mut rows = Vec::new();
        for item in items {
            let id = item.get("id").and_then(Value::as_str).unwrap_or("").to_string();
            if id.is_empty() {
                return Err("session.list: пустой id".into());
            }
            rows.push(SessionRow {
                id,
                project_id: match item.get("project_id") {
                    None | Some(Value::Null) => None,
                    Some(value) => value.as_str().map(str::to_string),
                },
                title: item.get("title").and_then(Value::as_str).unwrap_or("").to_string(),
                provider: item.get("provider").and_then(Value::as_str).unwrap_or("").to_string(),
                recovery_state: item.get("recovery_state").and_then(Value::as_str).unwrap_or("").to_string(),
                message_count: item.get("message_count").and_then(Value::as_u64),
            });
        }
        if append {
            for row in rows {
                if !self.sessions.iter().any(|have| have.id == row.id) {
                    self.sessions.push(row);
                }
            }
        } else {
            self.sessions = rows;
        }
        self.session_complete = complete;
        self.session_revision = revision;
        self.session_loaded = true;
        self.session_error.clear();
        Ok(())
    }

    pub fn fail_session_page(&mut self, code: &str, message: &str) {
        self.session_error = format!("session.list {code}: {message}");
        self.session_complete = false;
    }

    pub fn accept_project_page(&mut self, result: &Value, append: bool) -> Result<(), String> {
        let items = result.get("items").and_then(Value::as_array).ok_or("project.list: нет items")?;
        let complete = result.get("complete").and_then(Value::as_bool).ok_or("project.list: нет complete")?;
        if !append { self.projects.clear(); }
        for item in items {
            let id = item.get("id").and_then(Value::as_str).unwrap_or("").to_string();
            if id.is_empty() { return Err("project.list: пустой id".into()); }
            if self.projects.iter().any(|row| row.id == id) { continue; }
            self.projects.push(ProjectRow {
                id,
                name: item.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                path: item.get("path").and_then(Value::as_str).unwrap_or("").to_string(),
            });
        }
        self.project_complete = complete;
        self.project_loaded = true;
        self.project_error.clear();
        Ok(())
    }

    pub fn fail_project_page(&mut self, code: &str, message: &str) {
        self.project_error = format!("project.list {code}: {message}");
        self.project_complete = false;
    }

    pub fn project_display_count(&self) -> Option<usize> {
        if self.project_error.is_empty() && self.project_loaded && self.project_complete {
            Some(self.projects.len())
        } else {
            None
        }
    }

    pub fn list_sessions_intent(&self, project_filter: Option<Option<&str>>, cursor: Option<&str>) -> Intent {
        let mut payload = json!({});
        match project_filter {
            None => {}
            Some(None) => { payload["project_id"] = Value::Null; payload["all"] = Value::Bool(false); }
            Some(Some(id)) => { payload["project_id"] = json!(id); }
        }
        if self.sessions.is_empty() && project_filter.is_none() {
            payload["all"] = Value::Bool(true);
        }
        if let Some(cursor) = cursor { payload["cursor"] = json!(cursor); }
        Intent::new(OP_SESSION_LIST, json!({}), payload, 2)
    }

    pub fn list_projects_intent(&self, cursor: Option<&str>) -> Intent {
        Intent::new(OP_PROJECT_LIST, json!({}), json!({"cursor": cursor}), 2)
    }

    pub fn ensure_project_intent(path: &str) -> Result<Intent, String> {
        let path = path.trim().trim_matches('"').trim_matches('\'');
        if path.is_empty() || path == "." {
            return Err("Пустой путь и '.' не открывают проект и не подменяют каталог без проекта.".into());
        }
        Ok(Intent::new("project.ensure", json!({}), json!({"path": path}), 1))
    }

    pub fn create_project_intent(parent: &str, name: &str) -> Result<Intent, String> {
        let parent = parent.trim();
        let name = name.trim();
        if parent.is_empty() || name.is_empty() {
            return Err("Нужны существующий родительский каталог и имя одного нового каталога.".into());
        }
        if name.contains(['/', '\\']) || name == "." || name == ".." {
            return Err("Имя проекта — один каталог, без вложенного пути.".into());
        }
        Ok(Intent::new(OP_PROJECT_CREATE, json!({}), json!({"parent_path": parent, "name": name}), 2))
    }

    pub fn unbound_session_intent(provider: &str) -> Intent {
        Intent::new("session.create", json!({}), json!({"provider": provider, "project_id": Value::Null}), 2)
    }

    pub fn bound_session_intent(provider: &str, project_id: &str) -> Intent {
        Intent::new("session.create", json!({}), json!({"provider": provider, "project_id": project_id}), 1)
    }

    pub fn stage_attachment(&mut self, session: &str, path: &str) -> Result<Intent, String> {
        let path = path.trim().trim_matches('"');
        if path.is_empty() || path == "." || path.ends_with(['/', '\\']) {
            return Err("Нужен путь к одному файлу. Каталог и соседние файлы не читаются.".into());
        }
        let name = path.rsplit(['/', '\\']).next().unwrap_or(path).to_string();
        self.attachments.entry(session.to_string()).or_default().push(AttachmentChip {
            id: String::new(),
            name,
            revision: 0,
            sha256: String::new(),
            mime: String::new(),
            size_bytes: 0,
            origin: "explicit_user_file".into(),
            state: "chosen".into(),
            note: "Выбран. Host ещё не принял файл.".into(),
        });
        Ok(Intent::new(OP_ATTACHMENT_PREPARE, json!({"session_id": session}), json!({"path": path}), 2))
    }

    pub fn observe_attachment(&mut self, session: &str, reply: &HostReply) {
        let chips = self.attachments.entry(session.to_string()).or_default();
        let chip = chips.iter_mut().rev().find(|chip| chip.state == "chosen" || chip.state == "failed");
        let Some(chip) = chip else { return; };
        if reply.outcome != "accepted" {
            chip.state = "failed".into();
            chip.note = format!("Файл не подготовлен ({}); черновик сохранён", reply.code);
            return;
        }
        let result = &reply.result;
        chip.id = result.get("id").and_then(Value::as_str).unwrap_or("").to_string();
        chip.revision = result.get("revision").and_then(Value::as_u64).unwrap_or(0);
        chip.sha256 = result.get("sha256").and_then(Value::as_str).unwrap_or("").to_string();
        chip.mime = result.get("mime").and_then(Value::as_str).unwrap_or("").to_string();
        chip.size_bytes = result.get("size_bytes").and_then(Value::as_u64).unwrap_or(0);
        chip.origin = result.get("origin").and_then(Value::as_str).unwrap_or("explicit_user_file").to_string();
        if chip.id.is_empty() || chip.sha256.is_empty() {
            chip.state = "failed".into();
            chip.note = "Ответ prepare без id или sha256; файл не считается прикреплённым.".into();
            return;
        }
        chip.state = "staged".into();
        chip.note = "Ссылка host. Это не доставка native и не чтение соседних каталогов.".into();
    }

    pub fn detach_attachment(&mut self, session: &str, id: &str) -> Result<Intent, String> {
        let chips = self.attachments.entry(session.to_string()).or_default();
        let Some(chip) = chips.iter().find(|chip| chip.id == id) else {
            return Err("Вложение не найдено.".into());
        };
        let revision = chip.revision;
        chips.retain(|chip| chip.id != id);
        Ok(Intent::new(OP_ATTACHMENT_REMOVE, json!({"session_id": session}), json!({"id": id, "revision": revision}), 2))
    }

    pub fn attachment_blocks_send(&self, session: &str) -> Option<String> {
        let chips = self.attachments.get(session)?;
        if chips.is_empty() { return None; }
        if chips.iter().any(|chip| chip.state != "staged") {
            return Some("Есть неподготовленное вложение. Отправка не выкидывает файл и не шлёт голый текст вместо него. Черновик сохранён.".into());
        }
        None
    }

    pub fn capture_send(&mut self, session: &str, text: &str, config_revision: u64) -> Result<SendCapture, String> {
        if let Some(block) = self.attachment_blocks_send(session) {
            return Err(block);
        }
        let unsupported = self.attachments.get(session).is_some_and(|chips| {
            chips.iter().any(|chip| chip.state == "staged" && chip.mime == "unsupported")
        });
        if unsupported {
            return Err("Тип вложения не поддержан этим native. Отправка остановлена, черновик сохранён.".into());
        }
        let refs = self.attachments.get(session).into_iter().flatten().map(|chip| json!({
            "id": chip.id,
            "revision": chip.revision,
            "sha256": chip.sha256,
            "name": chip.name,
            "mime": chip.mime,
            "size_bytes": chip.size_bytes,
            "origin": chip.origin,
        })).collect::<Vec<_>>();
        let capture = SendCapture {
            session_id: session.to_string(),
            text: text.to_string(),
            edit_id: self.edit_id(session),
            draft_revision: self.composers.get(session).map(|row| row.host_revision).unwrap_or(0),
            config_revision,
            attachment_refs: refs,
        };
        Ok(capture)
    }

    pub fn remember_send(&mut self, request_id: String, capture: SendCapture) {
        self.tickets.insert(request_id.clone(), Ticket {
            session_id: capture.session_id.clone(),
            generation: 0,
            edit_id: capture.edit_id,
            text: capture.text.clone(),
        });
        self.sends.insert(request_id, capture);
    }

    pub fn send_target(&self, request_id: &str) -> Option<&str> {
        self.sends.get(request_id).map(|capture| capture.session_id.as_str())
    }

    /// Acceptance clears only the captured session when its composer is still that edit.
    pub fn observe_send(&mut self, reply: &HostReply) -> Option<String> {
        let capture = self.sends.remove(&reply.request_id)?;
        let _ = self.tickets.remove(&reply.request_id);
        if reply.outcome != "accepted" {
            self.last_notice = if reply.outcome == "unknown" {
                format!("Исход отправки неизвестен ({}); повтора нет, черновик сохранён", reply.code)
            } else {
                format!("Отправка не принята ({}); черновик сохранён", reply.code)
            };
            self.sends.insert(reply.request_id.clone(), capture);
            return None;
        }
        let row = self.composers.entry(capture.session_id.clone()).or_default();
        if row.edit_id == capture.edit_id && row.text == capture.text {
            row.text.clear();
            row.edit_id = row.edit_id.saturating_add(1);
            self.attachments.remove(&capture.session_id);
        }
        Some(capture.session_id)
    }

    pub fn request_model(&mut self, session: &str, model: &str, effort: &str) -> Result<Intent, String> {
        let face = self.config.entry(session.to_string()).or_default();
        if face.known && !face.models.iter().any(|id| id == model) {
            return Err("Модели нет в выданном каталоге. Прошлая подпись хода не меняется.".into());
        }
        face.requested_model = model.to_string();
        face.requested_effort = effort.to_string();
        face.pending = true;
        Ok(Intent::new(
            "chat.config",
            json!({"session_id": session}),
            json!({"model": model, "effort": effort, "expected_config_revision": 0}),
            1,
        ))
    }

    pub fn observe_config(&mut self, session: &str, reply: &HostReply) {
        let face = self.config.entry(session.to_string()).or_default();
        if reply.outcome != "accepted" {
            face.pending = false;
            self.last_notice = format!("Параметры не приняты ({}); прежние effective сохранены", reply.code);
            return;
        }
        if let Some(value) = reply.result.get("effective_model").and_then(Value::as_str) {
            face.effective_model = value.to_string();
        }
        if let Some(value) = reply.result.get("effective_effort").and_then(Value::as_str) {
            face.effective_effort = value.to_string();
        }
        if let Some(value) = reply.result.get("effective_mode").and_then(Value::as_str) {
            face.effective_mode = value.to_string();
        }
        face.pending = reply.result.get("pending").and_then(Value::as_bool).unwrap_or(false);
        face.known = true;
        if let Some(models) = reply.result.get("models").and_then(Value::as_array) {
            face.models = models.iter().filter_map(|m| m.get("id").and_then(Value::as_str).map(str::to_string)).collect();
        }
    }

    pub fn set_commands(&mut self, session: &str, status: &str, commands: Vec<NativeCommandRow>) {
        self.commands.insert(session.to_string(), CommandFace { status: status.into(), commands });
    }

    pub fn completion_insert(&self, session: &str, command_id: &str) -> Option<String> {
        let face = self.commands.get(session)?;
        let row = face.commands.iter().find(|row| row.id == command_id && row.supported)?;
        Some(format!("/{} ", row.name))
    }

    pub fn native_submit(&self, session: &str, text: &str) -> Result<Option<Intent>, String> {
        let Some(name) = text.trim().strip_prefix('/') else { return Ok(None); };
        let mut parts = name.splitn(2, char::is_whitespace);
        let command = parts.next().unwrap_or("");
        let arguments = parts.next().unwrap_or("").trim();
        if fractal_command(command) { return Ok(None); }
        let Some(face) = self.commands.get(session) else {
            return Err("Каталог native-команд не получен. Команда не выполнена, черновик сохранён.".into());
        };
        if face.status != "available" {
            return Err(format!(
                "Каталог команд: {}. Пустой список не значит, что команд нет. Черновик сохранён.",
                if face.status.is_empty() { "unknown" } else { face.status.as_str() }
            ));
        }
        let Some(row) = face.commands.iter().find(|row| row.id == command || row.name == command) else {
            return Err("Команды нет в native-каталоге этой сессии. Черновик сохранён.".into());
        };
        if !row.supported {
            return Err(format!(
                "Команда не поддержана{}. Черновик сохранён.",
                if row.reason.is_empty() { String::new() } else { format!(": {}", row.reason) }
            ));
        }
        Ok(Some(Intent::new(
            OP_NATIVE_COMMAND,
            json!({"session_id": session}),
            json!({"command_id": row.id, "arguments": arguments, "expected_config_revision": 0}),
            2,
        )))
    }

    pub fn next_history(&mut self, session: &str) -> Option<Intent> {
        let read = self.history.entry(session.to_string()).or_default();
        if read.inflight.is_some() || read.complete || read.hold || read.bytes >= HISTORY_BYTE_CAP {
            return None;
        }
        let cursor = read.next.clone();
        let generation = read.generation;
        let mut payload = json!({});
        if let Some(cursor) = cursor {
            payload["cursor"] = cursor;
        }
        let request_hint = format!("hist-{session}-{generation}-{}", read.started);
        read.started = true;
        read.inflight = Some(request_hint);
        Some(Intent::new("history.page", json!({"session_id": session}), payload, 1))
    }

    pub fn clear_history_inflight(&mut self, session: &str) {
        if let Some(read) = self.history.get_mut(session) {
            read.inflight = None;
        }
    }

    pub fn arm_history(&mut self, request_id: &str, session: &str) {
        let generation = self.history.entry(session.to_string()).or_default().generation;
        if let Some(read) = self.history.get_mut(session) {
            read.inflight = Some(request_id.to_string());
        }
        self.tickets.insert(request_id.to_string(), Ticket {
            session_id: session.to_string(),
            generation,
            edit_id: 0,
            text: String::new(),
        });
    }

    pub fn cancel_history(&mut self, session: &str) {
        if let Some(read) = self.history.get_mut(session) {
            read.generation = read.generation.saturating_add(1);
            read.inflight = None;
            read.next = None;
        }
    }

    pub fn observe_history(&mut self, reply: &HostReply) -> Result<(), String> {
        let Some(ticket) = self.tickets.remove(&reply.request_id) else {
            return Err("history reply without a live read ticket".into());
        };
        let read = self.history.entry(ticket.session_id.clone()).or_default();
        if read.inflight.as_deref() == Some(reply.request_id.as_str()) {
            read.inflight = None;
        }
        if ticket.generation != read.generation {
            return Ok(());
        }
        if reply.outcome != "accepted" {
            if reply.code == "stale_cursor" {
                if let Some(index) = reply.result.get("index").and_then(Value::as_u64).map(|v| v as usize) {
                    read.messages.remove(&index);
                } else {
                    read.messages.clear();
                }
                read.next = None;
                read.complete = false;
                read.hold = false;
                read.note = "Курсор истории устарел. Повторяется чтение этого места, ход модели не повторяется.".into();
            } else {
                read.hold = true;
                read.note = format!("Чтение истории остановлено ({}); ход модели не повторяется", reply.code);
            }
            return Err(read.note.clone());
        }
        let fragments = reply.result.get("fragments").and_then(Value::as_array).ok_or("history.page: нет fragments")?;
        let complete = reply.result.get("complete").and_then(Value::as_bool).ok_or("history.page: нет complete")?;
        for fragment in fragments {
            let index = fragment.get("index").and_then(Value::as_u64).ok_or("fragment.index")? as usize;
            let sha = fragment.get("body_sha256").and_then(Value::as_str).unwrap_or("").to_string();
            let offset = fragment.get("body_offset").and_then(Value::as_u64).unwrap_or(0) as usize;
            let total = fragment.get("body_total_bytes").and_then(Value::as_u64).unwrap_or(0) as usize;
            let piece = fragment.get("body").and_then(Value::as_str).unwrap_or("");
            let message_complete = fragment.get("message_complete").and_then(Value::as_bool).unwrap_or(false);
            let entry = read.messages.entry(index).or_default();
            if !entry.sha.is_empty() && entry.sha != sha {
                *entry = Assembled::default();
                read.note = "Тело сообщения сменилось. Старые и новые фрагменты не склеиваются.".into();
            }
            if entry.body.len() != offset && !entry.body.is_empty() {
                entry.body.clear();
                entry.covered = 0;
            }
            if entry.body.len() == offset {
                entry.body.push_str(piece);
                entry.covered = entry.body.len();
            }
            entry.message_id = fragment.get("message_id").and_then(Value::as_str).unwrap_or("").to_string();
            entry.role = fragment.get("role").and_then(Value::as_str).unwrap_or("").to_string();
            entry.author = fragment.get("author").and_then(Value::as_str).unwrap_or("").to_string();
            entry.status = fragment.get("status").and_then(Value::as_str).unwrap_or("").to_string();
            entry.meta = fragment.get("meta").and_then(Value::as_str).unwrap_or("").to_string();
            entry.sha = sha;
            entry.total = total;
            entry.complete = message_complete && entry.covered == total;
            read.bytes = read.bytes.saturating_add(piece.len());
        }
        read.next = if reply.result.get("next").is_some_and(|v| !v.is_null()) {
            Some(reply.result.get("next").cloned().unwrap_or(Value::Null))
        } else {
            None
        };
        read.complete = complete && read.bytes < HISTORY_BYTE_CAP;
        if read.bytes >= HISTORY_BYTE_CAP {
            read.complete = false;
            read.next = None;
            read.note = "Чтение остановлено на пределе окна. Уже полученный текст сохранён.".into();
        }
        Ok(())
    }

    pub fn history_entries(&self, session: &str) -> Vec<HistoryEntry> {
        let Some(read) = self.history.get(session) else { return Vec::new(); };
        read.messages.iter().map(|(index, msg)| HistoryEntry {
            index: *index,
            message_id: msg.message_id.clone(),
            role: msg.role.clone(),
            author: msg.author.clone(),
            status: msg.status.clone(),
            body: msg.body.clone(),
            complete: msg.complete,
        }).collect()
    }

    pub fn history_body(&self, session: &str, message_id: &str) -> Option<&str> {
        let read = self.history.get(session)?;
        read.messages.values().find(|msg| msg.message_id == message_id).map(|msg| msg.body.as_str())
    }

    pub fn history_complete_body(&self, session: &str, message_id: &str) -> Option<&str> {
        let read = self.history.get(session)?;
        read.messages.values().find(|msg| msg.message_id == message_id && msg.complete).map(|msg| msg.body.as_str())
    }

    pub fn history_note(&self, session: &str) -> &str {
        self.history.get(session).map(|read| read.note.as_str()).unwrap_or("")
    }

    pub fn accept_activity_page(&mut self, result: &Value, append: bool) -> Result<(), String> {
        let items = result.get("items").and_then(Value::as_array).ok_or("activity.page: нет items")?;
        let complete = result.get("complete").and_then(Value::as_bool).ok_or("activity.page: нет complete")?;
        if !append { self.activity.clear(); }
        for item in items {
            let id = item.get("id").and_then(Value::as_str).unwrap_or("").to_string();
            if id.is_empty() { return Err("activity.page: пустой id".into()); }
            if self.activity.iter().any(|row| row.id == id) { continue; }
            self.activity.push(ActivityRow {
                id,
                parent_id: item.get("parent_id").and_then(Value::as_str).unwrap_or("").to_string(),
                session_id: item.get("session_id").and_then(Value::as_str).unwrap_or("").to_string(),
                work_id: item.get("work_id").and_then(Value::as_str).unwrap_or("").to_string(),
                attempt_id: item.get("attempt_id").and_then(Value::as_str).unwrap_or("").to_string(),
                actor_id: item.get("actor_id").and_then(Value::as_str).unwrap_or("").to_string(),
                phase: item.get("phase").and_then(Value::as_str).unwrap_or("").to_string(),
                outcome: item.get("outcome").and_then(Value::as_str).unwrap_or("").to_string(),
                source: item.get("source").and_then(Value::as_str).unwrap_or("").to_string(),
                observed_at: item.get("observed_at").and_then(Value::as_u64).unwrap_or(0),
                details_available: item.get("details_available").and_then(Value::as_bool).unwrap_or(false),
            });
        }
        self.activity_complete = complete;
        self.activity_loaded = true;
        self.activity_error.clear();
        Ok(())
    }

    pub fn fail_activity(&mut self, code: &str, message: &str) {
        self.activity_error = format!("activity.page {code}: {message}");
        self.activity_complete = false;
    }

    pub fn activity_was_loaded(&self) -> bool { self.activity_loaded }

    pub fn activity_display_count(&self) -> Option<usize> {
        if self.activity_error.is_empty() && self.activity_loaded && self.activity_complete {
            Some(self.activity.len())
        } else {
            None
        }
    }

    /// Opening a background row changes only the side view. It does not move the primary tab or grant anything.
    pub fn open_side(&mut self, session_id: &str) {
        if !session_id.is_empty() {
            self.side_session = Some(session_id.to_string());
        }
    }

    fn set_recovery(&mut self, session: &str, face: RecoveryFace) {
        self.recovery.insert(session.to_string(), face);
    }

    pub fn recovery_offer(&self, session: &str, in_flight: bool, saw_unknown_message: bool) -> RecoveryOffer {
        if in_flight {
            return RecoveryOffer::Reattach;
        }
        if let Some(face) = self.recovery.get(session) {
            if face.known && (face.state == "running" || face.can_reattach) && face.state != "interrupted" {
                return RecoveryOffer::Reattach;
            }
            if face.known && face.state == "interrupted" && face.can_continue && !face.continuation_kind.is_empty() {
                return RecoveryOffer::Continue;
            }
            if face.known && (face.state == "unknown" || face.state.is_empty()) {
                return RecoveryOffer::Reconcile;
            }
        }
        if saw_unknown_message { RecoveryOffer::Reconcile } else { RecoveryOffer::Idle }
    }

    pub fn confirm_continue(&self, session: &str) -> Result<Intent, String> {
        if self.recovery_offer(session, false, false) != RecoveryOffer::Continue {
            return Err("Продолжение не предлагается. Unknown и живой ход не отправляются заново.".into());
        }
        let face = self.recovery.get(session).ok_or("Нет recovery view")?;
        Ok(Intent::new(
            OP_SESSION_CONTINUE,
            json!({"session_id": session}),
            json!({"basis_revision": face.basis_revision, "kind": face.continuation_kind}),
            2,
        ))
    }

    pub fn observe_inspect(&mut self, session: &str, reply: &HostReply) -> Result<(), String> {
        if reply.outcome != "accepted" {
            self.last_notice = format!("session.inspect {0}: {1}", reply.code, reply.message);
            return Err(self.last_notice.clone());
        }
        let summary = reply.result.get("summary").cloned().unwrap_or(Value::Null);
        if summary.get("id").and_then(Value::as_str) != Some(session) && summary.get("id").is_some() {
            return Err("session.inspect относится к другой сессии".into());
        }
        if let Some(text) = reply.result.get("draft").and_then(Value::as_str) {
            let revision = reply.result.get("draft_revision").and_then(Value::as_u64).unwrap_or(0);
            self.bind_host_draft(session, text, revision);
        }
        if let Some(config) = reply.result.get("config") {
            let face = self.config.entry(session.to_string()).or_default();
            face.requested_model = config.get("requested_model").and_then(Value::as_str).unwrap_or("").to_string();
            face.requested_effort = config.get("requested_effort").and_then(Value::as_str).unwrap_or("").to_string();
            face.requested_mode = config.get("requested_mode").and_then(Value::as_str).unwrap_or("").to_string();
            face.effective_model = config.get("effective_model").and_then(Value::as_str).unwrap_or("").to_string();
            face.effective_effort = config.get("effective_effort").and_then(Value::as_str).unwrap_or("").to_string();
            face.effective_mode = config.get("effective_mode").and_then(Value::as_str).unwrap_or("").to_string();
            face.pending = config.get("pending").and_then(Value::as_bool).unwrap_or(false);
            face.known = true;
            if let Some(models) = config.get("models").and_then(Value::as_array) {
                face.models = models.iter().filter_map(|m| m.get("id").and_then(Value::as_str).map(str::to_string)).collect();
            }
        }
        if let Some(status) = reply.result.get("commands_status").and_then(Value::as_str) {
            let commands = reply.result.get("commands").and_then(Value::as_array).map(|rows| {
                rows.iter().filter_map(|row| {
                    let id = row.get("id").and_then(Value::as_str)?.to_string();
                    Some(NativeCommandRow {
                        id,
                        name: row.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                        description: row.get("description").and_then(Value::as_str).unwrap_or("").to_string(),
                        supported: row.get("supported").and_then(Value::as_bool).unwrap_or(false),
                        reason: row.get("reason").and_then(Value::as_str).unwrap_or("").to_string(),
                    })
                }).collect()
            }).unwrap_or_default();
            self.set_commands(session, status, commands);
        }
        if let Some(recovery) = reply.result.get("recovery") {
            self.recovery.insert(session.to_string(), RecoveryFace {
                state: recovery.get("state").and_then(Value::as_str).unwrap_or("").to_string(),
                reason: recovery.get("reason").and_then(Value::as_str).unwrap_or("").to_string(),
                can_reattach: recovery.get("can_reattach").and_then(Value::as_bool).unwrap_or(false),
                can_continue: recovery.get("can_continue").and_then(Value::as_bool).unwrap_or(false),
                continuation_kind: recovery.get("continuation_kind").and_then(Value::as_str).unwrap_or("").to_string(),
                basis_revision: recovery.get("basis_revision").and_then(Value::as_u64).unwrap_or(0),
                known: true,
            });
        }
        Ok(())
    }

    pub fn viewer_save_intent(&self, project_id: Option<&str>) -> Intent {
        Intent::new(OP_VIEWER_SAVE, json!({}), json!({
            "open_sessions": self.open_tabs,
            "selected_session": self.selected,
            "selected_project": project_id,
            "expected_revision": self.view_revision,
        }), 2)
    }

    pub fn permission_choice(options: &[(String, String)], picked: &str) -> Result<String, String> {
        options.iter().find(|(id, _)| id == picked).map(|(id, _)| id.clone())
            .ok_or_else(|| "Такого варианта разрешения host не предлагал. Первый пункт и подпись не подставляются.".into())
    }
}

fn fractal_command(command: &str) -> bool {
    matches!(
        command,
        "help" | "?" | "new" | "project" | "provider" | "session" | "sessions"
            | "model" | "effort" | "stop" | "compact" | "work" | "revoke" | "clear"
    )
}

pub fn tool_key(session_id: &str, message_id: &str) -> String {
    format!("{session_id} {message_id}")
}

pub fn bounded_tool_text(text: &str) -> String {
    let count = text.chars().count();
    if count <= TOOL_PREVIEW_CHARS {
        return text.to_string();
    }
    let mut out: String = text.chars().take(TOOL_PREVIEW_CHARS).collect();
    out.push_str(&format!("\n… превью {TOOL_PREVIEW_CHARS} из {count} символов; полный текст в чтении history"));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::collections::HashMap;

    fn reply(id: &str, op: &str, outcome: &str, code: &str, result: Value) -> HostReply {
        HostReply { request_id: id.into(), op: op.into(), outcome: outcome.into(), code: code.into(), message: String::new(), result }
    }

    #[test]
    fn snapshot_headers_are_not_a_complete_session_count() {
        let mut desk = Desk::new();
        assert!(desk.session_display_count().is_none());
        assert!(!desk.snapshot_is_full_catalogue());
        desk.fail_session_page("unavailable", "host не отдал страницу");
        assert!(desk.sessions.is_empty());
        assert!(desk.session_display_count().is_none());
        assert!(!desk.session_error.is_empty());
        let page = json!({
            "items": [{"id": "sess-old", "project_id": null, "title": "Старая", "provider": "grok", "recovery_state": "idle", "message_count": 3}],
            "next": null, "complete": false, "revision": 4
        });
        desk.accept_session_page(&page, false).unwrap();
        assert!(desk.session_display_count().is_none());
        assert_eq!(desk.sessions.len(), 1);
        desk.fail_session_page("stale_cursor", "повторите чтение");
        assert_eq!(desk.sessions.len(), 1, "ошибка не превращает удержанный список в ноль");
        assert!(!desk.session_complete);
    }

    #[test]
    fn history_assembles_unicode_and_stale_cursor_does_not_send() {
        let mut desk = Desk::new();
        let intent = desk.next_history("sess-a").unwrap();
        assert_eq!(intent.op, "history.page");
        assert!(admit(&intent, 1).is_ok());
        desk.arm_history("read-1", "sess-a");
        let first = json!({
            "session_id": "sess-a",
            "fragments": [{
                "index": 0, "message_id": "msg-1", "role": "assistant", "author": "GROK",
                "status": "complete", "meta": "", "updated_at": 1,
                "body_sha256": "abc", "body_offset": 0, "body_total_bytes": "Привет🙂".len(),
                "body": "При", "message_complete": false
            }],
            "next": {"index": 0, "offset": "При".len(), "message_id": "msg-1", "body_sha256": "abc"},
            "complete": false
        });
        desk.observe_history(&reply("read-1", "history.page", "accepted", "ok", first)).unwrap();
        let again = desk.next_history("sess-a").unwrap();
        assert!(again.payload.get("cursor").is_some());
        desk.arm_history("read-2", "sess-a");
        let second = json!({
            "session_id": "sess-a",
            "fragments": [{
                "index": 0, "message_id": "msg-1", "role": "assistant", "author": "GROK",
                "status": "complete", "meta": "", "updated_at": 1,
                "body_sha256": "abc", "body_offset": "При".len(), "body_total_bytes": "Привет🙂".len(),
                "body": "вет🙂", "message_complete": true
            }],
            "next": null, "complete": true
        });
        desk.observe_history(&reply("read-2", "history.page", "accepted", "ok", second)).unwrap();
        assert_eq!(desk.history_complete_body("sess-a", "msg-1"), Some("Привет🙂"));
        desk.arm_history("read-3", "sess-a");
        let stale = reply("read-3", "history.page", "rejected", "stale_cursor", json!({"index": 0}));
        assert!(desk.observe_history(&stale).is_err());
        assert!(desk.history_body("sess-a", "msg-1").is_none());
        assert!(desk.sends.is_empty());
        assert!(!desk.history_note("sess-a").contains("отправ"));
    }

    #[test]
    fn late_history_page_for_a_cancelled_generation_does_not_land_on_b() {
        let mut desk = Desk::new();
        let _ = desk.next_history("sess-a");
        desk.arm_history("read-a", "sess-a");
        desk.cancel_history("sess-a");
        let page = json!({
            "session_id": "sess-a", "fragments": [{
                "index": 0, "message_id": "msg-a", "role": "you", "author": "ВЫ",
                "status": "complete", "meta": "", "body_sha256": "z", "body_offset": 0,
                "body_total_bytes": 1, "body": "A", "message_complete": true
            }], "next": null, "complete": true
        });
        desk.observe_history(&reply("read-a", "history.page", "accepted", "ok", page)).unwrap();
        assert!(desk.history_body("sess-a", "msg-a").is_none());
        assert!(desk.history_body("sess-b", "msg-a").is_none());
    }

    #[test]
    fn drafts_stay_on_their_session_when_ack_is_late() {
        let mut desk = Desk::new();
        desk.set_composer("A", "альфа".into());
        let first = desk.edit_id("A");
        desk.note_draft_send("ack-a".into(), "A", "альфа");
        desk.select_local("B");
        desk.set_composer("B", "бета".into());
        desk.set_composer("A", "альфа!".into());
        let late = reply("ack-a", "draft.set", "accepted", "ok", json!({
            "session_id": "A", "draft_revision": 3, "client_edit_id": first, "cleared": true
        }));
        assert!(!desk.observe_draft_ack(&late));
        assert_eq!(desk.composer("A"), Some("альфа!"));
        assert_eq!(desk.composer("B"), Some("бета"));
        assert_eq!(desk.selected.as_deref(), Some("B"));
    }

    #[test]
    fn send_keeps_the_session_captured_at_the_gesture() {
        let mut desk = Desk::new();
        desk.set_composer("A", "ход A".into());
        let capture = desk.capture_send("A", "ход A", 7).unwrap();
        desk.remember_send("send-a".into(), capture);
        desk.select_local("B");
        desk.set_composer("B", "ход B".into());
        assert_eq!(desk.send_target("send-a"), Some("A"));
        let rejected = reply("send-a", "chat.send", "rejected", "busy", Value::Null);
        assert!(desk.observe_send(&rejected).is_none());
        assert_eq!(desk.composer("A"), Some("ход A"));
        assert_eq!(desk.composer("B"), Some("ход B"));
        let capture = desk.capture_send("A", "ход A", 7).unwrap();
        desk.remember_send("send-a2".into(), capture);
        desk.observe_send(&reply("send-a2", "chat.send", "accepted", "ok", json!({"attempt_id": "t1"}))).unwrap();
        assert_eq!(desk.composer("A"), Some(""));
        assert_eq!(desk.composer("B"), Some("ход B"));
    }

    #[test]
    fn host_draft_does_not_replace_a_newer_local_edit() {
        let mut desk = Desk::new();
        desk.bind_host_draft("A", "сохранённый", 1);
        desk.set_composer("A", "новый ввод".into());
        desk.bind_host_draft("A", "сохранённый", 2);
        assert_eq!(desk.composer("A"), Some("новый ввод"));
    }

    #[test]
    fn composer_overlay_is_per_session() {
        let mut local = HashMap::new();
        local.insert("A".into(), "черновик A".into());
        assert_eq!(Desk::composer_text(&local, "A", "старый A"), "черновик A");
        assert_eq!(Desk::composer_text(&local, "B", "черновик B"), "черновик B");
    }

    #[test]
    fn no_project_is_not_dot_and_create_keeps_its_name_on_paper() {
        let ensure = Desk::ensure_project_intent(".").unwrap_err();
        assert!(ensure.contains("'.'"));
        let unbound = Desk::unbound_session_intent("grok");
        assert_eq!(unbound.protocol_min, 2);
        assert!(unbound.payload.get("project_id").unwrap().is_null());
        assert!(admit(&unbound, 1).is_err());
        assert!(admit(&unbound, 2).is_ok());
        let created = Desk::create_project_intent(r"C:\work\parent", "новый проект").unwrap();
        assert_eq!(created.op, OP_PROJECT_CREATE);
        assert_eq!(created.payload["name"], json!("новый проект"));
        assert!(Desk::create_project_intent(r"C:\work", r"a\b").is_err());
        assert!(admit(&Desk::list_projects_intent(None), 1).is_err());
        assert!(admit(&Desk::list_sessions_intent(None, None), 2).is_ok());
    }

    #[test]
    fn attachment_chip_is_not_delivery_and_failure_keeps_the_draft() {
        let mut desk = Desk::new();
        desk.set_composer("A", "смотри файл".into());
        let intent = desk.stage_attachment("A", r"C:\work\заметка.txt").unwrap();
        assert!(admit(&intent, 1).is_err());
        assert_eq!(desk.attachments["A"][0].state, "chosen");
        assert!(desk.capture_send("A", "смотри файл", 1).is_err());
        assert_eq!(desk.composer("A"), Some("смотри файл"));
        desk.observe_attachment("A", &reply("prep", OP_ATTACHMENT_PREPARE, "rejected", "missing", Value::Null));
        assert_eq!(desk.attachments["A"][0].state, "failed");
        assert!(desk.capture_send("A", "смотри файл", 1).is_err());
        desk.attachments.get_mut("A").unwrap().clear();
        desk.stage_attachment("A", r"C:\work\заметка.txt").unwrap();
        desk.observe_attachment("A", &reply("prep2", OP_ATTACHMENT_PREPARE, "accepted", "ok", json!({
            "id": "att-1", "revision": 2, "sha256": "abc", "name": "заметка.txt",
            "mime": "text/plain", "size_bytes": 12, "origin": "explicit_user_file"
        })));
        assert_eq!(desk.attachments["A"][0].state, "staged");
        assert!(!desk.attachments["A"][0].note.contains("достав"));
        let capture = desk.capture_send("A", "смотри файл", 4).unwrap();
        assert_eq!(capture.attachment_refs[0]["id"], "att-1");
        assert_eq!(capture.attachment_refs[0]["revision"], 2);
        let mut blocked = Desk::new();
        blocked.stage_attachment("A", r"C:\work\picture.png").unwrap();
        blocked.attachments.get_mut("A").unwrap()[0].state = "staged".into();
        blocked.attachments.get_mut("A").unwrap()[0].mime = "unsupported".into();
        blocked.attachments.get_mut("A").unwrap()[0].id = "att-x".into();
        blocked.attachments.get_mut("A").unwrap()[0].sha256 = "ff".into();
        assert!(blocked.capture_send("A", "текст", 1).unwrap_err().contains("не поддержан"));
    }

    #[test]
    fn config_pending_does_not_rewrite_the_previous_turn_label() {
        let mut desk = Desk::new();
        let face = desk.config.entry("A".into()).or_default();
        face.effective_model = "старая".into();
        face.past_turn_label = "ход: старая".into();
        face.known = true;
        face.models = vec!["старая".into(), "новая".into()];
        desk.request_model("A", "новая", "xhigh").unwrap();
        assert_eq!(desk.config["A"].past_turn_label, "ход: старая");
        assert!(desk.config["A"].pending);
        assert_eq!(desk.config["A"].effective_model, "старая");
        assert!(desk.request_model("A", "нет-такой", "xhigh").is_err());
        desk.observe_config("A", &reply("cfg", "chat.config", "accepted", "ok", json!({
            "effective_model": "новая", "effective_effort": "xhigh", "pending": false,
            "models": [{"id": "новая"}]
        })));
        assert_eq!(desk.config["A"].effective_model, "новая");
        assert_eq!(desk.config["A"].past_turn_label, "ход: старая");
        assert!(!desk.config["A"].pending);
    }

    #[test]
    fn native_completion_does_not_execute_and_unknown_catalogue_keeps_the_draft() {
        let mut desk = Desk::new();
        desk.set_composer("A", "/".into());
        desk.set_commands("A", "unknown", Vec::new());
        assert!(desk.native_submit("A", "/compact-now").is_err());
        assert_eq!(desk.composer("A"), Some("/"));
        desk.set_commands("A", "available", vec![NativeCommandRow {
            id: "cmd-compact".into(), name: "compact".into(), description: "native".into(),
            supported: true, reason: String::new(),
        }]);
        assert_eq!(desk.completion_insert("A", "cmd-compact").as_deref(), Some("/compact "));
        assert!(desk.sends.is_empty());
        let intent = desk.native_submit("A", "/compact now").unwrap().unwrap();
        assert_eq!(intent.op, OP_NATIVE_COMMAND);
        assert_eq!(intent.payload["command_id"], "cmd-compact");
        assert!(admit(&intent, 1).is_err());
        assert!(desk.native_submit("A", "/help").unwrap().is_none());
        desk.set_commands("A", "unsupported", Vec::new());
        assert!(desk.native_submit("A", "/compact").unwrap_err().contains("unsupported"));
    }

    #[test]
    fn permission_choice_is_the_exact_offered_id() {
        let options = vec![
            ("opt-always".into(), "allow_always".into()),
            ("opt-cancel".into(), "cancel_turn".into()),
            ("opt-once".into(), "allow_once".into()),
        ];
        assert_eq!(Desk::permission_choice(&options, "opt-cancel").unwrap(), "opt-cancel");
        assert_eq!(Desk::permission_choice(&options, "opt-always").unwrap(), "opt-always");
        assert!(Desk::permission_choice(&options, "allow-once").is_err());
        assert!(Desk::permission_choice(&options, "opt-once").is_ok());
    }

    #[test]
    fn activity_truncation_is_not_zero_and_the_side_view_is_not_a_new_primary() {
        let mut desk = Desk::new();
        desk.select_local("primary");
        assert!(desk.activity_display_count().is_none());
        desk.accept_activity_page(&json!({
            "items": [{
                "id": "act-1", "parent_id": "act-0", "session_id": "background",
                "work_id": "work-1", "attempt_id": "try-1", "actor_id": "actor-1",
                "phase": "running", "outcome": null, "source": "host",
                "observed_at": 10, "details_available": true
            }],
            "next": "cursor", "complete": false, "revision": 1
        }), false).unwrap();
        assert!(desk.activity_display_count().is_none());
        assert_eq!(desk.activity.len(), 1);
        assert_eq!(desk.activity[0].parent_id, "act-0");
        assert!(desk.activity[0].outcome.is_empty());
        desk.open_side("background");
        assert_eq!(desk.selected.as_deref(), Some("primary"));
        assert_eq!(desk.side_session.as_deref(), Some("background"));
        assert!(desk.sends.is_empty());
        desk.fail_activity("too_large", "страница не поместилась");
        assert_eq!(desk.activity.len(), 1);
        assert!(desk.activity_display_count().is_none());
    }

    #[test]
    fn reopen_reattaches_offers_continue_or_reconciles_without_a_blind_resend() {
        let mut desk = Desk::new();
        assert_eq!(desk.recovery_offer("A", true, false), RecoveryOffer::Reattach);
        assert!(desk.confirm_continue("A").is_err());
        desk.set_recovery("A", RecoveryFace {
            state: "interrupted".into(), can_continue: true, continuation_kind: "fresh_linked".into(),
            basis_revision: 9, known: true, ..RecoveryFace::default()
        });
        assert_eq!(desk.recovery_offer("A", false, false), RecoveryOffer::Continue);
        let intent = desk.confirm_continue("A").unwrap();
        assert_eq!(intent.op, OP_SESSION_CONTINUE);
        assert_eq!(intent.payload["basis_revision"], 9);
        assert_eq!(intent.payload["kind"], "fresh_linked");
        assert!(admit(&intent, 1).is_err());
        desk.set_recovery("A", RecoveryFace { state: "unknown".into(), known: true, ..RecoveryFace::default() });
        assert_eq!(desk.recovery_offer("A", false, false), RecoveryOffer::Reconcile);
        assert!(desk.confirm_continue("A").unwrap_err().contains("не отправляются"));
        assert_eq!(desk.recovery_offer("B", false, true), RecoveryOffer::Reconcile);
    }

    #[test]
    fn closing_a_tab_does_not_drop_the_catalogue_row() {
        let mut desk = Desk::new();
        desk.accept_session_page(&json!({
            "items": [
                {"id": "A", "project_id": "p", "title": "один", "provider": "codex", "recovery_state": "idle"},
                {"id": "B", "project_id": "p", "title": "два", "provider": "dsh", "recovery_state": "running"}
            ],
            "next": null, "complete": true, "revision": 1
        }), false).unwrap();
        desk.select_local("A");
        desk.select_local("B");
        desk.close_local("A");
        assert!(desk.sessions.iter().any(|row| row.id == "A"));
        assert_eq!(desk.session_display_count(), Some(2));
        assert!(!desk.open_tabs.iter().any(|id| id == "A"));
    }

    #[test]
    fn tool_keys_use_the_full_scoped_id() {
        let key = tool_key("session/с пробелом", "tool-call-0123456789");
        assert!(key.contains("session/с пробелом"));
        assert!(key.contains("tool-call-0123456789"));
        assert_ne!(key, "tool-call-01");
        let shown = bounded_tool_text(&"я".repeat(TOOL_PREVIEW_CHARS + 5));
        assert!(shown.contains("превью"));
        assert!(shown.contains("history"));
    }
}
