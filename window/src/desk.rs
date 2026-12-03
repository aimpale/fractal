//! Viewer-side decisions for the frozen P1/P2 contract.
//!
//! The host owns sessions, drafts, files, permissions and native effects.
//! This module remembers presentation, routes replies by request id, and
//! refuses to treat a bounded snapshot as the whole catalogue. It does not
//! invent a second wire: operation names and JSON fields are the frozen
//! contract. A protocol-1 host journals an unknown operation as possibly-sent
//! before rejecting it, so those operations are withheld until protocol >= 2.

use serde_json::{json, Value};
use fractal_execution::model::OutcomeSource;
use fractal_execution::presentation::{AttachmentRef, DraftSetRequest, ChatConfigRequest, NativeCommandRequest, ContinueRequest, RuntimeView};
use std::collections::{BTreeMap, HashMap, HashSet};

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
                | fractal_execution::protocol::OP_SESSION_ARCHIVE_INSPECT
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
    /// None until a snapshot, inspect or draft ack names the revision.
    /// Zero is sent only after that observation, never as a stand-in.
    host_revision: Option<u64>,
    host_text: String,
    dirty: bool,
    saving: Option<String>,
    uncertain: bool,
    background_input_notice: Option<(u64, String)>,
}

fn json_edit_id(value: &Value) -> Option<String> {
    value.as_str().map(str::to_string).or_else(|| value.as_u64().map(|id| id.to_string()))
}

#[derive(Clone, Debug)]
struct PrepareTicket {
    session_id: String,
    local_id: String,
    path: String,
}

#[derive(Clone, Debug)]
struct RemoveTicket {
    session_id: String,
    local_id: String,
}

#[derive(Clone, Debug)]
struct ConfigTicket {
    session_id: String,
    generation: u64,
}

#[derive(Clone, Debug)]
struct PageTicket {
    kind: String,
    generation: u64,
    append: bool,
    /// A poll may refresh the head page without dropping a later page already held.
    retain: bool,
}

#[derive(Clone, Debug)]
struct QueryTicket {
    kind: String,
    session_id: String,
    generation: u64,
}

#[derive(Clone, Debug)]
struct StopTicket {
    session_id: String,
    attempt_id: String,
}

#[derive(Clone, Debug)]
pub struct PermissionFace {
    pub session_id: String,
    pub connection_epoch: u64,
    pub permission_id: String,
    pub title: String,
    pub detail: String,
    /// id, kind, label. Kind selects the meaning; position does not.
    pub options: Vec<(String, String, String)>,
}

#[derive(Clone, Debug)]
pub struct FaceCap {
    pub id: String,
    pub label: String,
    pub supported: bool,
    pub enforcement: String,
    pub reason: String,
}

#[derive(Clone, Debug)]
struct Landmark {
    index: usize,
    message_id: String,
    sha: String,
    offset: usize,
}

#[derive(Clone, Debug)]
pub struct SessionRow {
    pub id: String,
    pub project_id: Option<String>,
    pub title: String,
    pub provider: String,
    pub recovery_state: String,
    pub message_count: Option<u64>,
    pub terminal_id: String,
    pub terminal_alive: bool,
    pub terminal_background: bool,
}

#[derive(Clone, Debug)]
pub struct ProjectRow {
    pub id: String,
    pub name: String,
    pub path: String,
}

#[derive(Clone, Debug)]
pub struct AttachmentChip {
    pub local_id: String,
    pub path: String,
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
    /// Byte offset of `body` inside the durable message. A trimmed window is not the whole body.
    window_start: usize,
    body: String,
    complete: bool,
}

#[derive(Clone, Debug, Default)]
struct HistoryRead {
    generation: u64,
    messages: BTreeMap<usize, Assembled>,
    next: Option<Value>,
    started: bool,
    /// Host said this page walk reached the durable end. Distinct from one body window being whole.
    complete: bool,
    refresh_requested: bool,
    /// User opened an earlier range. Automatic forward reads and tail-follow pause.
    pinned: bool,
    inflight: Option<String>,
    bytes: usize,
    hold: bool,
    note: String,
    landmarks: Vec<Landmark>,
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
    pub request_inflight: bool,
    pub accepted_generation: Option<u64>,
    pub known: bool,
    pub past_turn_label: String,
    pub models: Vec<String>,
    pub revision: Option<u64>,
    pub generation: u64,
    pub modes: Vec<FaceCap>,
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
    pub provider: String,
    pub phase: String,
    pub wait_reason: String,
    pub outcome: String,
    pub source: String,
    pub observed_at: u64,
    pub details_available: bool,
}

impl ActivityRow {
    pub fn from_activity(view: &fractal_execution::presentation::ActivityView) -> Self {
        Self {
            id: view.id.clone(),
            parent_id: view.parent_id.clone().unwrap_or_default(),
            session_id: view.session_id.clone().unwrap_or_default(),
            work_id: view.work_id.clone().unwrap_or_default(),
            attempt_id: view.attempt_id.clone().unwrap_or_default(),
            actor_id: view.actor_id.clone().unwrap_or_default(),
            provider: view.provider.clone().unwrap_or_default(),
            phase: view.phase.clone(),
            wait_reason: view.wait_reason.clone().unwrap_or_default(),
            outcome: view.outcome.clone().unwrap_or_default(),
            source: view.source.clone(),
            observed_at: view.observed_at,
            details_available: view.details_available,
        }
    }
}

fn activity_phase_label(phase: &str) -> &str {
    match phase {
        "assignment_accepted" => "поручение принято",
        "worker_running" => "процесс запущен",
        "native_accepted" => "квитанция доставки",
        "output_observed" => "вывод замечен",
        "result_ready" => "результат записан",
        "continuation_terminal" => "продолжение завершено",
        "direct_outcome" => "прямой ответ",
        "issued" => "выдано",
        "failed" => "ошибка",
        "stopped" => "остановлено",
        "stop-requested" => "остановка запрошена",
        "unknown" | "" => "неизвестно",
        "return_sending" => "доставка не подтверждена",
        "return_deferred" => "ожидает возврата",
        other => other,
    }
}

/// Live actor and warm-prepare rows are host observations. They are not worker sessions.
fn activity_is_snapshot(row: &ActivityRow) -> bool {
    row.id.starts_with("actor-") || row.id.starts_with("prepared:")
        || row.source == "host_observed" || row.source == "native_prepare_observed"
        || row.source.contains("snapshot")
}

fn activity_known(value: &str) -> String {
    if value.is_empty() || value == "unknown" { "неизвестно".into() } else { value.to_string() }
}

/// Civil UTC clock for a unix millisecond stamp. The label is a pure function of
/// `at`: a later poll must not move it. Values that are not unix milliseconds
/// stay the original number; zero stays unknown.
fn activity_observed(at: u64) -> String {
    if at == 0 { return "неизвестно".into(); }
    if at < 1_000_000_000_000 { return at.to_string(); }
    let secs = (at / 1000) as i64;
    let millis = (at % 1000) as u32;
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400) as u32;
    let (year, month, day) = civil_from_unix_days(days);
    let hour = tod / 3600;
    let minute = (tod % 3600) / 60;
    let second = tod % 60;
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}.{millis:03} UTC")
}

fn civil_from_unix_days(days: i64) -> (i32, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    (year as i32, month as u32, day)
}

/// One id for the same work in the snapshot and on every activity page.
pub fn activity_public_id(row: &ActivityRow) -> String {
    if activity_is_snapshot(row) {
        return row.id.clone();
    }
    if !row.work_id.is_empty() {
        return format!("work-{}", row.work_id);
    }
    row.id.clone()
}

#[derive(Clone, Debug)]
pub struct ActivityFacts {
    pub id: String,
    pub title: String,
    pub provider: String,
    pub state: String,
    pub mode: String,
    pub body: String,
}

impl ActivityFacts {
    pub fn packed(&self) -> String {
        format!("{}\u{1f}{}\u{1f}{}", self.provider, self.state, self.mode)
    }
}

/// Public facts only: phase, event, producer/time, terminal outcome.
/// Result text, permission prompts and session bodies are not fields of this row.
pub fn activity_facts(row: &ActivityRow) -> ActivityFacts {
    let id = activity_public_id(row);
    let phase = activity_phase_label(&row.phase).to_string();
    let event = activity_known(&row.wait_reason);
    let source = activity_known(&row.source);
    let when = activity_observed(row.observed_at);
    let outcome = activity_known(&row.outcome);
    let attempt = activity_known(&row.attempt_id);
    let work = activity_known(&row.work_id);
    let title = if activity_is_snapshot(row) {
        format!("снимок · {phase}")
    } else {
        phase.clone()
    };
    let mut body = format!(
        "фаза {phase}\nсобытие {event}\nисточник {source}\nвремя {when}\nисход {outcome}\nпопытка {attempt}\nработа {work}"
    );
    if !row.session_id.is_empty() {
        body.push_str(&format!("\nадрес сессии {}", row.session_id));
    }
    ActivityFacts {
        id,
        title,
        provider: format!("{source} · {when}"),
        state: outcome,
        mode: event,
        body,
    }
}

/// Title is the host phase. Body is the public fact list, not a second stage.
pub fn activity_caption(row: &ActivityRow) -> (String, String) {
    let facts = activity_facts(row);
    (facts.title, facts.body)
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
    /// Runtime from the same inspect response, not a display-label inference.
    runtime_basis: Option<RuntimeView>,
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
    Failed,
    Stopped,
}

pub struct Desk {
    composers: HashMap<String, Composer>,
    pub sessions: Vec<SessionRow>,
    pub session_complete: bool,
    pub session_revision: u64,
    session_loaded: bool,
    pub session_error: String,
    session_next: Option<String>,
    session_generation: u64,
    pub projects: Vec<ProjectRow>,
    pub project_complete: bool,
    project_loaded: bool,
    pub project_error: String,
    project_next: Option<String>,
    project_revision: u64,
    project_generation: u64,
    pub selected: Option<String>,
    pub selected_project: Option<String>,
    pub side_session: Option<String>,
    pub side_body: String,
    side_summary: String,
    pub side_reason: String,
    side_generation: u64,
    pub side_open: bool,
    pub side_work: Option<String>,
    pub side_title: String,
    pub side_meta: String,
    pub side_mode: String,
    pub side_input_enabled: bool,
    activity_filter: Option<String>,
    activity_hold: bool,
    pub open_tabs: Vec<String>,
    view_ready: bool,
    view_dirty: bool,
    view_generation: u64,
    view_saving: Option<(String, u64)>,
    view_uncertain: bool,
    history: HashMap<String, HistoryRead>,
    tickets: HashMap<String, Ticket>,
    prepares: HashMap<String, PrepareTicket>,
    removes: HashMap<String, RemoveTicket>,
    config_tickets: HashMap<String, ConfigTicket>,
    page_tickets: HashMap<String, PageTicket>,
    query_tickets: HashMap<String, QueryTicket>,
    stops: HashMap<String, StopTicket>,
    chip_seq: u64,
    pub attachments: HashMap<String, Vec<AttachmentChip>>,
    pub config: HashMap<String, ConfigFace>,
    pub model_catalogs: HashMap<String, Vec<fractal_execution::model::ModelChoice>>,
    pub commands: HashMap<String, CommandFace>,
    pub permissions: HashMap<String, Vec<PermissionFace>>,
    pub capabilities: HashMap<String, Vec<FaceCap>>,
    pub runtime_lines: HashMap<String, String>,
    runtime_faces: HashMap<String, RuntimeView>,
    pub instruction_lines: HashMap<String, String>,
    inspect_generation: HashMap<String, u64>,
    pub activity: Vec<ActivityRow>,
    pub activity_complete: bool,
    activity_loaded: bool,
    pub activity_error: String,
    activity_next: Option<String>,
    activity_revision: u64,
    activity_generation: u64,
    recovery: HashMap<String, RecoveryFace>,
    pub sends: HashMap<String, SendCapture>,
    send_waiting_ack: HashSet<String>,
    pub view_revision: u64,
    pub last_notice: String,
    pub reading_session: Option<String>,
    pub reading_message: Option<String>,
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
            session_next: None,
            session_generation: 0,
            projects: Vec::new(),
            project_complete: false,
            project_loaded: false,
            project_error: String::new(),
            project_next: None,
            project_revision: 0,
            project_generation: 0,
            selected: None,
            selected_project: None,
            side_session: None,
            side_body: String::new(),
            side_summary: String::new(),
            side_reason: String::new(),
            side_generation: 0,
            side_open: false,
            side_work: None,
            side_title: String::new(),
            side_meta: String::new(),
            side_mode: String::new(),
            side_input_enabled: false,
            activity_filter: None,
            activity_hold: false,
            open_tabs: Vec::new(),
            view_ready: false,
            view_dirty: false,
            view_generation: 0,
            view_saving: None,
            view_uncertain: false,
            history: HashMap::new(),
            tickets: HashMap::new(),
            prepares: HashMap::new(),
            removes: HashMap::new(),
            config_tickets: HashMap::new(),
            page_tickets: HashMap::new(),
            query_tickets: HashMap::new(),
            stops: HashMap::new(),
            chip_seq: 0,
            attachments: HashMap::new(),
            config: HashMap::new(),
            model_catalogs: HashMap::new(),
            commands: HashMap::new(),
            permissions: HashMap::new(),
            capabilities: HashMap::new(),
            runtime_lines: HashMap::new(),
            runtime_faces: HashMap::new(),
            instruction_lines: HashMap::new(),
            inspect_generation: HashMap::new(),
            activity: Vec::new(),
            activity_complete: false,
            activity_loaded: false,
            activity_error: String::new(),
            activity_next: None,
            activity_revision: 0,
            activity_generation: 0,
            recovery: HashMap::new(),
            sends: HashMap::new(),
            send_waiting_ack: HashSet::new(),
            view_revision: 0,
            last_notice: String::new(),
            reading_session: None,
            reading_message: None,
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
            row.dirty = true;
        }
    }

    pub fn attachment_edit(&mut self, session: &str) {
        let row = self.composers.entry(session.to_string()).or_default();
        row.edit_id = row.edit_id.saturating_add(1);
        row.dirty = true;
    }

    pub fn dirty_sessions(&self) -> Vec<(String, String)> {
        let mut rows: Vec<_> = self.composers.iter()
            .filter(|(id, row)| row.dirty && row.saving.is_none() && !row.uncertain
                && !self.send_waiting_ack.iter().any(|request| self.sends.get(request).is_some_and(|capture| &capture.session_id == *id)))
            .map(|(id, row)| (id.clone(), row.text.clone()))
            .collect();
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        rows
    }

    pub fn mark_draft_queued(&mut self, session: &str, text: &str) {
        let _ = (session, text); // Queued is not saved; note_draft_send owns the in-flight marker.
    }

    pub fn composer(&self, session: &str) -> Option<&str> {
        self.composers.get(session).map(|row| row.text.as_str())
    }

    pub fn edit_id(&self, session: &str) -> u64 {
        self.composers.get(session).map(|row| row.edit_id).unwrap_or(0)
    }

    /// A snapshot may refresh a saved draft. It must not replace a newer local edit.
    /// The revision becomes known because this view was observed, including a real zero.
    pub fn bind_host_draft(&mut self, session: &str, host_text: &str, host_revision: u64) {
        let row = self.composers.entry(session.to_string()).or_default();
        if row.host_revision.is_some_and(|known| host_revision < known) { return; }
        row.host_revision = Some(host_revision);
        row.host_text = host_text.to_string();
        if row.edit_id == 0 && row.saving.is_none() {
            row.text = host_text.to_string();
            row.dirty = false;
        } else if row.saving.is_none() && row.text == host_text {
            row.dirty = false;
        }
    }

    pub fn drafts_needing_reconcile(&self) -> Vec<String> {
        self.composers.iter().filter(|(_, row)| row.uncertain).map(|(id, _)| id.clone()).collect()
    }

    pub fn has_unsaved_drafts(&self) -> bool {
        self.composers.values().any(|row| row.dirty || row.saving.is_some() || row.uncertain)
    }

    pub fn view_edit(&self) -> u64 { self.view_generation }

    pub fn open_tab(&mut self, session: &str) {
        if !self.open_tabs.iter().any(|id| id == session) {
            self.open_tabs.push(session.to_string());
            self.mark_view_dirty();
        }
    }

    pub fn draft_revision(&self, session: &str) -> Option<u64> {
        self.composers.get(session).and_then(|row| row.host_revision)
    }

    pub fn draft_pending(&self, session: &str) -> bool {
        self.composers.get(session).is_some_and(|row| row.saving.is_some() || row.uncertain)
    }

    pub fn draft_matches(&self, session: &str, text: &str) -> bool {
        self.composers.get(session).is_some_and(|row| !row.uncertain && row.host_revision.is_some() && row.host_text == text)
    }

    pub fn capture_draft_intent(&self, capture: &SendCapture) -> Result<Intent, String> {
        let revision = self.draft_revision(&capture.session_id).ok_or("Ревизия черновика неизвестна")?;
        let refs:Vec<AttachmentRef>=serde_json::from_value(Value::Array(capture.attachment_refs.clone())).map_err(|error|error.to_string())?;
        let request=DraftSetRequest{text:capture.text.clone(),expected_draft_revision:revision,
            client_edit_id:capture.edit_id.to_string(),attachment_refs:Some(refs)};
        Ok(Intent::new("draft.set",json!({"session_id":capture.session_id}),serde_json::to_value(request).map_err(|error|error.to_string())?,2))
    }

    pub fn draft_intent(&self, session: &str, text: &str) -> Result<Intent, String> {
        let edit_id = self.edit_id(session);
        let revision = self.draft_revision(session).ok_or(
            "Ревизия черновика неизвестна. Ноль не подставляется, текст сохранён.",
        )?;
        let refs=if self.attachments.get(session).is_none_or(|chips|chips.iter().all(|chip|chip.state=="staged")) {
            Some(serde_json::from_value::<Vec<AttachmentRef>>(Value::Array(self.staged_refs(session))).map_err(|error|error.to_string())?)
        }else{None};
        let payload=serde_json::to_value(DraftSetRequest{text:text.to_string(),expected_draft_revision:revision,
            client_edit_id:edit_id.to_string(),attachment_refs:refs}).map_err(|error|error.to_string())?;
        Ok(Intent::new(
            "draft.set",
            json!({"session_id": session}),
            payload,
            1,
        ))
    }

    pub fn note_draft_send(&mut self, request_id: String, session: &str, text: &str) {
        let edit_id = self.edit_id(session);
        self.note_draft_send_edit(request_id, session, text, edit_id);
    }

    pub fn note_draft_send_edit(&mut self, request_id: String, session: &str, text: &str, edit_id: u64) {
        self.composers.entry(session.to_string()).or_default().saving = Some(request_id.clone());
        self.tickets.insert(request_id, Ticket {
            session_id: session.to_string(),
            generation: 0,
            edit_id,
            text: text.to_string(),
        });
    }

    pub fn draft_enqueue_failed(&mut self, request_id: &str) {
        if let Some(ticket) = self.tickets.remove(request_id) {
            if let Some(row) = self.composers.get_mut(&ticket.session_id) {
                if row.saving.as_deref() == Some(request_id) { row.saving = None; }
                row.dirty = true;
            }
        }
    }

    /// Late ACK clears only the same session and the same edit. Another tab is left alone.
    pub fn observe_draft_ack(&mut self, reply: &HostReply) -> bool {
        let Some(ticket) = self.tickets.remove(&reply.request_id) else { return false; };
        let row = self.composers.entry(ticket.session_id.clone()).or_default();
        if row.saving.as_deref() == Some(&reply.request_id) { row.saving = None; }
        if reply.outcome != "accepted" {
            row.dirty = true;
            row.uncertain = true;
            self.last_notice = format!("Черновик не принят ({}); текст сохранён", reply.code);
            return false;
        }
        let Ok(ack) = serde_json::from_value::<fractal_execution::presentation::DraftAck>(reply.result.clone()) else {
            row.uncertain = true;
            self.last_notice = "Некорректный DraftAck; текст сохранён, нужна сверка".into();
            return false;
        };
        if ack.session_id != ticket.session_id || ack.client_edit_id != ticket.edit_id.to_string() {
            row.uncertain = true;
            self.last_notice = "DraftAck не совпал с запросом; текст сохранён".into();
            return false;
        }
        if !row.host_revision.is_some_and(|known| known > ack.draft_revision) {
            row.host_text = if ack.cleared { String::new() } else { ticket.text.clone() };
        }
        row.host_revision = Some(row.host_revision.unwrap_or(0).max(ack.draft_revision));
        row.uncertain = false;
        if row.edit_id == ticket.edit_id && row.text == ticket.text {
            if ack.cleared {
                row.text.clear();
                row.edit_id = row.edit_id.saturating_add(1);
            }
            row.dirty = false;
        } else {
            row.dirty = true;
        }
        true
    }

    pub fn defer_input_notice(&mut self, session: &str, epoch: u64, message: String) {
        if let Some(editor) = self.composers.get_mut(session) {
            editor.background_input_notice = Some((epoch, message));
        }
    }

    pub fn take_input_notice(&mut self, session: &str, epoch: u64) -> Option<String> {
        let (source_epoch, message) = self.composers.get_mut(session)?.background_input_notice.take()?;
        (source_epoch == epoch).then_some(message)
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
        self.history.remove(session);
        self.tickets.retain(|_, ticket| ticket.session_id != session || ticket.edit_id != 0);
        if self.side_session.as_deref() != Some(session) {
            self.model_catalogs.remove(session); self.commands.remove(session);
            self.capabilities.remove(session); self.permissions.remove(session);
            self.runtime_lines.remove(session); self.runtime_faces.remove(session); self.instruction_lines.remove(session);
        }
        self.prune_saved_composer(session);
    }

    fn prune_saved_composer(&mut self, session: &str) {
        let saved = self.composers.get(session).is_some_and(|row| !row.dirty && row.saving.is_none() && !row.uncertain);
        if saved && !self.open_tabs.iter().any(|id| id == session) && self.side_session.as_deref() != Some(session)
            && !self.sends.values().any(|capture| capture.session_id == session) {
            self.composers.remove(session);
        }
    }

    pub fn snapshot_is_full_catalogue(&self) -> bool { false }

    pub fn session_catalogue_loaded(&self) -> bool { self.session_loaded }

    pub fn project_catalogue_loaded(&self) -> bool { self.project_loaded }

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
        if append && self.session_loaded && revision != self.session_revision {
            self.session_error = "session.list: страница другой revision не смешивается".into();
            return Err(self.session_error.clone());
        }
        if !append && self.session_loaded && revision < self.session_revision {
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
                terminal_id: item.get("terminal_id").and_then(Value::as_str).unwrap_or("").to_string(),
                terminal_alive: item.get("terminal_alive").and_then(Value::as_bool).unwrap_or(false),
                terminal_background: item.get("terminal_background").and_then(Value::as_bool).unwrap_or(false),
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
        self.session_next = if complete {
            None
        } else {
            result.get("next").and_then(Value::as_str).filter(|cursor| !cursor.is_empty()).map(str::to_string)
        };
        Ok(())
    }

    /// Current host summary truth for the journal. A durable catalogue row is
    /// not by itself evidence that a PTY is still alive.
    pub fn set_terminal_state(&mut self, session: &str, terminal_id: &str, alive: bool, background: bool) {
        if let Some(row) = self.sessions.iter_mut().find(|row| row.id == session) {
            row.terminal_id = terminal_id.to_string();
            row.terminal_alive = alive;
            row.terminal_background = background;
        }
    }

    pub fn fail_session_page(&mut self, code: &str, message: &str) {
        self.session_error = format!("session.list {code}: {message}");
        self.session_complete = false;
    }

    pub fn accept_project_page(&mut self, result: &Value, append: bool) -> Result<(), String> {
        let items = result.get("items").and_then(Value::as_array).ok_or("project.list: нет items")?;
        let complete = result.get("complete").and_then(Value::as_bool).ok_or("project.list: нет complete")?;
        let revision = result.get("revision").and_then(Value::as_u64).unwrap_or(0);
        if append && self.project_loaded && revision != self.project_revision {
            self.project_error = "project.list: страница другой revision не смешивается".into();
            return Err(self.project_error.clone());
        }
        if !append && self.project_loaded && revision < self.project_revision {
            self.project_error = "project.list: устаревшая revision, список не заменён".into();
            return Err(self.project_error.clone());
        }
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
        self.project_revision = revision;
        self.project_loaded = true;
        self.project_error.clear();
        self.project_next = if complete {
            None
        } else {
            result.get("next").and_then(Value::as_str).filter(|cursor| !cursor.is_empty()).map(str::to_string)
        };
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
        if project_filter.is_none() {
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

    pub fn stage_attachment(&mut self, session: &str, path: &str) -> Result<(String, Intent), String> {
        let path = path.trim().trim_matches('"');
        if path.is_empty() || path == "." || path.ends_with(['/', '\\']) {
            return Err("Нужен путь к одному файлу. Каталог и соседние файлы не читаются.".into());
        }
        let name = path.rsplit(['/', '\\']).next().unwrap_or(path).to_string();
        self.chip_seq = self.chip_seq.saturating_add(1);
        let local_id = format!("chip-{}", self.chip_seq);
        self.attachments.entry(session.to_string()).or_default().push(AttachmentChip {
            local_id: local_id.clone(),
            path: path.to_string(),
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
        self.attachment_edit(session);
        Ok((local_id, Intent::new(OP_ATTACHMENT_PREPARE, json!({"session_id": session}), json!({"path": path}), 2)))
    }

    pub fn bind_prepare(&mut self, request_id: String, session: &str, local_id: &str) -> Result<(), String> {
        let path = self.attachments.get(session).and_then(|chips| {
            chips.iter().find(|chip| chip.local_id == local_id).map(|chip| chip.path.clone())
        }).ok_or("Чип вложения не найден для этого запроса")?;
        self.prepares.insert(request_id, PrepareTicket {
            session_id: session.to_string(), local_id: local_id.to_string(), path,
        });
        Ok(())
    }

    pub fn observe_attachment(&mut self, reply: &HostReply) {
        let Some(ticket) = self.prepares.remove(&reply.request_id) else {
            self.last_notice = "Ответ prepare без своего запроса не привязан к чипу".into();
            return;
        };
        let returned_mime = reply.result.get("mime").and_then(Value::as_str).unwrap_or("");
        let blocked = self.capability_blocks(&ticket.session_id, returned_mime) || returned_mime == "unsupported";
        let chips = self.attachments.entry(ticket.session_id.clone()).or_default();
        let Some(chip) = chips.iter_mut().find(|chip| chip.local_id == ticket.local_id) else { return; };
        if reply.outcome != "accepted" {
            chip.state = "failed".into();
            chip.note = format!("Файл не подготовлен ({}); черновик и исходный файл сохранены", reply.code);
            return;
        }
        let result = &reply.result;
        chip.id = result.get("id").and_then(Value::as_str).unwrap_or("").to_string();
        chip.revision = result.get("revision").and_then(Value::as_u64).unwrap_or(0);
        chip.sha256 = result.get("sha256").and_then(Value::as_str).unwrap_or("").to_string();
        chip.mime = result.get("mime").and_then(Value::as_str).unwrap_or("").to_string();
        chip.size_bytes = result.get("size_bytes").and_then(Value::as_u64).unwrap_or(0);
        chip.origin = result.get("origin").and_then(Value::as_str).unwrap_or("explicit_user_file").to_string();
        if let Some(name) = result.get("name").and_then(Value::as_str).filter(|name| !name.is_empty()) {
            chip.name = name.to_string();
        }
        if chip.id.is_empty() || chip.sha256.is_empty() {
            chip.state = "failed".into();
            chip.note = "Ответ prepare без id или sha256; файл не считается прикреплённым.".into();
            return;
        }
        if blocked {
            chip.state = "unsupported".into();
            chip.note = "Тип не поддержан этим native. Исходный файл на месте, отправка остановлена.".into();
            return;
        }
        chip.state = "staged".into();
        chip.note = format!("Ссылка host · {} · {} байт. Это не доставка native.", chip.origin, chip.size_bytes);
    }

    fn capability_blocks(&self, session: &str, mime: &str) -> bool {
        let Some(caps) = self.capabilities.get(session) else { return false; };
        if mime.starts_with("text/") {
            return caps.iter().any(|cap| cap.id == "text" && !cap.supported);
        }
        if mime.is_empty() { return false; }
        let named = caps.iter().any(|cap| cap.supported && (cap.id == mime || cap.label == mime));
        if named { return false; }
        caps.iter().any(|cap| cap.id == "binary" && !cap.supported)
    }

    /// Remove stays pending until the matching ACK. The chip and the source file stay on rejection.
    pub fn detach_attachment(&mut self, session: &str, local_or_host_id: &str) -> Result<Intent, String> {
        if !self.attachments.get(session).is_some_and(|chips| chips.iter().any(|chip| chip.local_id == local_or_host_id || chip.id == local_or_host_id)) {
            return Err("Вложение не найдено".into());
        }
        self.attachment_edit(session);
        let chips = self.attachments.entry(session.to_string()).or_default();
        let Some(chip) = chips.iter_mut().find(|chip| chip.local_id == local_or_host_id || chip.id == local_or_host_id) else {
            return Err("Вложение не найдено.".into());
        };
        if chip.state == "remove_pending" {
            return Err("Удаление этой ссылки уже ждёт ответ host. Чип остаётся.".into());
        }
        if chip.id.is_empty() {
            chip.state = "removed".into();
            chip.note = "Host ссылку не выдавал. Исходный файл не удалён.".into();
            let local_id = chip.local_id.clone();
            chips.retain(|chip| chip.local_id != local_id || chip.state != "removed");
            return Err("Ссылка host ещё не принята, чип снят локально. Исходный файл не удалён.".into());
        }
        let host_id = chip.id.clone();
        let revision = chip.revision;
        let local_id = chip.local_id.clone();
        chip.state = "remove_pending".into();
        chip.note = "Снятие ссылки ждёт ACK. Исходный файл не удаляется.".into();
        let intent = Intent::new(OP_ATTACHMENT_REMOVE, json!({"session_id": session}), json!({"id": host_id, "revision": revision}), 2);
        self.removes.insert(format!("pending:{local_id}"), RemoveTicket { session_id: session.to_string(), local_id });
        Ok(intent)
    }

    pub fn bind_remove(&mut self, request_id: String, session: &str, local_or_host_id: &str) -> Result<(), String> {
        let local_id = self.attachments.get(session).and_then(|chips| {
            chips.iter().find(|chip| chip.local_id == local_or_host_id || chip.id == local_or_host_id).map(|chip| chip.local_id.clone())
        }).ok_or("Чип для снятия не найден")?;
        self.removes.remove(&format!("pending:{local_id}"));
        self.removes.insert(request_id, RemoveTicket { session_id: session.to_string(), local_id });
        Ok(())
    }

    pub fn observe_remove(&mut self, reply: &HostReply) {
        let Some(ticket) = self.removes.remove(&reply.request_id) else {
            self.last_notice = "Ответ remove без своего запроса не снимает чип".into();
            return;
        };
        let Some(chips) = self.attachments.get_mut(&ticket.session_id) else { return; };
        let Some(chip) = chips.iter_mut().find(|chip| chip.local_id == ticket.local_id) else { return; };
        if reply.outcome != "accepted" {
            chip.state = if reply.outcome == "unknown" { "remove_unknown" } else { "staged" }.into();
            chip.note = format!("Снятие не принято ({}); ссылка и исходный файл сохранены", reply.code);
            self.last_notice = chip.note.clone();
            return;
        }
        chips.retain(|chip| chip.local_id != ticket.local_id);
        self.last_notice = "Ссылка снята. Исходный файл не удалён.".into();
    }

    fn staged_refs(&self, session: &str) -> Vec<Value> {
        self.attachments.get(session).into_iter().flatten().filter(|chip| chip.state == "staged").map(|chip| json!({
            "id": chip.id,
            "revision": chip.revision,
            "sha256": chip.sha256,
            "name": chip.name,
            "mime": chip.mime,
            "size_bytes": chip.size_bytes,
            "origin": chip.origin,
        })).collect()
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
        if self.sends.values().any(|capture| capture.session_id == session) {
            return Err("Исход предыдущей отправки этой сессии ещё не сверён; повтора нет".into());
        }
        if let Some(block) = self.attachment_blocks_send(session) {
            return Err(block);
        }
        let unsupported = self.attachments.get(session).is_some_and(|chips| {
            chips.iter().any(|chip| chip.state == "staged" && chip.mime == "unsupported")
        });
        if unsupported {
            return Err("Тип вложения не поддержан этим native. Отправка остановлена, черновик сохранён.".into());
        }
        let draft_revision = self.draft_revision(session).ok_or(
            "Ревизия черновика неизвестна. Отправка не подставляет 0.",
        )?;
        let capture = SendCapture {
            session_id: session.to_string(),
            text: text.to_string(),
            edit_id: self.edit_id(session),
            draft_revision,
            config_revision,
            attachment_refs: self.staged_refs(session),
        };
        Ok(capture)
    }

    pub fn remember_send(&mut self, request_id: String, capture: SendCapture) {
        self.send_waiting_ack.insert(request_id.clone());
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

    /// Host admission is not a clear. Only the nested draft_ack for the same edit clears.
    pub fn observe_send(&mut self, reply: &HostReply) -> Option<String> {
        self.send_waiting_ack.remove(&reply.request_id);
        let capture = self.sends.remove(&reply.request_id)?;
        let _ = self.tickets.remove(&reply.request_id);
        if reply.outcome != "accepted" {
            let reason = if reply.message.trim().is_empty() {
                reply.code.clone()
            } else {
                format!("{}: {}", reply.code, reply.message.trim())
            };
            self.last_notice = if reply.outcome == "unknown" {
                format!("Исход отправки неизвестен ({reason}); повтора нет, черновик сохранён")
            } else {
                format!("Отправка не принята ({reason}); черновик сохранён")
            };
            if reply.outcome == "unknown" {
                self.composers.entry(capture.session_id.clone()).or_default().uncertain = true;
                self.sends.insert(reply.request_id.clone(), capture);
            }
            return None;
        }
        let Some(ack) = reply.result.get("draft_ack") else {
            self.last_notice = "Отправка принята host без draft_ack; ввод сохранён".into();
            return Some(capture.session_id);
        };
        let ack_session = ack.get("session_id").and_then(Value::as_str).unwrap_or("");
        if ack_session != capture.session_id {
            self.last_notice = "draft_ack другой сессии; ввод сохранён".into();
            return Some(capture.session_id);
        }
        let ack_edit = ack.get("client_edit_id").and_then(json_edit_id).unwrap_or_default();
        if let Some(revision) = ack.get("draft_revision").and_then(Value::as_u64) {
            if let Some(row) = self.composers.get_mut(&capture.session_id) {
                if ack_edit == capture.edit_id.to_string() {
                    if !row.host_revision.is_some_and(|known| known > revision) && ack.get("cleared").and_then(Value::as_bool) == Some(true) {
                        row.host_text.clear();
                    }
                    row.host_revision = Some(row.host_revision.unwrap_or(0).max(revision));
                }
            }
        }
        let cleared = ack.get("cleared").and_then(Value::as_bool).unwrap_or(false);
        if cleared && ack_edit == capture.edit_id.to_string() {
            let row = self.composers.entry(capture.session_id.clone()).or_default();
            if row.edit_id == capture.edit_id && row.text == capture.text {
                row.text.clear();
                row.edit_id = row.edit_id.saturating_add(1);
                row.dirty = false;
                row.host_revision = ack.get("draft_revision").and_then(Value::as_u64).or(row.host_revision);
                let sent: Vec<String> = capture.attachment_refs.iter()
                    .filter_map(|reference| reference.get("id").and_then(Value::as_str).map(str::to_string))
                    .collect();
                if let Some(chips) = self.attachments.get_mut(&capture.session_id) {
                    chips.retain(|chip| !sent.contains(&chip.id));
                }
            }
        } else {
            self.last_notice = "Поздний ACK не стирает более новый черновик".into();
        }
        Some(capture.session_id)
    }

    pub fn known_config_revision(&self, session: &str) -> Option<u64> {
        self.config.get(session).and_then(|face| face.revision)
    }

    /// Records an observed revision. A pending local change keeps its requested fields.
    pub fn note_observed_config(&mut self, session: &str, revision: u64, model: &str, effort: &str) {
        let face = self.config.entry(session.to_string()).or_default();
        if face.request_inflight { return; }
        if face.revision.is_some_and(|known| revision < known) { return; }
        face.revision = Some(revision);
        if !face.known {
            face.requested_model = model.to_string();
            face.requested_effort = effort.to_string();
        }
    }

    pub fn request_model(&mut self, session: &str, model: &str, effort: &str) -> Result<Intent, String> {
        let face = self.config.entry(session.to_string()).or_default();
        let revision = face.revision.ok_or(
            "Ревизия параметров неизвестна. Ноль не отправляется как известная ревизия.",
        )?;
        if face.known && !face.models.is_empty() && !face.models.iter().any(|id| id == model) {
            return Err("Модели нет в выданном каталоге. Прошлая подпись хода не меняется.".into());
        }
        face.generation = face.generation.saturating_add(1);
        face.requested_model = model.to_string();
        face.requested_effort = effort.to_string();
        face.pending = true;
        face.request_inflight = true;
        let generation = face.generation;
        self.config_tickets.insert(format!("local-{session}-{generation}"), ConfigTicket {
            session_id: session.to_string(), generation,
        });
        Ok(Intent::new(
            "chat.config",
            json!({"session_id": session}),
            serde_json::to_value(ChatConfigRequest{model:Some(model.to_string()),effort:Some(effort.to_string()),mode:None,
                expected_config_revision:revision}).map_err(|error|error.to_string())?,
            1,
        ))
    }

    pub fn queue_model_choice(&mut self, session: &str, model: &str, effort: &str) -> Result<(), String> {
        let face = self.config.entry(session.to_string()).or_default();
        if face.known && !face.models.is_empty() && !face.models.iter().any(|id| id == model) {
            return Err("Модели нет в выданном native-каталоге".into());
        }
        face.generation = face.generation.saturating_add(1);
        face.requested_model = model.to_string(); face.requested_effort = effort.to_string();
        face.pending = true;
        Ok(())
    }

    pub fn request_mode(&mut self, session:&str, mode:&str)->Result<Intent,String> {
        let face=self.config.get_mut(session).ok_or("Режимы CLI ещё не получены")?;
        if face.request_inflight || (face.pending && face.requested_mode!=face.effective_mode) {
            return Err("Дождитесь native подтверждения предыдущих параметров".into());
        }
        if !face.modes.iter().any(|choice|choice.id==mode && choice.supported) {
            return Err("Этот режим не предлагается как поддержанный native binding".into());
        }
        let revision=face.revision.ok_or("Ревизия параметров неизвестна")?;
        face.generation=face.generation.saturating_add(1);face.requested_mode=mode.to_string();
        face.pending=true;face.request_inflight=true;
        let request=ChatConfigRequest{model:None,effort:None,mode:Some(mode.to_string()),expected_config_revision:revision};
        Ok(Intent::new("chat.config",json!({"session_id":session}),serde_json::to_value(request).map_err(|error|error.to_string())?,2))
    }

    pub fn config_enqueue_failed(&mut self, session: &str) {
        self.config_tickets.retain(|id, ticket| !(id.starts_with("local-") && ticket.session_id == session));
        if let Some(face) = self.config.get_mut(session) {
            face.request_inflight = false; face.pending = false; face.revision = None;
        }
    }

    pub fn note_config(&mut self, request_id: String, session: &str) {
        let generation = self.config.get(session).map(|face| face.generation).unwrap_or(0);
        self.config_tickets.retain(|id, ticket| !(id.starts_with("local-") && ticket.session_id == session && ticket.generation == generation));
        self.config_tickets.insert(request_id, ConfigTicket { session_id: session.to_string(), generation });
    }

    pub fn observe_config(&mut self, session: &str, reply: &HostReply) {
        let ticket = self.config_tickets.remove(&reply.request_id);
        if ticket.is_none() { return; }
        let session = ticket.as_ref().map(|ticket| ticket.session_id.clone()).unwrap_or_else(|| session.to_string());
        let newer = ticket.as_ref().is_some_and(|ticket| {
            self.config.get(&ticket.session_id).is_some_and(|face| face.generation > ticket.generation)
        });
        let still_inflight = self.config_tickets.iter().any(|(id, ticket)| ticket.session_id == session && !id.starts_with("local-"));
        let face = self.config.entry(session.clone()).or_default();
        face.request_inflight = still_inflight;
        if reply.outcome != "accepted" {
            if !newer { face.pending = false; face.request_inflight = false; }
            if reply.outcome == "unknown" { face.revision = None; }
            self.last_notice = format!("Параметры не приняты ({}); прежние effective сохранены", reply.code);
            return;
        }
        let Some(revision) = reply.result.get("revision").and_then(Value::as_u64) else { return; };
        if face.revision.is_some_and(|known| revision < known) { return; }
        face.revision = Some(revision);
        if let Some(value) = reply.result.get("effective_model").and_then(Value::as_str) {
            face.effective_model = value.to_string();
        }
        if let Some(value) = reply.result.get("effective_effort").and_then(Value::as_str) {
            face.effective_effort = value.to_string();
        }
        if let Some(value) = reply.result.get("effective_mode").and_then(Value::as_str) {
            face.effective_mode = value.to_string();
        }
        if !newer {
            face.request_inflight = false;
            face.accepted_generation = ticket.as_ref().map(|ticket| ticket.generation);
            face.pending = reply.result.get("pending").and_then(Value::as_bool).unwrap_or(false);
            if let Some(value) = reply.result.get("requested_model").and_then(Value::as_str) {
                face.requested_model = value.to_string();
            }
            if let Some(value) = reply.result.get("requested_effort").and_then(Value::as_str) {
                face.requested_effort = value.to_string();
            }
            if let Some(value) = reply.result.get("requested_mode").and_then(Value::as_str) {
                face.requested_mode = value.to_string();
            }
        }
        face.known = true;
        if let Some(models) = reply.result.get("models").and_then(Value::as_array) {
            face.models = models.iter().filter_map(|m| m.get("id").and_then(Value::as_str).map(str::to_string)).collect();
            if let Ok(catalog) = serde_json::from_value::<Vec<fractal_execution::model::ModelChoice>>(Value::Array(models.clone())) {
                self.model_catalogs.insert(ticket.as_ref().map(|t| t.session_id.clone()).unwrap_or_else(|| session.clone()), catalog);
            }
        }
        if let Some(modes) = reply.result.get("modes").and_then(Value::as_array) {
            face.modes = parse_caps(modes);
        }
        self.last_notice = if face.pending {
            "Параметры запрошены и ждут ход. Effective не подменён.".into()
        } else if newer {
            "Поздний ACK не затирает более новый запрос параметров.".into()
        } else {
            "Host принял параметры следующего хода. Это не подпись прошлого хода.".into()
        };
    }

    pub fn set_commands(&mut self, session: &str, status: &str, commands: Vec<NativeCommandRow>) {
        self.commands.insert(session.to_string(), CommandFace { status: status.into(), commands });
    }

    pub fn completion_insert(&self, session: &str, command_id: &str) -> Option<String> {
        let face = self.commands.get(session)?;
        let row = face.commands.iter().find(|row| row.id == command_id && row.supported)?;
        Some(format!("/{} ", row.name.trim_start_matches('/')))
    }

    pub fn native_submit(&self, session: &str, text: &str) -> Result<Option<Intent>, String> {
        let Some(name) = text.trim().strip_prefix('/') else { return Ok(None); };
        let mut parts = name.splitn(2, char::is_whitespace);
        let first = parts.next().unwrap_or("");
        let remainder = parts.next().unwrap_or("").trim();
        if first == "fractal" { return Ok(None); }
        let explicit = first == "native";
        let (command, arguments) = if explicit {
            let mut native = remainder.splitn(2, char::is_whitespace);
            (native.next().unwrap_or("").trim_start_matches('/'), native.next().unwrap_or("").trim())
        } else { (first, remainder) };
        let face = self.commands.get(session);
        let offered = face.filter(|face| face.status == "available")
            .and_then(|face| face.commands.iter().find(|row| row.id == command || row.name.trim_start_matches('/') == command));
        if let Some(row) = offered {
            return self.native_command_intent(session, &row.id, arguments).map(Some);
        }
        if !explicit && fractal_command(command) { return Ok(None); }
        let status = face.map(|face| face.status.as_str()).unwrap_or("unknown");
        Err(if status != "available" {
            format!("Каталог native-команд: {status}. Команда не отправлена; ввод сохранён.")
        } else { "Команды нет в native-каталоге. Для команд окна используйте /fractal ...".into() })
    }

    pub fn native_command_intent(&self, session: &str, command_id: &str, arguments: &str) -> Result<Intent, String> {
        let face = self.commands.get(session).filter(|face| face.status == "available")
            .ok_or("Каталог native-команд не подтверждён; команда не отправлена")?;
        let row = face.commands.iter().find(|row| row.id == command_id)
            .ok_or("Выбранный native command ID больше не предлагается")?;
        if !row.supported {
            return Err(format!("Команда не поддержана: {}", row.reason));
        }
        let revision = self.known_config_revision(session)
            .ok_or("Ревизия параметров неизвестна. Native-команда не подставляет 0.")?;
        let request=NativeCommandRequest{command_id:row.id.clone(),arguments:arguments.to_string(),expected_config_revision:revision};
        Ok(Intent::new(OP_NATIVE_COMMAND,json!({"session_id":session}),serde_json::to_value(request).map_err(|error|error.to_string())?,2))
    }

    pub fn next_history(&mut self, session: &str) -> Option<Intent> {
        let read = self.history.entry(session.to_string()).or_default();
        let tail_start = if read.complete && read.refresh_requested && !read.pinned && !read.hold && read.inflight.is_none() {
            read.complete = false;
            read.refresh_requested = false;
            read.next = None;
            Some(read.messages.keys().next_back().copied().unwrap_or(0))
        } else { None };
        if read.inflight.is_some() || read.complete || read.hold || read.pinned {
            return None;
        }
        let cursor = read.next.clone();
        let generation = read.generation;
        let mut payload = json!({});
        if let Some(index) = tail_start { payload["start_index"] = json!(index); }
        if let Some(cursor) = cursor {
            payload["cursor"] = cursor;
        }
        let request_hint = format!("hist-{session}-{generation}-{}", read.started);
        read.started = true;
        read.inflight = Some(request_hint);
        Some(Intent::new("history.page", json!({"session_id": session}), payload, 1))
    }

    /// A completed walk is a point-in-time observation, not a permanent end.
    /// Re-read only the last known message and any appended messages. Never
    /// move an explicitly pinned reader or overwrite an independent read error.
    pub fn refresh_history_tail(&mut self, session: &str) {
        let read = self.history.entry(session.to_string()).or_default();
        if !read.pinned && !read.hold { read.refresh_requested = true; }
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
        let session_id = ticket.session_id.clone();
        let read = self.history.entry(session_id.clone()).or_default();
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
            let message_id = fragment.get("message_id").and_then(Value::as_str).unwrap_or("").to_string();
            remember_landmark(read, index, &message_id, &sha, offset);
            let mut gap = false;
            let mut replaced = false;
            {
                let entry = read.messages.entry(index).or_default();
                if !entry.sha.is_empty() && entry.sha != sha {
                    *entry = Assembled::default();
                    replaced = true;
                }
                let end = entry.window_start.saturating_add(entry.body.len());
                if entry.body.is_empty() {
                    entry.window_start = offset;
                    entry.body = piece.to_string();
                } else if offset == end {
                    entry.body.push_str(piece);
                } else if offset.saturating_add(piece.len()) == entry.window_start {
                    let mut joined = piece.to_string();
                    joined.push_str(&entry.body);
                    entry.window_start = offset;
                    entry.body = joined;
                } else {
                    entry.window_start = offset;
                    entry.body = piece.to_string();
                    entry.complete = false;
                    gap = true;
                }
                entry.message_id = message_id;
                entry.role = fragment.get("role").and_then(Value::as_str).unwrap_or("").to_string();
                entry.author = fragment.get("author").and_then(Value::as_str).unwrap_or("").to_string();
                entry.status = fragment.get("status").and_then(Value::as_str).unwrap_or("").to_string();
                entry.meta = fragment.get("meta").and_then(Value::as_str).unwrap_or("").to_string();
                entry.sha = sha;
                entry.total = total;
                entry.complete = message_complete && entry.window_start == 0 && entry.body.len() == total;
            }
            if replaced {
                read.note = "Тело сообщения сменилось. Старые и новые фрагменты не склеиваются.".into();
            } else if gap {
                read.note = "Открыт другой диапазон того же сообщения. Несовпадающие куски не склеены.".into();
            }
        }
        read.next = if reply.result.get("next").is_some_and(|value| !value.is_null()) {
            Some(reply.result.get("next").cloned().unwrap_or(Value::Null))
        } else {
            None
        };
        read.complete = complete;
        drop(read);
        self.enforce_history_cache(&session_id);
        self.refresh_history_note(&session_id);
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
        self.ingest_activity(result, append, false)
    }

    /// Refresh the head page while a later page, or the open work, stays put.
    pub fn accept_activity_retained(&mut self, result: &Value) -> Result<(), String> {
        self.ingest_activity(result, false, true)
    }

    fn ingest_activity(&mut self, result: &Value, append: bool, retain: bool) -> Result<(), String> {
        let items = result.get("items").and_then(Value::as_array).ok_or("activity.page: нет items")?;
        let complete = result.get("complete").and_then(Value::as_bool).ok_or("activity.page: нет complete")?;
        let revision = result.get("revision").and_then(Value::as_u64).unwrap_or(0);
        if append && self.activity_loaded && revision != self.activity_revision {
            self.activity_error = "activity.page: страница другой revision не смешивается".into();
            return Err(self.activity_error.clone());
        }
        if !append && self.activity_loaded && revision < self.activity_revision && self.activity_revision != 0 {
            self.activity_error = "activity.page: устаревшая revision, список не заменён".into();
            return Err(self.activity_error.clone());
        }
        let mut parsed: Vec<ActivityRow> = Vec::new();
        for item in items {
            let mut row = ActivityRow {
                id: item.get("id").and_then(Value::as_str).unwrap_or("").to_string(),
                parent_id: item.get("parent_id").and_then(Value::as_str).unwrap_or("").to_string(),
                session_id: item.get("session_id").and_then(Value::as_str).unwrap_or("").to_string(),
                work_id: item.get("work_id").and_then(Value::as_str).unwrap_or("").to_string(),
                attempt_id: item.get("attempt_id").and_then(Value::as_str).unwrap_or("").to_string(),
                actor_id: item.get("actor_id").and_then(Value::as_str).unwrap_or("").to_string(),
                provider: item.get("provider").and_then(Value::as_str).unwrap_or("").to_string(),
                phase: item.get("phase").and_then(Value::as_str).unwrap_or("").to_string(),
                wait_reason: item.get("wait_reason").and_then(Value::as_str).unwrap_or("").to_string(),
                outcome: item.get("outcome").and_then(Value::as_str).unwrap_or("").to_string(),
                source: item.get("source").and_then(Value::as_str).unwrap_or("").to_string(),
                observed_at: item.get("observed_at").and_then(Value::as_u64).unwrap_or(0),
                details_available: item.get("details_available").and_then(Value::as_bool).unwrap_or(false),
            };
            if row.id.is_empty() && row.work_id.is_empty() {
                return Err("activity.page: пустой id".into());
            }
            row.id = activity_public_id(&row);
            if row.id.is_empty() { return Err("activity.page: пустой id".into()); }
            if let Some(existing) = parsed.iter_mut().find(|kept| kept.id == row.id) {
                *existing = row;
            } else {
                parsed.push(row);
            }
        }
        let next = if complete {
            None
        } else {
            result.get("next").and_then(Value::as_str).filter(|cursor| !cursor.is_empty()).map(str::to_string)
        };
        let merge = retain && self.activity_hold && self.activity_loaded;
        if append {
            let had = !self.activity.is_empty();
            for row in parsed { self.upsert_activity(row); }
            self.activity_complete = complete;
            self.activity_revision = revision;
            self.activity_next = next;
            if had { self.activity_hold = true; }
        } else if merge && complete {
            self.activity = parsed;
            self.activity_complete = true;
            self.activity_revision = revision;
            self.activity_next = None;
            self.activity_hold = false;
        } else if merge && revision == self.activity_revision {
            for row in parsed { self.upsert_activity(row); }
        } else if merge {
            for row in parsed { self.upsert_activity(row); }
            self.activity_revision = revision;
            self.activity_next = next;
            self.activity_complete = false;
        } else {
            self.activity = parsed;
            self.activity_complete = complete;
            self.activity_revision = revision;
            self.activity_next = next;
            self.activity_hold = false;
        }
        self.activity_loaded = true;
        self.activity_error.clear();
        self.refresh_open_activity();
        Ok(())
    }

    fn upsert_activity(&mut self, row: ActivityRow) {
        if let Some(slot) = self.activity.iter_mut().find(|existing| existing.id == row.id) {
            *slot = row;
        } else {
            self.activity.push(row);
        }
    }

    fn refresh_open_activity(&mut self) {
        let Some(id) = self.side_work.clone() else { return; };
        let Some(row) = self.activity.iter().find(|row| row.id == id).cloned() else { return; };
        self.present_activity(&row);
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

    pub fn recovery_offer(&self, session: &str, in_flight: Option<&str>, saw_unknown_message: bool) -> RecoveryOffer {
        let current = self.runtime_faces.get(session).filter(|runtime| runtime.session_id == session);
        let terminal = current.and_then(|runtime|runtime.outcome.as_ref().filter(|outcome|
            outcome.source == OutcomeSource::NativeTerminal && !outcome.attempt_id.is_empty()
            && matches!(outcome.state.as_str(),"completed"|"complete"|"failed"|"cancelled"|"interrupted"|"refused"|"max_tokens"|"unknown")
            && runtime.connection_epoch.is_some() && outcome.connection_epoch == runtime.connection_epoch
            && outcome.observed_at <= runtime.observed_at));
        let actual_new_attempt = [in_flight,current.and_then(|runtime|runtime.attempt_id.as_deref())]
            // A same-attempt unknown observation is not evidence of a live
            // turn. A genuinely different attempt remains independently live.
            .into_iter().flatten().any(|attempt|current.and_then(|runtime|runtime.outcome.as_ref()).is_none_or(|outcome|outcome.attempt_id != attempt));
        if actual_new_attempt {
            return RecoveryOffer::Reattach;
        }
        if current.is_some_and(|runtime|runtime.busy) && terminal.is_none() { return RecoveryOffer::Reconcile; }
        let recovery = self.recovery.get(session);
        // An explicitly offered continuation from an equally fresh inspection
        // keeps its revision/kind semantics. A terminal outcome is not itself
        // permission to continue or replay anything.
        if recovery.is_some_and(|face| face.known && face.state == "interrupted"
            && face.can_continue && !face.continuation_kind.is_empty()
            && current.is_none_or(|runtime| face.runtime_basis.as_ref().is_some_and(|basis|
                basis.session_id == session && basis.host_epoch == runtime.host_epoch
                    && basis.observed_at >= runtime.observed_at))) {
            return RecoveryOffer::Continue;
        }
        if let Some(runtime) = current {
            if let Some(basis) = recovery.and_then(|face| face.runtime_basis.as_ref()) {
                if basis.host_epoch != runtime.host_epoch { return RecoveryOffer::Reconcile; }
                if basis.observed_at > runtime.observed_at {
                    // The cached runtime is older; use the inspection below.
                    return self.inspected_recovery_offer(session, saw_unknown_message);
                }
            }
            if let Some(outcome) = &runtime.outcome {
                if outcome.attempt_id.is_empty()
                    || runtime.connection_epoch.is_none()
                    || outcome.connection_epoch != runtime.connection_epoch
                    || outcome.observed_at > runtime.observed_at {
                    return RecoveryOffer::Reconcile;
                }
                if outcome.source == OutcomeSource::NativeTerminal {
                    return match outcome.state.as_str() {
                        "completed" | "complete" => if runtime.native_background_pending {RecoveryOffer::Reconcile}else{RecoveryOffer::Idle},
                        "failed" => RecoveryOffer::Failed,
                        "cancelled" | "interrupted" => RecoveryOffer::Stopped,
                        _ => RecoveryOffer::Reconcile,
                    };
                }
                return RecoveryOffer::Reconcile;
            }
            if recovery.is_some_and(|face|face.runtime_basis.as_ref().is_some_and(|basis|
                basis.observed_at < runtime.observed_at && (face.state == "running" || face.can_reattach))) {
                return RecoveryOffer::Reconcile;
            }
        }
        self.inspected_recovery_offer(session, saw_unknown_message)
    }

    fn inspected_recovery_offer(&self, session: &str, saw_unknown_message: bool) -> RecoveryOffer {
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
            if face.known && face.state != "idle" { return RecoveryOffer::Reconcile; }
        }
        if saw_unknown_message { RecoveryOffer::Reconcile } else { RecoveryOffer::Idle }
    }

    pub fn confirm_continue(&self, session: &str) -> Result<Intent, String> {
        if self.recovery_offer(session,None, false) != RecoveryOffer::Continue {
            return Err("Продолжение не предлагается. Unknown и живой ход не отправляются заново.".into());
        }
        let face = self.recovery.get(session).ok_or("Нет recovery view")?;
        Ok(Intent::new(
            OP_SESSION_CONTINUE,
            json!({"session_id": session}),
            serde_json::to_value(ContinueRequest{basis_revision:face.basis_revision,kind:face.continuation_kind.clone()}).map_err(|error|error.to_string())?,
            2,
        ))
    }

    pub fn continuation_kind(&self,session:&str)->Option<&str> {
        self.recovery.get(session).map(|face|face.continuation_kind.as_str())
    }

    pub fn observe_inspect(&mut self, session: &str, reply: &HostReply) -> Result<bool, String> {
        let ticket = self.query_tickets.remove(&reply.request_id);
        if reply.outcome != "accepted" {
            self.last_notice = format!("session.inspect {0}: {1}", reply.code, reply.message);
            return Err(self.last_notice.clone());
        }
        let summary = reply.result.get("summary").cloned().unwrap_or(Value::Null);
        if summary.get("id").and_then(Value::as_str) != Some(session) && summary.get("id").is_some() {
            return Err("session.inspect относится к другой сессии".into());
        }
        if let Some(ticket) = &ticket {
            let current = self.inspect_generation.get(&ticket.session_id).copied().unwrap_or(0);
            let stale = (ticket.kind == "inspect" && ticket.generation != current)
                || (ticket.kind == "side" && ticket.generation != self.side_generation);
            if stale {
                return Ok(false);
            }
        }
        let inspection_runtime = reply.result.get("runtime").cloned()
            .and_then(|value| serde_json::from_value::<RuntimeView>(value).ok())
            .filter(|runtime| runtime.session_id == session);
        let runtime_current = inspection_runtime.as_ref().map(|incoming| {
            self.runtime_faces.get(session).is_none_or(|known| {
                if known.host_epoch != incoming.host_epoch || known.observed_at > incoming.observed_at { return false; }
                if let Some(terminal) = known.outcome.as_ref().filter(|outcome|
                    !known.busy && outcome.source == OutcomeSource::NativeTerminal
                    && matches!(outcome.state.as_str(),"completed"|"complete"|"failed"|"cancelled"|"interrupted"|"refused"|"max_tokens"|"unknown")
                    && known.connection_epoch.is_some() && outcome.connection_epoch == known.connection_epoch
                    && outcome.observed_at <= known.observed_at) {
                    if incoming.connection_epoch == terminal.connection_epoch {
                        // Attempt identity breaks same-millisecond ties: an
                        // already terminal A cannot become running A again.
                        if incoming.attempt_id.as_deref() == Some(terminal.attempt_id.as_str()) { return false; }
                        if incoming.attempt_id.is_none() && incoming.outcome.as_ref().is_none_or(|outcome|
                            outcome.attempt_id == terminal.attempt_id && outcome.observed_at < terminal.observed_at) { return false; }
                    }
                }
                true
            })
        }).unwrap_or_else(||!self.runtime_faces.contains_key(session)
            && reply.result.get("runtime").and_then(|runtime|runtime.get("session_id")).and_then(Value::as_str).is_none_or(|id|id==session));
        // The caller also consumes the session header. Reject the whole stale
        // inspection before it can recreate an old in_flight in that consumer.
        if !runtime_current { return Ok(false); }
        if let Some(text) = reply.result.get("draft").and_then(Value::as_str) {
            let revision = reply.result.get("draft_revision").and_then(Value::as_u64).unwrap_or(0);
            self.bind_host_draft(session, text, revision);
            if let Some(row) = self.composers.get_mut(session) {
                row.uncertain = false;
                if row.saving.is_none() { row.dirty = row.text != text; }
            }
        }
        if let Some(config) = reply.result.get("config").filter(|config| {
            config.get("revision").and_then(Value::as_u64).is_some_and(|revision| {
                !self.config.get(session).and_then(|face| face.revision).is_some_and(|known| revision < known)
            })
        }) {
            let face = self.config.entry(session.to_string()).or_default();
            if face.revision.is_none() && !face.request_inflight
                && config.get("requested_model").and_then(Value::as_str) == Some(face.requested_model.as_str())
                && config.get("requested_effort").and_then(Value::as_str) == Some(face.requested_effort.as_str()) {
                face.accepted_generation = Some(face.generation);
            }
            if !face.request_inflight {
                face.requested_model = config.get("requested_model").and_then(Value::as_str).unwrap_or("").to_string();
                face.requested_effort = config.get("requested_effort").and_then(Value::as_str).unwrap_or("").to_string();
                face.requested_mode = config.get("requested_mode").and_then(Value::as_str).unwrap_or("").to_string();
            }
            face.effective_model = config.get("effective_model").and_then(Value::as_str).unwrap_or("").to_string();
            face.effective_effort = config.get("effective_effort").and_then(Value::as_str).unwrap_or("").to_string();
            face.effective_mode = config.get("effective_mode").and_then(Value::as_str).unwrap_or("").to_string();
            if !face.request_inflight { face.pending = config.get("pending").and_then(Value::as_bool).unwrap_or(false); }
            face.revision = config.get("revision").and_then(Value::as_u64);
            face.known = true;
            if let Some(models) = config.get("models").and_then(Value::as_array) {
                face.models = models.iter().filter_map(|m| m.get("id").and_then(Value::as_str).map(str::to_string)).collect();
                if let Ok(catalog) = serde_json::from_value::<Vec<fractal_execution::model::ModelChoice>>(Value::Array(models.clone())) {
                    self.model_catalogs.insert(session.to_string(), catalog);
                }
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
        if let Some(recovery) = reply.result.get("recovery").filter(|_| runtime_current) {
            self.recovery.insert(session.to_string(), RecoveryFace {
                state: recovery.get("state").and_then(Value::as_str).unwrap_or("").to_string(),
                reason: recovery.get("reason").and_then(Value::as_str).unwrap_or("").to_string(),
                can_reattach: recovery.get("can_reattach").and_then(Value::as_bool).unwrap_or(false),
                can_continue: recovery.get("can_continue").and_then(Value::as_bool).unwrap_or(false),
                continuation_kind: recovery.get("continuation_kind").and_then(Value::as_str).unwrap_or("").to_string(),
                basis_revision: recovery.get("basis_revision").and_then(Value::as_u64).unwrap_or(0),
                known: true,
                runtime_basis: inspection_runtime.clone(),
            });
        }
        if let Some(modes) = reply.result.get("config").and_then(|config| config.get("modes")).and_then(Value::as_array) {
            self.config.entry(session.to_string()).or_default().modes = parse_caps(modes);
        }
        if let Some(caps) = reply.result.get("attachment_capabilities").and_then(Value::as_array) {
            self.capabilities.insert(session.to_string(), parse_caps(caps));
        }
        if let Some(runtime) = reply.result.get("runtime").filter(|_| runtime_current) {
            if let Some(face) = inspection_runtime {
                self.observe_runtime(session, face);
            } else {
                self.runtime_lines.insert(session.to_string(), runtime_line(runtime));
            }
        }
        if let Some(rows) = reply.result.get("instructions").and_then(Value::as_array) {
            self.instruction_lines.insert(session.to_string(), instruction_line(rows));
        }
        if let Some(rows) = reply.result.get("permissions").and_then(Value::as_array) {
            self.permissions.insert(session.to_string(), rows.iter().filter_map(permission_face).collect());
        }
        self.restore_attachment_refs(session, reply.result.get("attachment_refs"));
        if self.side_work.is_none() && self.side_session.as_deref()==Some(session) {
            self.side_body=format!("{}\n\n{}",self.side_summary,self.side_detail_from_session(session));
            self.side_reason.clear();
        }
        Ok(true)
    }

    fn restore_attachment_refs(&mut self, session: &str, refs: Option<&Value>) {
        let Some(rows) = refs.and_then(Value::as_array) else { return; };
        let chips = self.attachments.entry(session.to_string()).or_default();
        chips.retain(|chip| {
            !(chip.state == "remove_unknown" && !rows.iter().any(|row| row.get("id").and_then(Value::as_str) == Some(chip.id.as_str())))
        });
        for row in rows {
            let id = row.get("id").and_then(Value::as_str).unwrap_or("");
            if id.is_empty() { continue; }
            let sha = row.get("sha256").and_then(Value::as_str).unwrap_or("").to_string();
            if let Some(chip) = chips.iter_mut().find(|chip| chip.id == id) {
                if chip.state == "remove_unknown" { chip.state = "staged".into(); chip.note = "Сверено: ссылка остаётся у host.".into(); }
                if !chip.sha256.is_empty() && chip.sha256 != sha {
                    chip.state = "source_changed".into();
                    chip.note = "Источник или ревизия ссылки изменились. Прежняя и новая не склеены.".into();
                    chip.sha256 = sha;
                }
                continue;
            }
            self.chip_seq = self.chip_seq.saturating_add(1);
            chips.push(AttachmentChip {
                local_id: format!("chip-{}", self.chip_seq),
                path: String::new(),
                id: id.to_string(),
                name: row.get("name").and_then(Value::as_str).unwrap_or(id).to_string(),
                revision: row.get("revision").and_then(Value::as_u64).unwrap_or(0),
                sha256: sha,
                mime: row.get("mime").and_then(Value::as_str).unwrap_or("").to_string(),
                size_bytes: row.get("size_bytes").and_then(Value::as_u64).unwrap_or(0),
                origin: row.get("origin").and_then(Value::as_str).unwrap_or("explicit_user_file").to_string(),
                state: "staged".into(),
                note: "Ссылка восстановлена из session.inspect. Это не новая доставка.".into(),
            });
        }
    }

    fn side_detail_from_session(&self, session: &str) -> String {
        let runtime = self.runtime_lines.get(session).map(String::as_str).unwrap_or("runtime не получен");
        let recovery = self.recovery.get(session).map(|face| {
            format!("recovery {} · continue {} · basis {}", face.state, face.can_continue, face.basis_revision)
        }).unwrap_or_else(|| "recovery не получен".into());
        format!("{runtime}\n{recovery}")
    }

    pub fn viewer_save_intent(&self, project_id: Option<&str>) -> Intent {
        Intent::new(OP_VIEWER_SAVE, json!({}), json!({
            "open_sessions": self.open_tabs,
            "selected_session": self.selected,
            "selected_project": project_id,
            "expected_revision": self.view_revision,
        }), 2)
    }

    pub fn view_is_ready(&self) -> bool { self.view_ready }

    pub fn adopt_view(&mut self, revision: u64, open: &[String], selected: Option<String>, project: Option<String>) {
        if self.view_ready && revision < self.view_revision { return; }
        self.view_revision = revision;
        self.view_ready = true;
        self.view_uncertain = false;
        if self.view_dirty {
            if self.open_tabs == open && self.selected == selected && self.selected_project == project && self.view_saving.is_none() { self.view_dirty = false; }
            return;
        }
        self.open_tabs = open.to_vec();
        self.selected = selected;
        self.selected_project = project;
        self.view_ready = true;
        self.view_dirty = false;
    }

    pub fn mark_view_dirty(&mut self) {
        self.view_dirty = true;
        self.view_generation = self.view_generation.saturating_add(1);
    }

    pub fn view_should_save(&self) -> bool {
        self.view_ready && self.view_dirty && self.view_saving.is_none() && !self.view_uncertain
    }

    pub fn view_is_saved(&self) -> bool { !self.view_dirty && self.view_saving.is_none() && !self.view_uncertain }

    pub fn note_view_save(&mut self, request_id: String) {
        self.view_saving = Some((request_id, self.view_generation));
    }

    pub fn observe_viewer_save(&mut self, reply: &HostReply) {
        let Some((request, generation)) = self.view_saving.take() else { return; };
        if request != reply.request_id { self.view_saving = Some((request, generation)); return; }
        if reply.outcome != "accepted" {
            self.view_uncertain = true;
            self.last_notice = format!("Вид не записан ({}); локальные вкладки сохранены до сверки", reply.code);
            return;
        }
        if let Some(revision) = reply.result.get("revision").and_then(Value::as_u64) {
            self.view_revision = self.view_revision.max(revision);
            self.view_dirty = generation != self.view_generation;
            self.view_ready = true;
        }
    }

    pub fn continue_sessions(&self) -> Result<Intent, String> {
        let cursor = self.session_next.clone().ok_or("Следующей страницы сессий нет")?;
        Ok(self.list_sessions_intent(None, Some(&cursor)))
    }

    pub fn continue_projects(&self) -> Result<Intent, String> {
        let cursor = self.project_next.clone().ok_or("Следующей страницы проектов нет")?;
        Ok(self.list_projects_intent(Some(&cursor)))
    }

    pub fn continue_activity(&self) -> Result<Intent, String> {
        let cursor = self.activity_next.clone().ok_or("Следующей страницы фона нет")?;
        Ok(self.activity_query(Some(&cursor)))
    }

    pub fn sessions_can_continue(&self) -> bool { self.session_next.is_some() }
    pub fn projects_can_continue(&self) -> bool { self.project_next.is_some() }
    pub fn activity_can_continue(&self) -> bool { self.activity_next.is_some() }

    pub fn begin_page(&mut self, kind: &str) -> u64 {
        let generation = match kind {
            "sessions" => { self.session_generation = self.session_generation.saturating_add(1); self.session_generation }
            "projects" => { self.project_generation = self.project_generation.saturating_add(1); self.project_generation }
            _ => { self.activity_generation = self.activity_generation.saturating_add(1); self.activity_generation }
        };
        generation
    }

    pub fn note_page(&mut self, request_id: String, kind: &str, generation: u64, append: bool) {
        self.note_page_mode(request_id, kind, generation, append, false);
    }

    pub fn note_page_mode(&mut self, request_id: String, kind: &str, generation: u64, append: bool, retain: bool) {
        self.page_tickets.insert(request_id, PageTicket { kind: kind.into(), generation, append, retain });
    }

    pub fn take_page(&mut self, request_id: &str, kind: &str) -> Option<(bool, bool)> {
        let ticket = self.page_tickets.remove(request_id)?;
        if ticket.kind != kind { return None; }
        let current = match kind {
            "sessions" => self.session_generation,
            "projects" => self.project_generation,
            _ => self.activity_generation,
        };
        if ticket.generation != current { return None; }
        Some((ticket.append, ticket.retain))
    }

    pub fn activity_holds(&self) -> bool { self.activity_hold }

    pub fn release_activity_hold(&mut self) { self.activity_hold = false; }

    pub fn note_activity_filter(&mut self, session: Option<String>) {
        self.activity_filter = session.filter(|session| !session.is_empty());
    }

    pub fn inspect_intent(&mut self, session: &str) -> Intent {
        let generation = self.inspect_generation.entry(session.to_string()).or_insert(0);
        *generation = generation.saturating_add(1);
        Intent::new(OP_SESSION_INSPECT, json!({"session_id": session}), json!({}), 2)
    }

    pub fn note_inspect(&mut self, request_id: String, session: &str, side: bool) {
        let generation = if side {
            self.side_generation
        } else {
            self.inspect_generation.get(session).copied().unwrap_or(0)
        };
        self.query_tickets.insert(request_id, QueryTicket {
            kind: if side { "side" } else { "inspect" }.into(),
            session_id: session.to_string(),
            generation,
        });
    }

    pub fn prepare_intent(session: &str, prewarm_others: bool) -> Intent {
        Intent::new(OP_SESSION_PREPARE, json!({"session_id": session}), json!({"prewarm_others": prewarm_others}), 2)
    }

    pub fn activity_intent(cursor: Option<&str>) -> Intent {
        let mut payload = json!({});
        if let Some(cursor) = cursor { payload["cursor"] = json!(cursor); }
        Intent::new(OP_ACTIVITY_PAGE, json!({}), payload, 2)
    }

    /// Same filter the held pages were requested with. A poll must not drop it.
    pub fn activity_query(&self, cursor: Option<&str>) -> Intent {
        let mut payload = json!({});
        if let Some(cursor) = cursor.filter(|cursor| !cursor.is_empty()) {
            payload["cursor"] = json!(cursor);
        }
        if let Some(session) = &self.activity_filter {
            payload["session_id"] = json!(session);
        }
        Intent::new(OP_ACTIVITY_PAGE, json!({}), payload, 2)
    }

    /// Read-only public facts. Does not address the parent session or move focus.
    pub fn present_activity(&mut self, row: &ActivityRow) {
        let facts = activity_facts(row);
        let snapshot = activity_is_snapshot(row);
        self.side_generation = self.side_generation.saturating_add(1);
        self.side_work = Some(facts.id);
        self.side_open = true;
        self.side_session = None;
        self.side_input_enabled = false;
        self.side_title = facts.title;
        self.side_meta = facts.provider;
        self.side_mode = if snapshot { "снимок host".into() } else { "только чтение".into() };
        self.side_body = facts.body;
        self.side_summary = self.side_body.clone();
        self.side_reason = if snapshot {
            "Снимок живого actor или подготовки. Это не фоновое поручение. session.inspect не вызывается, основная вкладка не меняется.".into()
        } else {
            "Публичные факты этой работы. Результат, права и чат родителя не читаются. Основная вкладка и черновик не меняются.".into()
        };
    }

    pub fn close_activity_detail(&mut self) {
        self.side_open = false;
        self.side_work = None;
        self.side_title.clear();
        self.side_meta.clear();
        self.side_mode.clear();
        self.side_body.clear();
        self.side_summary.clear();
        self.side_reason.clear();
        self.side_input_enabled = false;
    }

    /// Presents one loaded activity row. No session.inspect is returned.
    pub fn open_activity_row(&mut self, row_id: &str) -> bool {
        let Some(row) = self.activity.iter().find(|row| row.id == row_id).cloned() else { return false; };
        self.present_activity(&row);
        true
    }

    pub fn note_stop(&mut self, request_id: String, session: &str, attempt: &str) {
        self.stops.insert(request_id, StopTicket { session_id: session.to_string(), attempt_id: attempt.to_string() });
    }

    /// A runtime observation is scoped to its session and host incarnation.
    /// A late inspect must not replace a more recent broadcast observation.
    pub fn observe_runtime(&mut self, session: &str, runtime: RuntimeView) {
        if runtime.session_id != session { return; }
        if self.runtime_faces.get(session).is_some_and(|known| {
            known.host_epoch == runtime.host_epoch && known.observed_at > runtime.observed_at
        }) { return; }
        self.runtime_lines.insert(session.to_string(), runtime_line(&serde_json::to_value(&runtime).unwrap_or(Value::Null)));
        self.runtime_faces.insert(session.to_string(), runtime);
    }

    pub fn runtime_face(&self, session: &str, host_epoch: u64) -> Option<&RuntimeView> {
        self.runtime_faces.get(session).filter(|runtime| runtime.host_epoch == host_epoch)
    }

    pub fn stop_pending(&self, session: &str) -> bool {
        self.stops.values().any(|stop| stop.session_id == session)
    }

    pub fn stop_attempt(&self, session: &str) -> Option<&str> {
        self.stops.values().find(|stop| stop.session_id == session).map(|stop| stop.attempt_id.as_str())
    }

    pub fn observe_stop(&mut self, reply: &HostReply) -> Option<String> {
        let stop = self.stops.remove(&reply.request_id)?;
        if reply.outcome != "accepted" {
            self.last_notice = format!("Stop {} не принят ({}); цель не перенесена на другую вкладку", stop.attempt_id, reply.code);
        }
        Some(stop.session_id)
    }

    pub fn history_pinned(&self, session: &str) -> bool {
        self.history.get(session).is_some_and(|read| read.pinned)
    }

    pub fn cache_bytes(&self) -> usize {
        self.history.values().map(|read| read.messages.values().map(|msg| msg.body.len()).sum::<usize>()).sum()
    }

    pub fn history_can_read_earlier(&self, session: &str) -> bool {
        let Some(read) = self.history.get(session) else { return false; };
        read.messages.values().any(|msg| msg.window_start > 0)
            || read.landmarks.iter().any(|mark| read.messages.get(&mark.index).is_none())
    }

    pub fn history_can_read_later(&self, session: &str) -> bool {
        let Some(read) = self.history.get(session) else { return false; };
        read.next.is_some() || read.messages.values().any(|msg| msg.window_start.saturating_add(msg.body.len()) < msg.total)
    }

    pub fn read_earlier(&mut self, session: &str) -> Option<Intent> {
        let read = self.history.get_mut(session)?;
        let mark = earlier_landmark(read)?;
        read.pinned = true;
        read.complete = false;
        read.hold = false;
        read.generation = read.generation.saturating_add(1);
        read.inflight = None;
        let payload = json!({
            "cursor": {"index": mark.index, "offset": mark.offset, "message_id": mark.message_id, "body_sha256": mark.sha}
        });
        Some(Intent::new("history.page", json!({"session_id": session}), payload, 1))
    }

    pub fn read_later(&mut self, session: &str) -> Option<Intent> {
        let read = self.history.get_mut(session)?;
        read.pinned = false;
        read.hold = false;
        if let Some(cursor) = read.next.clone() {
            read.inflight = None;
            return Some(Intent::new("history.page", json!({"session_id": session}), json!({"cursor": cursor}), 1));
        }
        let msg = read.messages.values().find(|msg| msg.window_start.saturating_add(msg.body.len()) < msg.total)?;
        let index = read.messages.iter().find(|(_, row)| row.message_id == msg.message_id).map(|(index, _)| *index)?;
        let offset = msg.window_start.saturating_add(msg.body.len());
        let payload = json!({
            "cursor": {"index": index, "offset": offset, "message_id": msg.message_id, "body_sha256": msg.sha}
        });
        Some(Intent::new("history.page", json!({"session_id": session}), payload, 1))
    }

    pub fn focus_reading(&mut self, session: &str, message_id: &str) {
        self.reading_session = Some(session.to_string());
        self.reading_message = Some(message_id.to_string());
    }

    pub fn reading_text(&self, session: &str) -> String {
        let message = self.reading_message.as_deref().or_else(|| {
            self.history.get(session).and_then(|read| read.messages.values().next_back()).map(|msg| msg.message_id.as_str())
        });
        let Some(message) = message else { return String::new(); };
        let Some(read) = self.history.get(session) else { return String::new(); };
        let Some(msg) = read.messages.values().find(|msg| msg.message_id == message) else { return String::new(); };
        format!(
            "Диапазон {}–{} из {} байт · {}\n{}",
            msg.window_start,
            msg.window_start.saturating_add(msg.body.len()),
            msg.total,
            if msg.complete { "тело целиком" } else { "окно, не весь разговор" },
            msg.body
        )
    }

    fn enforce_history_cache(&mut self, protect_session: &str) {
        loop {
            let used = self.cache_bytes();
            if used <= HISTORY_BYTE_CAP { break; }
            let victim = self.history.iter().find_map(|(session, read)| {
                if session == protect_session && read.messages.len() <= 1 { return None; }
                read.messages.keys().next().copied().map(|index| (session.clone(), index))
            });
            if let Some((session, index)) = victim {
                if let Some(read) = self.history.get_mut(&session) {
                    if let Some(msg) = read.messages.remove(&index) {
                        let message_id = msg.message_id.clone();
                        let sha = msg.sha.clone();
                        let offset = msg.window_start;
                        remember_landmark(read, index, &message_id, &sha, offset);
                    }
                }
                continue;
            }
            let overflow = used.saturating_sub(HISTORY_BYTE_CAP).max(1);
            let trimmed = {
                let Some(read) = self.history.get_mut(protect_session) else { break; };
                let Some(index) = read.messages.keys().next().copied() else { break; };
                let Some(msg) = read.messages.get_mut(&index) else { break; };
                let mut drop_n = overflow.min(msg.body.len().saturating_sub(1));
                if drop_n == 0 { break; }
                while drop_n < msg.body.len() && !msg.body.is_char_boundary(drop_n) { drop_n += 1; }
                if drop_n >= msg.body.len() { break; }
                msg.body.drain(..drop_n);
                msg.window_start = msg.window_start.saturating_add(drop_n);
                msg.complete = false;
                (index, msg.message_id.clone(), msg.sha.clone())
            };
            if let Some(read) = self.history.get_mut(protect_session) {
                remember_landmark(read, trimmed.0, &trimmed.1, &trimmed.2, 0);
            }
            break;
        }
        for read in self.history.values_mut() {
            read.bytes = read.messages.values().map(|msg| msg.body.len()).sum();
        }
    }

    fn refresh_history_note(&mut self, session: &str) {
        let Some(read) = self.history.get_mut(session) else { return; };
        if read.note.contains("устарел") || read.note.contains("сменилось") || read.note.contains("не склеены") {
            return;
        }
        let done = read.complete;
        let Some((start, end, total, id, whole)) = read.messages.values().next_back().map(|msg| {
            (msg.window_start, msg.window_start.saturating_add(msg.body.len()), msg.total, msg.message_id.clone(), msg.complete)
        }) else { return; };
        let conversation = if done { "разговор дочитан" } else { "разговор ещё читается" };
        let body = if whole { "тело целиком в окне" } else { "открыто окно тела" };
        read.note = format!("{body}: {start}–{end} из {total} байт, сообщение {id}. {conversation}. Ход модели не запрашивается.");
    }

    pub fn permission_choice(options: &[(String, String)], picked: &str) -> Result<String, String> {
        options.iter().find(|(id, _)| id == picked).map(|(id, _)| id.clone())
            .ok_or_else(|| "Такого варианта разрешения host не предлагал. Первый пункт и подпись не подставляются.".into())
    }
}

fn empty_cell(text: &str) -> &str { if text.is_empty() { "—" } else { text } }

fn parse_caps(rows: &[Value]) -> Vec<FaceCap> {
    rows.iter().filter_map(|row| {
        let id = row.get("id").and_then(Value::as_str)?.to_string();
        Some(FaceCap {
            id,
            label: row.get("label").and_then(Value::as_str).unwrap_or("").to_string(),
            supported: row.get("supported").and_then(Value::as_bool).unwrap_or(false),
            enforcement: row.get("enforcement").and_then(Value::as_str).unwrap_or("unknown").to_string(),
            reason: row.get("reason").and_then(Value::as_str).unwrap_or("").to_string(),
        })
    }).collect()
}

fn runtime_line(runtime: &Value) -> String {
    let outcome=runtime.get("outcome").filter(|value|!value.is_null()).map(|outcome|{
        let source=match outcome.get("source").and_then(Value::as_str).unwrap_or("") {
            "native_terminal"=>"native terminal",
            "adapter_rejection"=>"отказ адаптера",
            "transport_failure"=>"ошибка транспорта",
            "host_pre_dispatch_stop"=>"отмена до native",
            "recovery"=>"восстановление",
            _=>"неизвестный источник",
        };
        let state=outcome.get("state").and_then(Value::as_str).unwrap_or("unknown");
        format!("исход: {state} · {source}")
    }).unwrap_or_else(||"исход пока не подтверждён".into());
    let mut parts=vec![format!("CLI: {} · {outcome}",runtime.get("phase").and_then(Value::as_str).unwrap_or("unknown"))];
    if runtime.get("native_background_pending").and_then(Value::as_bool)==Some(true) {
        parts.push("Фоновая активность native ещё наблюдается".into());
    }
    if runtime.get("actor_pinned").and_then(Value::as_bool)==Some(true) {
        let reason=match runtime.get("scope_hold_reason").and_then(Value::as_str).unwrap_or("") {
            "active_attempt"=>"активный ход",
            "known_native_tasks"=>"подтверждённые фоновые задачи native",
            "pending_permission"=>"ожидание разрешения",
            "cleanup_pending"=>"очистка ещё не подтверждена",
            "owned_processes_unresolved"=>"состав собственных процессов ещё не подтверждён; это не признак работы модели",
            _=>"причина пока не уточнена",
        };
        parts.push(format!("CLI удерживается: {reason}."));
    }
    if let Some(active)=runtime.get("owned_active_processes").and_then(Value::as_u64) {
        let baseline=runtime.get("owned_baseline_processes").and_then(Value::as_u64)
            .map(|count|format!(" · baseline {count}")).unwrap_or_default();
        parts.push(format!("Наблюдаемых собственных процессов {active}{baseline}"));
    }
    if let Some(observed)=runtime.get("observed_at").and_then(Value::as_u64).filter(|value|*value>0) {
        let age=fractal_execution::model::now_ms().saturating_sub(observed)/1000;
        parts.push(format!("Наблюдение {age} с назад"));
    }
    if let Some(cause)=runtime.get("cause").filter(|value|!value.is_null()) {
        let message=cause.get("message").and_then(Value::as_str).unwrap_or("причина не уточнена");
        let next=cause.get("next_action").and_then(Value::as_str).map(|action|format!(" · {action}")).unwrap_or_default();
        parts.push(format!("{message}{next}"));
    }
    if let Some(timings)=runtime.get("timings").and_then(Value::as_array).filter(|values|!values.is_empty()) {
        parts.push(timings.iter().take(8).map(|timing|format!("{} {}мс",
            timing.get("stage").and_then(Value::as_str).unwrap_or("этап"),
            timing.get("millis").and_then(Value::as_u64).unwrap_or(0))).collect::<Vec<_>>().join(" · "));
    }
    parts.join("\n")
}

fn instruction_line(rows: &[Value]) -> String {
    if rows.is_empty() { return "Инструкции не переданы".into(); }
    rows.iter().map(|row| format!(
        "{} · {} · rev {} · {}",
        row.get("origin").and_then(Value::as_str).unwrap_or("—"),
        row.get("scope").and_then(Value::as_str).unwrap_or("—"),
        row.get("revision").and_then(Value::as_str).unwrap_or("—"),
        row.get("status").and_then(Value::as_str).unwrap_or("unknown"),
    )).collect::<Vec<_>>().join(" · ")
}

fn permission_face(row: &Value) -> Option<PermissionFace> {
    let request = row.get("request")?;
    let permission_id = request.get("id").and_then(Value::as_str)?.to_string();
    let options = request.get("options").and_then(Value::as_array).map(|options| {
        options.iter().filter_map(|option| {
            let id = option.get("id").and_then(Value::as_str)?.to_string();
            let kind = option.get("kind").and_then(Value::as_str).unwrap_or("").to_string();
            let label = option.get("label").and_then(Value::as_str).unwrap_or("").to_string();
            Some((id, kind, label))
        }).collect()
    }).unwrap_or_default();
    Some(PermissionFace {
        session_id: row.get("session_id").and_then(Value::as_str).unwrap_or("").to_string(),
        connection_epoch: row.get("connection_epoch").and_then(Value::as_u64).unwrap_or(0),
        permission_id,
        title: request.get("title").and_then(Value::as_str).unwrap_or("").to_string(),
        detail: request.get("detail").and_then(Value::as_str).unwrap_or("").to_string(),
        options,
    })
}

fn remember_landmark(read: &mut HistoryRead, index: usize, message_id: &str, sha: &str, offset: usize) {
    if message_id.is_empty() || sha.is_empty() { return; }
    if read.landmarks.iter().any(|mark| mark.index == index && mark.offset == offset && mark.sha == sha) { return; }
    read.landmarks.push(Landmark { index, message_id: message_id.to_string(), sha: sha.to_string(), offset });
    if read.landmarks.len() > 96 {
        read.landmarks.drain(32..64);
    }
}

fn earlier_landmark(read: &HistoryRead) -> Option<Landmark> {
    let mut best: Option<Landmark> = None;
    for msg in read.messages.values() {
        for mark in &read.landmarks {
            if mark.message_id == msg.message_id && mark.sha == msg.sha && mark.offset < msg.window_start {
                let replace = best.as_ref().is_none_or(|have| mark.offset > have.offset);
                if replace { best = Some(mark.clone()); }
            }
        }
    }
    if best.is_some() { return best; }
    read.landmarks.iter().find(|mark| !read.messages.contains_key(&mark.index)).cloned()
}

fn fractal_command(command: &str) -> bool {
    matches!(
        command,
        "help" | "?" | "new" | "project" | "provider" | "session" | "sessions"
            | "model" | "effort" | "stop" | "compact" | "revoke" | "clear"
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
        desk.bind_host_draft("A", "", 0);
        desk.set_composer("A", "альфа".into());
        let first = desk.edit_id("A");
        desk.note_draft_send("ack-a".into(), "A", "альфа");
        desk.select_local("B");
        desk.set_composer("B", "бета".into());
        desk.set_composer("A", "альфа!".into());
        let late = reply("ack-a", "draft.set", "accepted", "ok", json!({
            "session_id": "A", "draft_revision": 3, "client_edit_id": first.to_string(), "cleared": true
        }));
        assert!(desk.observe_draft_ack(&late));
        assert_eq!(desk.composer("A"), Some("альфа!"));
        assert_eq!(desk.composer("B"), Some("бета"));
        assert_eq!(desk.selected.as_deref(), Some("B"));
        assert_eq!(desk.draft_revision("A"), Some(3), "accepted older edit still advances the save basis");
        let next = desk.draft_intent("A", "альфа!").unwrap();
        assert_eq!(next.payload["expected_draft_revision"], json!(3));
        let edit = desk.edit_id("A");
        desk.note_draft_send("save-new".into(), "A", "альфа!");
        assert!(desk.observe_draft_ack(&reply("save-new", "draft.set", "accepted", "ok", json!({
            "session_id":"A","draft_revision":4,"client_edit_id":edit.to_string(),"cleared":false
        }))));
        assert!(!desk.dirty_sessions().iter().any(|(id, _)| id == "A"));
    }

    #[test]
    fn send_keeps_the_session_captured_at_the_gesture() {
        let mut desk = Desk::new();
        desk.bind_host_draft("A", "", 1);
        desk.set_composer("A", "ход A".into());
        let edit = desk.edit_id("A");
        let capture = desk.capture_send("A", "ход A", 7).unwrap();
        desk.remember_send("send-a".into(), capture);
        desk.select_local("B");
        desk.bind_host_draft("B", "", 1);
        desk.set_composer("B", "ход B".into());
        assert_eq!(desk.send_target("send-a"), Some("A"));
        let rejected = reply("send-a", "chat.send", "rejected", "busy", Value::Null);
        assert!(desk.observe_send(&rejected).is_none());
        assert_eq!(desk.composer("A"), Some("ход A"));
        assert_eq!(desk.composer("B"), Some("ход B"));
        let capture = desk.capture_send("A", "ход A", 7).unwrap();
        desk.remember_send("send-a2".into(), capture);
        desk.observe_send(&reply("send-a2", "chat.send", "accepted", "ok", json!({"attempt_id": "t1"}))).unwrap();
        assert_eq!(desk.composer("A"), Some("ход A"), "accepted без draft_ack не чистит ввод");
        let capture = desk.capture_send("A", "ход A", 7).unwrap();
        desk.remember_send("send-a3".into(), capture);
        desk.observe_send(&reply("send-a3", "chat.send", "accepted", "ok", json!({
            "attempt_id": "t1",
            "config_revision": 7,
            "draft_ack": {"session_id": "A", "draft_revision": 2, "client_edit_id": edit.to_string(), "cleared": true}
        }))).unwrap();
        assert_eq!(desk.composer("A"), Some(""));
        assert_eq!(desk.composer("B"), Some("ход B"));
    }

    #[test]
    fn send_refusal_keeps_the_source_cause_and_both_session_drafts() {
        for (code, cause) in [
            ("instruction_unavailable", "project passport exceeds 32KiB; draft preserved"),
            ("instruction_unavailable", "project passport is not UTF-8; draft preserved"),
            ("stale_attachment", "selected file changed; draft preserved"),
            ("stale_attachment", "selected file is missing; draft preserved"),
        ] {
            let mut desk = Desk::new();
            desk.bind_host_draft("A", "", 1);
            desk.set_composer("A", "unsent A".into());
            let capture = desk.capture_send("A", "unsent A", 7).unwrap();
            desk.remember_send("send-a".into(), capture);
            desk.select_local("B");
            desk.bind_host_draft("B", "", 1);
            desk.set_composer("B", "unsent B".into());
            let mut rejected = reply("send-a", "chat.send", "rejected", code, Value::Null);
            rejected.message = cause.into();
            assert!(desk.observe_send(&rejected).is_none());
            assert!(desk.last_notice.contains(code) && desk.last_notice.contains(cause));
            assert_eq!(desk.composer("A"), Some("unsent A"));
            assert_eq!(desk.composer("B"), Some("unsent B"));
            assert_eq!(desk.selected.as_deref(), Some("B"));
        }
    }

    #[test]
    fn unknown_send_keeps_its_cause_uncertainty_and_no_retry_guard() {
        let mut desk = Desk::new();
        desk.bind_host_draft("A", "", 1);
        desk.set_composer("A", "retained draft".into());
        let capture = desk.capture_send("A", "retained draft", 7).unwrap();
        desk.remember_send("send-a".into(), capture);
        let mut unknown = reply("send-a", "chat.send", "unknown", "ipc_unknown", Value::Null);
        unknown.message = "No matching host acknowledgment".into();
        assert!(desk.observe_send(&unknown).is_none());
        assert!(desk.last_notice.contains("No matching host acknowledgment"));
        assert!(desk.last_notice.contains("повтора нет"));
        assert_eq!(desk.composer("A"), Some("retained draft"));
        assert_eq!(desk.send_target("send-a"), Some("A"));
        assert!(desk.composers["A"].uncertain);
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
        assert!(admit(&Desk::new().list_projects_intent(None), 1).is_err());
        assert!(admit(&Desk::new().list_sessions_intent(None, None), 2).is_ok());
    }

    #[test]
    fn attachment_chip_is_not_delivery_and_failure_keeps_the_draft() {
        let mut desk = Desk::new();
        desk.bind_host_draft("A", "", 1);
        desk.set_composer("A", "смотри файл".into());
        let (local, intent) = desk.stage_attachment("A", r"C:\work\заметка.txt").unwrap();
        assert!(admit(&intent, 1).is_err());
        assert_eq!(desk.attachments["A"][0].state, "chosen");
        assert!(desk.capture_send("A", "смотри файл", 1).is_err());
        assert_eq!(desk.composer("A"), Some("смотри файл"));
        desk.bind_prepare("prep".into(), "A", &local).unwrap();
        desk.observe_attachment(&reply("prep", OP_ATTACHMENT_PREPARE, "rejected", "missing", Value::Null));
        assert_eq!(desk.attachments["A"][0].state, "failed");
        assert!(desk.capture_send("A", "смотри файл", 1).is_err());
        desk.attachments.get_mut("A").unwrap().clear();
        let (local, _) = desk.stage_attachment("A", r"C:\work\заметка.txt").unwrap();
        desk.bind_prepare("prep2".into(), "A", &local).unwrap();
        desk.observe_attachment(&reply("prep2", OP_ATTACHMENT_PREPARE, "accepted", "ok", json!({
            "id": "att-1", "revision": 2, "sha256": "abc", "name": "заметка.txt",
            "mime": "text/plain", "size_bytes": 12, "origin": "explicit_user_file"
        })));
        assert_eq!(desk.attachments["A"][0].state, "staged");
        assert_eq!(desk.attachments["A"][0].state, "staged", "prepare is a host reference, not native delivery");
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
        face.revision = Some(4);
        face.models = vec!["старая".into(), "новая".into()];
        let intent = desk.request_model("A", "новая", "xhigh").unwrap();
        assert_eq!(intent.payload["expected_config_revision"], json!(4));
        assert_eq!(desk.config["A"].past_turn_label, "ход: старая");
        assert!(desk.config["A"].pending);
        assert_eq!(desk.config["A"].effective_model, "старая");
        assert!(desk.request_model("A", "нет-такой", "xhigh").is_err());
        desk.note_config("cfg".into(), "A");
        desk.observe_config("A", &reply("cfg", "chat.config", "accepted", "ok", json!({
            "revision": 5,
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
        desk.config.entry("A".into()).or_default().revision = Some(2);
        assert!(desk.native_submit("A", "/fractal compact").unwrap().is_none(), "Fractal namespace stays distinct");
        let intent = desk.native_submit("A", "/compact now").unwrap().unwrap();
        assert_eq!(intent.payload["expected_config_revision"], json!(2));
        assert_eq!(intent.op, OP_NATIVE_COMMAND);
        assert_eq!(intent.payload["command_id"], "cmd-compact");
        assert!(admit(&intent, 1).is_err());
        assert!(desk.native_submit("A", "/help").unwrap().is_none());
        desk.set_commands("A", "unsupported", Vec::new());
        assert!(desk.native_submit("A", "/native compact").unwrap_err().contains("unsupported"));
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
    fn runtime_uses_explicit_outcome_and_keeps_native_background_distinct() {
        let mut value=json!({"session_id":"A","actor_id":null,"attempt_id":null,"connection_epoch":1,
            "host_epoch":1,"phase":"idle","busy":false,"ready":true,"observed_at":1,"cause":null,"timings":[],
            "owned_active_processes":0,"owned_baseline_processes":0,"native_background_pending":false});
        let typed:fractal_execution::presentation::RuntimeView=serde_json::from_value(value.clone()).unwrap();
        let idle=runtime_line(&serde_json::to_value(typed).unwrap());
        assert!(idle.contains("исход пока не подтверждён"),"idle and zero processes are not terminal evidence");
        value["native_background_pending"]=json!(true);
        value["outcome"]=json!({"attempt_id":"attempt-A","state":"complete","source":"native_terminal","observed_at":1,
            "connection_epoch":1,"native_session_id":null,"native_turn_id":null,"cause":null});
        let typed:fractal_execution::presentation::RuntimeView=serde_json::from_value(value).unwrap();
        let observed=runtime_line(&serde_json::to_value(typed).unwrap());
        assert!(observed.contains("исход: complete"));
        assert!(observed.contains("Фоновая активность native ещё наблюдается"));
        assert!(!observed.contains("результат принят"));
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
        assert_eq!(desk.recovery_offer("A",Some("attempt-A"), false), RecoveryOffer::Reattach);
        assert!(desk.confirm_continue("A").is_err());
        desk.set_recovery("A", RecoveryFace {
            state: "interrupted".into(), can_continue: true, continuation_kind: "fresh_linked".into(),
            basis_revision: 9, known: true, ..RecoveryFace::default()
        });
        assert_eq!(desk.recovery_offer("A",None, false), RecoveryOffer::Continue);
        let intent = desk.confirm_continue("A").unwrap();
        assert_eq!(intent.op, OP_SESSION_CONTINUE);
        assert_eq!(intent.payload["basis_revision"], 9);
        assert_eq!(intent.payload["kind"], "fresh_linked");
        assert!(admit(&intent, 1).is_err());
        desk.set_recovery("A", RecoveryFace { state: "unknown".into(), known: true, ..RecoveryFace::default() });
        assert_eq!(desk.recovery_offer("A",None, false), RecoveryOffer::Reconcile);
        assert!(desk.confirm_continue("A").unwrap_err().contains("не отправляются"));
        assert_eq!(desk.recovery_offer("B",None, true), RecoveryOffer::Reconcile);
    }

    #[test]
    fn native_terminal_defeats_cached_and_late_running_inspect_without_losing_continue() {
        fn runtime(at:u64, attempt:Option<&str>, state:Option<&str>) -> RuntimeView {
            serde_json::from_value(json!({"session_id":"A","actor_id":"actor-A","attempt_id":attempt,
                "connection_epoch":7,"host_epoch":1,"phase":if attempt.is_some(){"running"}else{"idle"},
                "busy":attempt.is_some(),"ready":true,"observed_at":at,"cause":null,"timings":[],
                "outcome":state.map(|state|json!({"attempt_id":"attempt-A","state":state,"source":"native_terminal",
                    "observed_at":at,"connection_epoch":7,"native_session_id":null,"native_turn_id":null,"cause":null}))})).unwrap()
        }
        fn inspect(id:&str, view:&RuntimeView, state:&str, continuation:bool) -> HostReply {
            HostReply{request_id:id.into(),op:OP_SESSION_INSPECT.into(),outcome:"accepted".into(),code:"ok".into(),message:String::new(),
                result:json!({"summary":{"id":"A"},"runtime":view,"recovery":{"state":state,
                    "can_reattach":state=="running","can_continue":continuation,
                    "continuation_kind":if continuation{Some("native_resume")}else{None},"basis_revision":12}})}
        }
        let mut desk=Desk::new();
        let running=runtime(10,Some("attempt-A"),None);
        desk.inspect_intent("A");desk.note_inspect("running".into(),"A",false);
        desk.observe_inspect("A",&inspect("running",&running,"running",false)).unwrap();
        assert_eq!(desk.recovery_offer("A",None,false),RecoveryOffer::Reattach);
        desk.inspect_intent("A");desk.note_inspect("late".into(),"A",false);
        let failed=runtime(20,None,Some("failed"));
        desk.observe_runtime("A",failed.clone());
        assert_eq!(desk.recovery_offer("A",None,false),RecoveryOffer::Failed,"broadcast native failure supersedes the earlier running inspection");
        assert_eq!(desk.recovery_offer("A",Some("attempt-A"),false),RecoveryOffer::Failed,"stale same-attempt in_flight cannot revive its terminal");
        assert_eq!(desk.recovery_offer("A",Some("attempt-B"),false),RecoveryOffer::Reattach,"a genuinely newer session attempt is not retired by A's terminal");
        desk.observe_inspect("A",&inspect("late",&running,"running",false)).unwrap();
        assert_eq!(desk.recovery_offer("A",None,false),RecoveryOffer::Failed,"late running inspect cannot revive a terminal attempt");
        let mut same_tick=running.clone();same_tick.observed_at=20;
        desk.inspect_intent("A");desk.note_inspect("same-tick".into(),"A",false);
        desk.observe_inspect("A",&inspect("same-tick",&same_tick,"running",false)).unwrap();
        assert_eq!(desk.recovery_offer("A",None,false),RecoveryOffer::Failed,"same-millisecond running A cannot revive terminal A");
        let mut foreign=runtime(25,None,Some("complete"));foreign.host_epoch=2;
        desk.inspect_intent("A");desk.note_inspect("foreign".into(),"A",false);
        desk.observe_inspect("A",&inspect("foreign",&foreign,"idle",false)).unwrap();
        assert_eq!(desk.recovery_offer("A",None,false),RecoveryOffer::Failed,"another host incarnation cannot replace the current failure");
        assert!(desk.confirm_continue("A").is_err());
        let mut unknown=runtime(30,None,Some("unknown"));unknown.outcome.as_mut().unwrap().source=OutcomeSource::Recovery;
        desk.observe_runtime("A",unknown);
        assert_eq!(desk.recovery_offer("A",None,false),RecoveryOffer::Reconcile,"Unknown is never idle/success");
        assert_eq!(desk.recovery_offer("A",Some("attempt-A"),false),RecoveryOffer::Reconcile,"stale same-attempt header does not turn Unknown into alive");
        let mut wrong_connection=runtime(40,None,Some("complete"));wrong_connection.connection_epoch=Some(8);
        desk.observe_runtime("A",wrong_connection);
        assert_eq!(desk.recovery_offer("A",None,false),RecoveryOffer::Reconcile,"a previous connection's terminal is not accepted as this one's success");
        assert_eq!(desk.recovery_offer("A",Some("attempt-A"),false),RecoveryOffer::Reconcile,"foreign outcome plus stale same-attempt header remains unresolved");
        let completed=runtime(45,None,Some("completed"));
        desk.observe_runtime("A",completed.clone());
        assert_eq!(desk.recovery_offer("A",None,false),RecoveryOffer::Idle,"the actual host vocabulary is completed");
        assert_eq!(desk.recovery_offer("A",Some("attempt-A"),false),RecoveryOffer::Idle,"a stale header cannot revive canonical completion");
        let mut background=completed;background.observed_at=46;background.native_background_pending=true;
        desk.observe_runtime("A",background);
        assert_eq!(desk.recovery_offer("A",None,false),RecoveryOffer::Reconcile,"a completed typed turn does not resolve observed background tasks");
        desk.observe_runtime("A",runtime(47,None,Some("complete")));
        assert_eq!(desk.recovery_offer("A",None,false),RecoveryOffer::Idle,"legacy complete remains readable");
        desk.observe_runtime("A",runtime(48,None,Some("completion")));
        assert_eq!(desk.recovery_offer("A",None,false),RecoveryOffer::Reconcile,"unrecognized vocabulary never invents completion");
        let cancelled=runtime(50,None,Some("cancelled"));
        desk.inspect_intent("A");desk.note_inspect("fresh".into(),"A",false);
        desk.observe_inspect("A",&inspect("fresh",&cancelled,"interrupted",true)).unwrap();
        assert_eq!(desk.recovery_offer("A",None,false),RecoveryOffer::Continue);
        let continuation=desk.confirm_continue("A").unwrap();
        assert_eq!(continuation.payload["basis_revision"],12);assert_eq!(continuation.payload["kind"],"native_resume");
        desk.observe_runtime("A",runtime(60,Some("attempt-B"),Some("failed")));
        assert_eq!(desk.recovery_offer("A",None,false),RecoveryOffer::Reattach,"an actual newer turn remains running");
        for state in ["refused","max_tokens","unknown"] {
            let mut negative=Desk::new();let observed=runtime(20,None,Some(state));
            negative.observe_runtime("A",observed);
            assert_eq!(negative.recovery_offer("A",Some("attempt-A"),false),RecoveryOffer::Reconcile,"known non-success terminal {state} does not revive the old attempt");
            let old=runtime(20,Some("attempt-A"),None);
            negative.inspect_intent("A");negative.note_inspect("late-negative".into(),"A",false);
            assert!(!negative.observe_inspect("A",&inspect("late-negative",&old,"running",false)).unwrap(),"same-tick stale running cannot replace {state}");
            assert_eq!(negative.recovery_offer("A",Some("attempt-A"),false),RecoveryOffer::Reconcile);
        }
        let mut cleanup=runtime(30,Some("attempt-A"),Some("unknown"));
        cleanup.phase="cleanup_pending".into();cleanup.outcome.as_mut().unwrap().source=OutcomeSource::TransportFailure;
        let mut negative=Desk::new();negative.observe_runtime("A",cleanup);
        assert_eq!(negative.recovery_offer("A",Some("attempt-A"),false),RecoveryOffer::Reconcile,"transport-unknown resource cleanup is not a live native turn");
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

    #[test]
    fn catalogue_pages_keep_the_cursor_and_do_not_mix_revisions() {
        let mut desk = Desk::new();
        let mut items = Vec::new();
        for index in 0..128 {
            items.push(json!({"id": format!("s{index}"), "title": format!("сессия {index}"), "provider": "grok", "recovery_state": "idle", "message_count": 1}));
        }
        desk.accept_session_page(&json!({"items": items, "next": "opaque-next", "complete": false, "revision": 3}), false).unwrap();
        assert!(desk.session_display_count().is_none());
        assert!(desk.sessions_can_continue());
        let more = desk.continue_sessions().unwrap();
        assert_eq!(more.payload["cursor"], json!("opaque-next"));
        assert_eq!(more.payload["all"], json!(true));
        let stale = json!({"items": [{"id": "foreign", "title": "чужая", "provider": "grok", "recovery_state": "idle"}], "next": "other", "complete": false, "revision": 9});
        assert!(desk.accept_session_page(&stale, true).is_err());
        assert_eq!(desk.sessions.len(), 128);
        assert!(!desk.sessions.iter().any(|row| row.id == "foreign"));
        desk.accept_session_page(&json!({
            "items": [{"id": "s128", "title": "последняя", "provider": "grok", "recovery_state": "idle", "message_count": 1}],
            "next": null, "complete": true, "revision": 3
        }), true).unwrap();
        assert_eq!(desk.session_display_count(), Some(129));
        assert_eq!(desk.sessions.last().unwrap().id, "s128");
        assert!(!desk.sessions_can_continue());
    }

    #[test]
    fn history_window_reaches_past_the_cache_without_gluing_revisions() {
        let mut desk = Desk::new();
        let chunk = "я".repeat(200_000);
        let pages = 6;
        let mut offset = 0usize;
        let total = chunk.len() * pages;
        for page in 0..pages {
            let intent = desk.next_history("sess-big").unwrap();
            assert_eq!(intent.op, "history.page");
            let request = format!("read-{page}");
            desk.arm_history(&request, "sess-big");
            let body = if page == 0 { format!("HEAD{chunk}") } else if page + 1 == pages { format!("{chunk}TAIL") } else { chunk.clone() };
            let start = offset;
            offset += body.len();
            let next = if page + 1 == pages {
                Value::Null
            } else {
                json!({"index": 0, "offset": offset, "message_id": "huge", "body_sha256": "same"})
            };
            let payload = json!({
                "session_id": "sess-big",
                "fragments": [{
                    "index": 0, "message_id": "huge", "role": "tool", "author": "tool",
                    "status": "complete", "meta": "", "updated_at": 1,
                    "body_sha256": "same", "body_offset": start, "body_total_bytes": total,
                    "body": body, "message_complete": page + 1 == pages
                }],
                "next": next,
                "complete": page + 1 == pages
            });
            desk.observe_history(&reply(&request, "history.page", "accepted", "ok", payload)).unwrap();
        }
        assert!(desk.cache_bytes() <= 2_000_000);
        let shown = desk.reading_text("sess-big");
        assert!(shown.contains("TAIL"), "хвост тела достижим в окне чтения");
        assert!(desk.history_can_read_earlier("sess-big"));
        assert!(!shown.contains("HEAD"), "обрезанное окно не притворяется началом");
        let earlier = desk.read_earlier("sess-big").unwrap();
        assert!(earlier.payload.get("cursor").is_some());
        desk.arm_history("read-head", "sess-big");
        let head = json!({
            "session_id": "sess-big",
            "fragments": [{
                "index": 0, "message_id": "huge", "role": "tool", "author": "tool",
                "status": "complete", "meta": "", "body_sha256": "same", "body_offset": 0,
                "body_total_bytes": total, "body": "HEAD", "message_complete": false
            }],
            "next": {"index": 0, "offset": 4, "message_id": "huge", "body_sha256": "same"},
            "complete": false
        });
        desk.observe_history(&reply("read-head", "history.page", "accepted", "ok", head)).unwrap();
        let head_view = desk.history_body("sess-big", "huge").unwrap_or("");
        assert!(head_view.starts_with("HEAD"));
        assert!(!head_view.contains("TAIL"), "другой диапазон не склеен с хвостом");
        desk.arm_history("read-changed", "sess-big");
        let changed = json!({
            "session_id": "sess-big",
            "fragments": [{
                "index": 0, "message_id": "huge", "role": "tool", "author": "tool",
                "status": "complete", "meta": "", "body_sha256": "other", "body_offset": 0,
                "body_total_bytes": 3, "body": "NEW", "message_complete": true
            }],
            "next": null, "complete": true
        });
        desk.observe_history(&reply("read-changed", "history.page", "accepted", "ok", changed)).unwrap();
        assert_eq!(desk.history_body("sess-big", "huge"), Some("NEW"));
        assert!(!desk.history_note("sess-big").contains("отправ"));
    }

    #[test]
    fn reverse_attachment_replies_follow_the_request_not_the_basename() {
        let mut desk = Desk::new();
        desk.bind_host_draft("A", "", 1);
        let (left, _) = desk.stage_attachment("A", r"C:\one\заметка.txt").unwrap();
        let (right, _) = desk.stage_attachment("A", r"C:\two\заметка.txt").unwrap();
        desk.bind_prepare("right-req".into(), "A", &right).unwrap();
        desk.bind_prepare("left-req".into(), "A", &left).unwrap();
        desk.observe_attachment(&reply("right-req", OP_ATTACHMENT_PREPARE, "accepted", "ok", json!({
            "id": "att-right", "revision": 1, "sha256": "bbb", "name": "заметка.txt",
            "mime": "text/plain", "size_bytes": 2, "origin": "explicit_user_file"
        })));
        desk.observe_attachment(&reply("left-req", OP_ATTACHMENT_PREPARE, "accepted", "ok", json!({
            "id": "att-left", "revision": 1, "sha256": "aaa", "name": "заметка.txt",
            "mime": "text/plain", "size_bytes": 2, "origin": "explicit_user_file"
        })));
        let chips = &desk.attachments["A"];
        assert_eq!(chips.iter().find(|chip| chip.local_id == left).unwrap().id, "att-left");
        assert_eq!(chips.iter().find(|chip| chip.local_id == right).unwrap().id, "att-right");
        assert_eq!(chips.iter().find(|chip| chip.local_id == left).unwrap().path, r"C:\one\заметка.txt");
        let intent = desk.detach_attachment("A", &left).unwrap();
        assert_eq!(intent.payload["id"], json!("att-left"));
        desk.bind_remove("rm".into(), "A", &left).unwrap();
        desk.observe_remove(&reply("rm", OP_ATTACHMENT_REMOVE, "rejected", "busy", Value::Null));
        assert!(desk.attachments["A"].iter().any(|chip| chip.local_id == left && chip.state == "staged"));
        let capture = desk.capture_send("A", "", 1).unwrap();
        assert_eq!(capture.attachment_refs.len(), 2);
    }

    #[test]
    fn late_side_reply_does_not_replace_the_primary_or_the_newer_row() {
        let mut desk = Desk::new();
        desk.select_local("primary");
        desk.set_composer("primary", "черновик".to_string());
        desk.accept_activity_page(&json!({
            "items": [
                {"id": "a", "session_id": "side-a", "phase": "running", "source": "host", "attempt_id": "t-a", "actor_id": "actor-a", "work_id": "w-a", "details_available": true, "observed_at": 1},
                {"id": "b", "session_id": "side-b", "phase": "wait", "wait_reason": "permission", "source": "host", "attempt_id": "t-b", "outcome": "unknown", "work_id": "w-b", "details_available": true, "observed_at": 2}
            ],
            "next": null, "complete": true, "revision": 2
        }), false).unwrap();
        assert!(desk.open_activity_row("work-w-a"));
        desk.note_inspect("side-1".into(), "side-a", true);
        assert!(desk.open_activity_row("work-w-b"));
        assert!(desk.side_session.is_none());
        assert!(!desk.side_input_enabled);
        assert_eq!(desk.selected.as_deref(), Some("primary"));
        desk.note_inspect("side-2".into(), "side-b", true);
        desk.observe_inspect("side-a", &reply("side-1", OP_SESSION_INSPECT, "accepted", "ok", json!({
            "summary": {"id": "side-a"},
            "draft": "чужой черновик",
            "runtime": {"phase": "running", "busy": true, "ready": true, "attempt_id": "t-a", "cause": {"code": "old", "message": "старое"}}
        }))).unwrap();
        assert!(!desk.side_body.contains("старое"));
        assert!(!desk.side_body.contains("чужой черновик"));
        assert!(desk.side_body.contains("t-b"));
        desk.observe_inspect("side-b", &reply("side-2", OP_SESSION_INSPECT, "accepted", "ok", json!({
            "summary": {"id": "side-b"},
            "runtime": {"phase": "wait", "busy": false, "ready": true, "attempt_id": "t-b", "cause": {"code": "perm", "message": "ждёт разрешение", "next_action": "ответить"}},
            "permissions": [{"session_id": "side-b", "connection_epoch": 9, "request": {"id": "perm-1", "title": "tool", "options": [{"id": "opt-9", "kind": "allow_once", "label": "once"}]}}]
        }))).unwrap();
        assert!(!desk.side_body.contains("ждёт разрешение"));
        assert!(!desk.side_body.contains("perm-1"));
        assert_eq!(desk.composer("primary"), Some("черновик"));
        assert_eq!(desk.selected.as_deref(), Some("primary"));
        assert_eq!(desk.permissions["side-b"][0].connection_epoch, 9);
        assert_eq!(desk.permissions["side-b"][0].options[0].0, "opt-9");
        assert!(desk.sends.is_empty());
    }

    #[test]
    fn config_revision_is_not_invented_and_a_late_ack_keeps_the_newer_request() {
        let mut desk = Desk::new();
        assert!(desk.request_model("A", "m", "e").unwrap_err().contains("неизвестна"));
        desk.note_observed_config("A", 5, "old", "low");
        let first = desk.request_model("A", "one", "mid").unwrap();
        desk.note_config("cfg-1".into(), "A");
        let second = desk.request_model("A", "two", "high").unwrap();
        assert_eq!(first.payload["expected_config_revision"], json!(5));
        assert_eq!(second.payload["expected_config_revision"], json!(5));
        desk.note_config("cfg-2".into(), "A");
        desk.observe_config("A", &reply("cfg-1", "chat.config", "accepted", "ok", json!({
            "revision": 6, "effective_model": "one", "effective_effort": "mid", "pending": false,
            "requested_model": "one", "models": [{"id": "one"}, {"id": "two"}]
        })));
        assert_eq!(desk.config["A"].requested_model, "two");
        assert!(desk.config["A"].pending);
        assert_eq!(desk.config["A"].effective_model, "one");
        desk.observe_config("A", &reply("cfg-2", "chat.config", "rejected", "stale_revision", Value::Null));
        assert_eq!(desk.config["A"].effective_model, "one");
        assert!(!desk.config["A"].pending);
        assert!(!desk.last_notice.contains("приняты реальным"));
    }

    #[test]
    fn empty_close_keeps_history_and_inspect_restores_refs() {
        let mut desk = Desk::new();
        desk.accept_session_page(&json!({
            "items": [{"id": "solo", "project_id": null, "title": "без проекта", "provider": "grok", "recovery_state": "interrupted"}],
            "next": null, "complete": true, "revision": 1
        }), false).unwrap();
        desk.select_local("solo");
        desk.close_local("solo");
        assert!(desk.selected.is_none());
        assert!(desk.open_tabs.is_empty());
        assert!(desk.sessions.iter().any(|row| row.id == "solo"));
        desk.observe_inspect("solo", &reply("look", OP_SESSION_INSPECT, "accepted", "ok", json!({
            "summary": {"id": "solo"},
            "draft": "черновик",
            "draft_revision": 4,
            "attachment_refs": [{"id": "att-9", "revision": 3, "sha256": "abc", "name": "a.txt", "mime": "text/plain", "size_bytes": 4, "origin": "explicit_user_file"}],
            "config": {"revision": 8, "requested_model": "m", "requested_effort": "e", "modes": [{"id": "workspace-write", "label": "write", "supported": true, "enforcement": "cooperative", "reason": "не sandbox"}]},
            "recovery": {"state": "interrupted", "can_continue": true, "continuation_kind": "continue", "basis_revision": 4}
        }))).unwrap();
        assert_eq!(desk.composer("solo"), Some("черновик"));
        assert_eq!(desk.attachments["solo"][0].id, "att-9");
        assert_eq!(desk.known_config_revision("solo"), Some(8));
        assert_eq!(desk.config["solo"].modes[0].enforcement, "cooperative");
        assert_eq!(desk.recovery_offer("solo",None, false), RecoveryOffer::Continue);
    }

    #[test]
    fn activity_rows_keep_host_state_apart_from_the_last_event() {
        let mut desk = Desk::new();
        desk.accept_activity_page(&json!({
            "revision": 4,
            "complete": true,
            "items": [
                {"id": "actor-s1", "session_id": "s1", "work_id": "w-stop", "attempt_id": "parent-turn", "phase": "streaming", "source": "host_observed", "observed_at": 0, "details_available": false, "provider": "codex"},
                {"id": "prepared:codex", "provider": "codex", "phase": "warm", "source": "native_prepare_observed", "observed_at": 0, "details_available": false},
                {"id": "evt-b", "session_id": "s1", "work_id": "w-b", "phase": "assignment_accepted", "source": "control/owner", "observed_at": 2000, "attempt_id": "att-b", "details_available": true, "wait_reason": "attempt.presend", "provider": "codex+dsh"},
                {"id": "evt-run", "session_id": "s1", "work_id": "w-stop", "phase": "stopped", "outcome": "stopped_before_return", "source": "control/owner", "observed_at": 3000, "attempt_id": "att-run", "details_available": true, "wait_reason": "attempt.started"},
                {"id": "evt-term", "session_id": "s1", "work_id": "w-term", "phase": "continuation_terminal", "outcome": "continuation_terminal", "source": "control/owner", "observed_at": 6000, "attempt_id": "att-child", "details_available": true, "wait_reason": "continuation.terminal"}
            ]
        }), false).unwrap();
        let actor = desk.activity.iter().find(|row| row.id == "actor-s1").unwrap();
        let (actor_title, actor_detail) = activity_caption(actor);
        assert!(actor_title.starts_with("снимок"));
        assert!(!actor_title.contains("поручение"));
        assert!(actor_detail.contains("адрес сессии s1"));
        assert!(actor_detail.contains("работа w-stop"));
        assert!(desk.open_activity_row("actor-s1"));
        assert!(desk.side_session.is_none());
        assert!(desk.side_reason.contains("Снимок"));
        assert!(desk.open_activity_row("prepared:codex"));
        assert!(desk.side_title.starts_with("снимок"));
        assert!(desk.side_session.is_none());
        let work = desk.activity.iter().find(|row| row.id == "work-w-b").unwrap();
        let (title, detail) = activity_caption(work);
        assert_eq!(title, "поручение принято");
        assert!(detail.contains("исход неизвестно"));
        assert!(detail.contains("событие attempt.presend"));
        assert!(detail.contains("время 2000"));
        assert!(detail.contains("попытка att-b"));
        assert!(detail.contains("адрес сессии s1"));
        assert!(detail.contains("работа w-b"));
        assert!(desk.open_activity_row("work-w-b"));
        assert!(desk.side_session.is_none());
        assert!(!desk.side_input_enabled);
        assert!(!desk.side_body.contains("session.inspect"));
        let stopped = desk.activity.iter().find(|row| row.id == "work-w-stop").unwrap();
        let (stop_title, stop_detail) = activity_caption(stopped);
        assert!(stop_title.contains("остановлено"));
        assert!(stop_detail.contains("исход stopped_before_return"));
        assert!(!stop_title.contains("процесс запущен"));
        assert!(stop_detail.contains("событие attempt.started"));
        assert!(stop_detail.contains("время 3000"));
        assert!(stop_detail.contains("работа w-stop"));
        let terminal = desk.activity.iter().find(|row| row.id == "work-w-term").unwrap();
        let (term_title, term_detail) = activity_caption(terminal);
        assert!(term_title.contains("продолжение завершено"));
        assert!(term_detail.contains("событие continuation.terminal"));
        assert!(term_detail.contains("время 6000"));
        assert!(term_detail.contains("адрес сессии s1"));
        assert!(term_detail.contains("работа w-term"));
        desk.accept_activity_page(&json!({
            "revision": 4, "complete": true,
            "items": [{"id": "evt-run", "session_id": "s1", "work_id": "w-stop", "phase": "stopped", "outcome": "stopped_before_return", "source": "control/owner", "observed_at": 3000, "attempt_id": "att-run", "details_available": true, "wait_reason": "attempt.started"}]
        }), false).unwrap();
        assert_eq!(desk.activity.iter().find(|row| row.id == "work-w-stop").unwrap().observed_at, 3000);
    }

    #[test]
    fn activity_next_page_keeps_the_held_tail_and_the_recorded_time() {
        let mut desk = Desk::new();
        desk.note_activity_filter(Some("parent".into()));
        let views: Vec<fractal_execution::presentation::ActivityView> = (0..129).map(|index| {
            fractal_execution::presentation::ActivityView {
                id: format!("event-{index}"),
                event_id: Some(format!("event-{index}")),
                parent_id: None,
                session_id: Some("parent".into()),
                work_id: Some(format!("w{index}")),
                attempt_id: Some("att".into()),
                actor_id: None,
                provider: Some("codex+dsh".into()),
                phase: "issued".into(),
                wait_reason: Some("attempt.presend".into()),
                outcome: None,
                observed_at: 1_700_000_000_000,
                source: "control/owner".into(),
                details_available: true,
            }
        }).collect();
        let filter = "activity:parent@1";
        let page = fractal_execution::presentation::page_items(&views, 7, filter, None).unwrap();
        assert!(!page.complete, "129 works do not fit one activity page");
        desk.accept_activity_page(&serde_json::to_value(&page).unwrap(), false).unwrap();
        assert_eq!(desk.activity.len(), 128);
        assert!(desk.activity.iter().all(|row| row.id.starts_with("work-")));
        let head = desk.activity_query(None);
        assert_eq!(head.payload["session_id"], json!("parent"));
        assert!(head.payload.get("cursor").is_none());
        let more = desk.continue_activity().unwrap();
        assert_eq!(more.op, OP_ACTIVITY_PAGE);
        assert_eq!(more.payload["session_id"], json!("parent"));
        let cursor = more.payload["cursor"].as_str().unwrap();
        let tail = fractal_execution::presentation::page_items(&views, 7, filter, Some(cursor)).unwrap();
        assert!(tail.complete);
        desk.accept_activity_page(&serde_json::to_value(&tail).unwrap(), true).unwrap();
        assert_eq!(desk.activity.len(), 129);
        assert!(desk.activity_holds());
        let mut refresh = page.clone();
        refresh.items[0].observed_at = 1_700_000_000_000;
        refresh.items[0].wait_reason = Some("attempt.started".into());
        desk.accept_activity_retained(&serde_json::to_value(&refresh).unwrap()).unwrap();
        assert_eq!(desk.activity.len(), 129, "a head refresh must not drop the later page");
        let first = desk.activity.iter().find(|row| row.id == "work-w0").unwrap();
        assert_eq!(first.observed_at, 1_700_000_000_000);
        assert_eq!(first.wait_reason, "attempt.started");
        let last = desk.activity.iter().find(|row| row.id == "work-w128").unwrap();
        assert_eq!(last.observed_at, 1_700_000_000_000);
        assert!(desk.activity_query(None).payload.get("session_id").is_some());
        let shown = super::activity_observed(1_700_000_000_000);
        assert!(shown.contains("2023-11-14"));
        assert!(shown.contains("UTC"));
        assert_eq!(shown, super::activity_observed(1_700_000_000_000));
    }
}
