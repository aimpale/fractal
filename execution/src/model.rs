use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const PROVIDERS: [&str; 4] = ["codex", "grok", "dsh", "mlai"];
pub const STATE_VERSION: u32 = 4;
pub const MODE_CHAT: &str = "chat";
pub const MODE_CODEX_DSH_PRIVATE_V1: &str = "codex-dsh-private-v1";
/// Selected logical primary returns on its existing native thread.
/// Must stay equal to `fractal_control::route::MODE_ADDRESSED`.
pub const MODE_ADDRESSED_RETURN_V1: &str = "addressed-return-v1";

pub use fractal_control::model::{ConfirmedAddressedReplacement, ResultRef};

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn new_id(prefix: &str) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{}-{n}", now_ms())
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AppState {
    pub version: u32,
    /// Last host epoch allocated on this home. A fresh writer never reuses it.
    pub host_epoch_last: u64,
    /// False means the previous host did not complete a graceful shutdown.
    pub clean_shutdown: bool,
    pub projects: Vec<Project>,
    /// Logical sessions with no project binding. Not a personal product area.
    pub unbound_sessions: Vec<Session>,
    pub active_project: Option<String>,
    pub active_session: Option<String>,
    pub last_provider: String,
    pub works: Vec<WorkRecord>,
    pub receipts: Vec<ReceiptRecord>,
    /// Durable default desktop view. A live viewer's focus is not this record.
    pub presentation: PresentationState,
    /// Changes when project/session membership or visible headers change, not per token.
    pub index_revision: u64,
    /// Restrictive only: an opaque native approval may persist beyond a session.
    pub native_scope_restrictions: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct PresentationState {
    pub revision: u64,
    pub open_sessions: Vec<String>,
    pub selected_session: Option<String>,
    pub selected_project: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct StoredAttachment {
    pub id: String,
    pub revision: u64,
    pub sha256: String,
    pub name: String,
    pub mime: String,
    pub size_bytes: u64,
    pub origin: String,
    pub source_path: String,
    pub staged_rel: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LinkedContext {
    pub origin: String,
    pub source_session_id: String,
    pub source_attempt_id: Option<String>,
    pub source_recovery_basis: u64,
    pub text: String,
    pub sha256: String,
    pub truncated: bool,
    pub created_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DraftRestoreGuard {
    pub attempt_id: String,
    pub source_revision: u64,
    pub cleared_revision: u64,
    pub client_edit_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all="snake_case")]
pub enum OutcomeSource { NativeTerminal, AdapterRejection, TransportFailure, HostPreDispatchStop, Recovery }

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ObservedOutcome {
    pub attempt_id: String,
    pub state: String,
    pub source: OutcomeSource,
    pub observed_at: u64,
    pub connection_epoch: Option<u64>,
    pub native_session_id: Option<String>,
    pub native_turn_id: Option<String>,
    pub cause: Option<crate::presentation::SafeCause>,
}

/// Last ordinary turn actually handed to a native adapter. `stage` is one of
/// `queued`, `written`, `accepted`, `terminal`, or `not-sent`; the model,
/// effort and cwd are the exact values used for that turn, not the later
/// requested selection or the adapter-reported effective values.
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct SentTurn {
    pub attempt_id: String,
    pub stage: String,
    pub model: String,
    pub effort: String,
    pub cwd: String,
    pub connection_id: String,
    pub native_thread_id: String,
    pub native_turn_id: String,
    pub observed_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub path: String,
    pub sessions: Vec<Session>,
    pub active_session: Option<String>,
}

/// Facts a verified ordinary provider switch replaced. The old provider and
/// native thread stay restorable until the new route confirms its own id; the
/// continuation is bounded session history handed to the new adapter with the
/// next explicit ordinary input. It never carries a native thread address.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct SwitchOrigin {
    pub provider: String,
    pub native_session_id: Option<String>,
    /// Requested native mode of the replaced binding. It is not a verified
    /// dsh effect, so the active session clears it and only a rollback or a
    /// switch back restores it.
    pub requested_mode: String,
    /// Provider-specific model and effort selection of the replaced binding.
    /// They are not dsh settings, so the active session clears them until dsh
    /// reports its own; a rollback or a switch back restores them.
    pub model: String,
    pub effort: String,
    pub continuation: String,
}

/// Address of the release passport an ordinary card decision authorizes.
///
/// The decision is the independent issuance: the window verified exactly this
/// object at this bytes digest. A caller that presents a passport only presents
/// that address; it never chooses the object from its own request.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct PassportAddress {
    pub path: String,
    pub sha256: String,
    pub source: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DelegationProposal {
    pub id: String,
    pub status: String,
    pub goal: String,
    pub criteria: String,
    pub project_root: String,
    pub project_id: String,
    pub native_thread_id: String,
    pub native_turn_id: String,
    pub attempt_id: String,
    pub call_id: String,
    pub context_generation: u64,
    pub config_revision: u64,
    pub prior_grant: Option<(String, u64, String)>,
    pub work_id: Option<String>,
    pub grant_id: Option<String>,
    /// Address issued with this decision; absent for ordinary cards.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passport: Option<PassportAddress>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Session {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegation_proposal: Option<DelegationProposal>,
    pub id: String,
    pub title: String,
    pub provider: String,
    pub native_session_id: Option<String>,
    /// Previous native thread addresses remain readable in the journal after a
    /// /clear or binding replacement.
    #[serde(default)]
    pub native_thread_history: Vec<String>,
    /// The current native thread was created provisionally and has received no
    /// written ordinary input yet. Such a binding is never resumed blindly.
    #[serde(default)]
    pub native_binding_provisional: bool,
    /// Set by a verified ordinary provider switch; `None` means this logical
    /// session still owns its original binding.
    #[serde(default)]
    pub switch_origin: Option<SwitchOrigin>,
    /// Durable current hosted-terminal metadata. Raw VT/token is never stored.
    #[serde(default)]
    pub terminal_id: String,
    #[serde(default)]
    pub terminal_alive: bool,
    #[serde(default)]
    pub terminal_background: bool,
    pub model: String,
    pub effort: String,
    pub messages: Vec<ChatMessage>,
    pub draft: String,
    pub draft_revision: u64,
    pub draft_edit_id: String,
    pub draft_restore_guard: Option<DraftRestoreGuard>,
    pub linked_context: Option<LinkedContext>,
    pub last_outcome: Option<ObservedOutcome>,
    /// Exact facts of the last ordinary input handed to native. Kept separate
    /// from `model`/`effort` (the current selection) and from the adapter's
    /// effective values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sent: Option<SentTurn>,
    /// A native session-wide approval may outlive this process binding.
    pub permission_scope_expanded: bool,
    /// The dsh launch ceiling for this logical session. A switch may carry
    /// only the exact preset mapped from the confirmed origin scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dsh_permission: Option<String>,
    pub config_revision: u64,
    pub requested_mode: String,
    pub attachments: Vec<StoredAttachment>,
    /// Observed crash/continue marker: idle, interrupted, or unknown.
    /// A live turn reports running from in_flight, not from this field alone.
    pub recovery_state: String,
    pub recovery_basis: u64,
    /// Neutral no-project scratch. Empty when the session has a project.
    pub scratch_path: String,
    pub updated_at: u64,
    pub in_flight: Option<String>,
    /// Explicit logical mode. Coordinated work stays distinct from ordinary chat.
    pub mode: String,
    /// Authority work record linked to this logical session, if any.
    pub work_id: Option<String>,
    /// Last explicit continue/inspect outcome. Not a second primary session.
    #[serde(default)]
    pub continuation_kind: String,
    #[serde(default)]
    pub continuation_outcome: String,
    #[serde(default)]
    pub continuation_attempt: String,
    #[serde(default)]
    pub continuation_linked: String,
    /// Direct-user trust for this logical session only. New sessions start false.
    #[serde(default)]
    pub session_trust: bool,
    /// E1 context generation. It changes when the native binding or the
    /// restored compatible context changes, so an old admission cannot be
    /// continued under a different context.
    #[serde(default)]
    pub context_generation: u64,
    /// Observed native context loss reason (e.g. contextCompaction). Empty
    /// means no observed loss for the current generation.
    #[serde(default)]
    pub context_lost_reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ChatMessage {
    pub id: String,
    pub role: String,
    pub author: String,
    pub body: String,
    pub status: String,
    pub meta: String,
    pub updated_at: u64,
    /// Native moderation.display policy for this assistant item. Empty means
    /// legacy/absent policy; `raw` is the bounded native display object.
    #[serde(default)]
    pub display_mode: String,
    #[serde(default)]
    pub display_raw: Option<String>,
    /// E1 origin assigned once to this accepted direct reply (or addressed
    /// operation). Empty for legacy records and non-user rows.
    #[serde(default)]
    pub origin_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Choice {
    pub id: String,
    pub label: String,
    pub detail: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelChoice {
    pub id: String,
    pub label: String,
    pub detail: String,
    pub efforts: Vec<Choice>,
    pub default_effort: String,
}

impl AppState {
    pub fn default_for(cwd: &Path) -> Self {
        let project = Project::new(cwd);
        Self {
            version: STATE_VERSION,
            host_epoch_last: 0,
            clean_shutdown: true,
            active_project: Some(project.id.clone()),
            active_session: None,
            projects: vec![project],
            unbound_sessions: Vec::new(),
            last_provider: "codex".into(),
            works: Vec::new(),
            receipts: Vec::new(),
            presentation: PresentationState::default(),
            index_revision: 0,
            native_scope_restrictions: Vec::new(),
        }
    }

    /// Fresh authority home: no invented project and no empty conversation.
    pub fn fresh() -> Self {
        Self {
            version: STATE_VERSION,
            host_epoch_last: 0,
            clean_shutdown: true,
            last_provider: "codex".into(),
            presentation: PresentationState::default(),
            ..Self::default()
        }
    }

    pub fn active_project(&self) -> Option<&Project> {
        let id = self.active_project.as_deref()?;
        self.projects.iter().find(|p| p.id == id)
    }

    pub fn active_project_mut(&mut self) -> Option<&mut Project> {
        let id = self.active_project.clone()?;
        self.projects.iter_mut().find(|p| p.id == id)
    }

    pub fn active_session(&self) -> Option<&Session> {
        let id = self.active_session.as_deref()?;
        self.projects
            .iter()
            .flat_map(|p| p.sessions.iter())
            .find(|s| s.id == id)
    }

    pub fn active_session_mut(&mut self) -> Option<&mut Session> {
        let id = self.active_session.clone()?;
        self.session_mut(&id)
    }

    pub fn iter_sessions(&self) -> impl Iterator<Item = &Session> {
        self.projects.iter().flat_map(|p| p.sessions.iter()).chain(self.unbound_sessions.iter())
    }

    pub fn ensure_project(&mut self, path: &Path) -> String {
        let text = path.to_string_lossy().to_string();
        if let Some(p) = self
            .projects
            .iter()
            .find(|p| p.path.eq_ignore_ascii_case(&text))
        {
            let belongs = self.active_session.as_ref().map(|id| p.sessions.iter().any(|s| &s.id == id)).unwrap_or(false);
            if !belongs {
                self.active_session = p.active_session.as_ref()
                    .filter(|id| p.sessions.iter().any(|s| &s.id == *id)).cloned()
                    .or_else(|| p.sessions.iter().max_by_key(|s| s.updated_at).map(|s| s.id.clone()));
            }
            self.active_project = Some(p.id.clone());
            return p.id.clone();
        }
        let p = Project::new(path);
        let id = p.id.clone();
        self.active_project = Some(id.clone());
        self.active_session = None;
        self.projects.push(p);
        self.index_revision = self.index_revision.saturating_add(1);
        id
    }

    pub fn new_session(&mut self, provider: &str) -> Option<String> {
        let project = self.active_project_mut()?;
        let session = Session::new(provider, "Новая сессия");
        let id = session.id.clone();
        project.sessions.insert(0, session);
        project.active_session = Some(id.clone());
        self.active_session = Some(id.clone());
        self.last_provider = provider.to_string();
        self.note_session_opened(&id);
        Some(id)
    }

    pub fn new_unbound_session(&mut self, provider: &str) -> String {
        let session = Session::new(provider, "Новая сессия");
        let id = session.id.clone();
        self.unbound_sessions.insert(0, session);
        self.active_project = None;
        self.active_session = Some(id.clone());
        self.last_provider = provider.to_string();
        self.note_session_opened(&id);
        id
    }

    fn note_session_opened(&mut self, id: &str) {
        if !self.presentation.open_sessions.iter().any(|s| s == id) {
            self.presentation.open_sessions.push(id.to_string());
        }
        self.presentation.selected_session = Some(id.to_string());
        self.presentation.selected_project = self.active_project.clone();
        self.presentation.revision = self.presentation.revision.saturating_add(1);
        self.index_revision = self.index_revision.saturating_add(1);
    }

    pub fn select_session(&mut self, id: &str) -> bool {
        let owner = self
            .projects
            .iter()
            .find(|p| p.sessions.iter().any(|s| s.id == id))
            .map(|p| p.id.clone());
        if let Some(project) = owner {
            self.active_project = Some(project.clone());
            self.active_session = Some(id.to_string());
            if let Some(project) = self.projects.iter_mut().find(|p| p.id == project) {
                project.active_session = Some(id.to_string());
            }
            self.touch_selection(id);
            true
        } else if self.unbound_sessions.iter().any(|s| s.id == id) {
            self.active_project = None;
            self.active_session = Some(id.to_string());
            self.touch_selection(id);
            true
        } else {
            false
        }
    }

    fn touch_selection(&mut self, id: &str) {
        if !self.presentation.open_sessions.iter().any(|s| s == id) {
            self.presentation.open_sessions.push(id.to_string());
        }
        self.presentation.selected_session = Some(id.to_string());
        self.presentation.selected_project = self.active_project.clone();
        self.presentation.revision = self.presentation.revision.saturating_add(1);
        if let Some(session) = self.session_mut(id) {
            session.updated_at = now_ms();
        }
    }

    pub fn session(&self, id: &str) -> Option<&Session> {
        self.iter_sessions().find(|s| s.id == id)
    }

    pub fn session_mut(&mut self, id: &str) -> Option<&mut Session> {
        if let Some(session) = self.projects.iter_mut().flat_map(|p| p.sessions.iter_mut()).find(|s| s.id == id) {
            return Some(session);
        }
        self.unbound_sessions.iter_mut().find(|s| s.id == id)
    }

    pub fn project_of_session(&self, id: &str) -> Option<&Project> {
        self.projects.iter().find(|p| p.sessions.iter().any(|s| s.id == id))
    }

    pub fn work(&self, work_id: &str) -> Option<&WorkRecord> {
        self.works.iter().find(|w| w.work_id == work_id)
    }

    pub fn work_mut(&mut self, work_id: &str) -> Option<&mut WorkRecord> {
        self.works.iter_mut().find(|w| w.work_id == work_id)
    }

    pub fn live_work(&self) -> Option<&WorkRecord> {
        self.works.iter().rev().find(|w| w.terminal_at_ms.is_none() && w.revoke_adopted_at_ms.is_none())
    }
}

impl Project {
    pub fn new(path: &Path) -> Self {
        let name = path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| path.to_string_lossy().to_string());
        Self {
            id: new_id("project"),
            name,
            path: path.to_string_lossy().to_string(),
            sessions: Vec::new(),
            active_session: None,
        }
    }
}

impl Session {
    pub fn new(provider: &str, title: &str) -> Self {
        let (model, effort) = defaults_for(provider);
        Self {
            id: new_id("session"),
            title: title.to_string(),
            provider: provider.to_string(),
            native_session_id: None,
            delegation_proposal: None,
            native_thread_history: Vec::new(),
            native_binding_provisional: false,
            switch_origin: None,
            terminal_id: String::new(),
            terminal_alive: false,
            terminal_background: false,
            model,
            effort,
            messages: Vec::new(),
            draft: String::new(),
            draft_revision: 0,
            draft_edit_id: String::new(),
            draft_restore_guard: None,
            linked_context: None,
            last_outcome: None,
            last_sent: None,
            permission_scope_expanded: false,
            dsh_permission: (provider == "dsh").then(|| "read-only".into()),
            config_revision: 0,
            requested_mode: String::new(),
            attachments: Vec::new(),
            recovery_state: "idle".into(),
            recovery_basis: 0,
            scratch_path: String::new(),
            updated_at: now_ms(),
            in_flight: None,
            mode: MODE_CHAT.into(),
            work_id: None,
            continuation_kind: String::new(),
            continuation_outcome: String::new(),
            continuation_attempt: String::new(),
            continuation_linked: String::new(),
            session_trust: false,
            context_generation: 0,
            context_lost_reason: String::new(),
        }
    }

    pub fn without_messages(&self) -> Self {
        let mut copy = self.clone();
        copy.messages.clear();
        copy
    }

    /// Metadata-only bindings may be recreated. An interrupted Codex input may
    /// already have crossed the writer boundary, even in an older Workbench
    /// with a provisional flag and no remaining transcript.
    pub(crate) fn native_resume_id(&self) -> Result<Option<&str>, &'static str> {
        let id = self.native_session_id.as_deref().filter(|id| !id.is_empty());
        let uncertain = self.provider == "codex" && self.recovery_state == "unknown"
            && self.last_outcome.as_ref().is_none_or(|outcome| {
                outcome.state == "unknown"
                    && (id.is_none() || outcome.native_session_id.as_deref() == id)
            });
        if uncertain {
            return id.map(Some).ok_or("Адрес предыдущего хода Codex неизвестен. Для нового разговора откройте отдельную вкладку.");
        }
        Ok(if self.native_binding_provisional && self.provider != "grok" { None } else { id })
    }

    pub fn observed_recovery(&self, live_busy: bool) -> &str {
        if live_busy || self.in_flight.is_some() { return "running"; }
        match self.recovery_state.as_str() {
            "interrupted" | "unknown" => self.recovery_state.as_str(),
            _ => "idle",
        }
    }

    pub fn display_title(&self) -> String {
        if self.title.trim().is_empty() || self.title == "Новая сессия" {
            let first = self
                .messages
                .iter()
                .find(|m| m.role == "you")
                .map(|m| m.body.lines().next().unwrap_or("").trim())
                .filter(|s| !s.is_empty());
            match first {
                Some(text) => {
                    let mut t: String = text.chars().take(48).collect();
                    if text.chars().count() > 48 {
                        t.push('…');
                    }
                    t
                }
                None => format!("{} · новая", self.provider),
            }
        } else {
            self.title.clone()
        }
    }

    pub fn dsh_launch_permission(&self) -> Option<&str> {
        if self.provider != "dsh" || self.is_work() { return None; }
        // Older directly created tabs had no preset. Direct ordinary input
        // runs under the read-only ceiling. An incomplete switch still refuses.
        self.dsh_permission.as_deref().or_else(|| self.switch_origin.is_none().then_some("read-only"))
    }

    pub fn is_work(&self) -> bool {
        self.mode == MODE_CODEX_DSH_PRIVATE_V1
    }
}

impl ChatMessage {
    pub fn new(role: &str, author: &str, body: &str) -> Self {
        Self {
            id: new_id("msg"),
            role: role.to_string(),
            author: author.to_string(),
            body: body.to_string(),
            status: "done".into(),
            meta: String::new(),
            updated_at: now_ms(),
            display_mode: String::new(),
            display_raw: None,
            origin_id: String::new(),
        }
    }
}

/// One source-bound display fact. The authority keeps the original typed
/// evidence in control.db/state2; this is the bounded viewer projection.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct WorkFactRecord {
    pub label: String,
    pub value: String,
    pub status: String,
    pub source: String,
    pub event_ref: String,
    pub epistemic: String,
}

/// Canonical, bounded work projection owned by the host. Display text and
/// capability flags are derived from observed authority/store facts; IDs are
/// opaque to the renderer and never grant authority.
/// Last recorded Control event. Empty `kind` means there is no event.
/// `at_ms == 0` and an empty attempt mean unknown. This is not the host stage.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkActivityFact {
    pub event_id: String,
    pub kind: String,
    pub source: String,
    pub attempt_id: String,
    pub at_ms: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkRecord {
    pub work_id: String,
    pub revision: u64,
    pub request_id: String,
    pub session_id: String,
    pub project_id: String,
    pub mode: String,
    pub goal: String,
    pub goal_sha256: String,
    pub criteria: String,
    pub project_root: String,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    pub stage: String,
    pub stage_label: String,
    pub needs_human: bool,
    pub direct_outcome: bool,
    pub revoke_requested_at_ms: Option<u64>,
    pub revoke_adopted_at_ms: Option<u64>,
    pub terminal_at_ms: Option<u64>,
    pub terminal_status: String,
    pub result_status: String,
    pub result_text: String,
    pub result_sha256: String,
    pub primary_final_text: String,
    pub primary_model_requested: String,
    pub primary_model_reported: String,
    pub primary_effort_requested: String,
    pub primary_effort_reported: String,
    pub worker_model_requested: String,
    pub worker_model_reported: String,
    pub worker_effort_requested: String,
    pub worker_effort_reported: String,
    pub binding_id: String,
    pub native_thread_id: String,
    pub native_connection_id: String,
    pub assignment_id: String,
    pub attempt_id: String,
    /// Address issued with the ordinary card decision; empty on legacy rows.
    pub passport_path: String,
    pub passport_sha256: String,
    pub passport_source: String,
    pub result_id: String,
    pub notification_id: String,
    pub continuation_id: String,
    pub delivery_state: String,
    pub continuation_state: String,
    pub accepted_at_ms: Option<u64>,
    pub observed_at_ms: Option<u64>,
    pub continued_at_ms: Option<u64>,
    pub can_inspect: bool,
    pub can_revoke: bool,
    pub can_stop: bool,
    pub facts: Vec<WorkFactRecord>,
    pub last_error: String,
    pub proof_path: String,
    /// Provider of the logical primary. Empty on legacy private rows.
    pub primary_provider: String,
    /// Worker chosen for this grant. Empty on legacy private rows.
    pub worker_provider: String,
    pub producer: String,
    pub zones: Vec<String>,
    /// `existing_thread` or `private_thread`.
    pub return_kind: String,
    /// Host attempt id of a return turn already handed to the adapter.
    pub return_attempt: String,
    /// Grant captured at issue. Empty on rows written before this field existed.
    pub grant_id: String,
    /// Confirmed replacement dsh thread. Empty until the switch hook records it.
    pub replacement_thread_id: String,
    pub replacement_grant_id: String,
    pub replacement_revision: u64,
    pub replacement_confirmed: bool,
    /// Provider frozen with the confirmed replacement. Empty until then.
    pub replacement_provider: String,
    /// Connection epoch of the binding that was handed the return prompt.
    pub return_connection_epoch: u64,
    /// Frozen native thread of a stored result observed by work.read.
    pub stored_result_thread: String,
    /// Provider of the binding that first read the stored result.
    pub stored_result_provider: String,
    /// Separate explicit read right for a previously stored result on a new binding.
    pub prior_result_read_thread: String,
    pub prior_result_read_provider: String,
    pub prior_result_read_grant: String,
    pub prior_result_read_revision: u64,
    /// Latest public work fact copied from one Control or host event.
    pub activity: WorkActivityFact,
}

impl WorkRecord {
    pub fn is_unknown(&self) -> bool {
        self.stage == "unknown" || self.terminal_status == "unknown"
    }
}

/// Durable idempotency receipt for one mutating command. Payload/target hashes
/// are content digests, never raw authority tokens.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ReceiptRecord {
    pub request_id: String,
    pub op: String,
    pub target_hash: String,
    pub payload_hash: String,
    pub outcome: String,
    pub code: String,
    pub message: String,
    pub seq: u64,
    pub at_ms: u64,
    pub result_json: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CommandReceipt {
    pub request_id: String,
    pub op: String,
    pub outcome: String,
    pub code: String,
    pub message: String,
    pub seq: u64,
    pub at_ms: u64,
    pub result: serde_json::Value,
}

impl CommandReceipt {
    pub fn accepted(request_id: &str, op: &str, seq: u64, message: impl Into<String>) -> Self {
        Self {
            request_id: request_id.into(),
            op: op.into(),
            outcome: "accepted".into(),
            code: "ok".into(),
            message: message.into(),
            seq,
            at_ms: now_ms(),
            result: serde_json::Value::Null,
        }
    }

    pub fn rejected(request_id: &str, op: &str, seq: u64, code: &str, message: impl Into<String>) -> Self {
        Self {
            request_id: request_id.into(),
            op: op.into(),
            outcome: "rejected".into(),
            code: code.into(),
            message: message.into(),
            seq,
            at_ms: now_ms(),
            result: serde_json::Value::Null,
        }
    }
}


pub fn defaults_for(_provider: &str) -> (String, String) {
    // The window never invents a model or effort. Both are filled from the
    // provider's live catalog before the first prompt is admitted.
    (String::new(), String::new())
}

pub fn choose_effort(efforts: &[Choice], wanted: &str) -> String {
    if efforts.iter().any(|e| e.id == wanted) {
        return wanted.to_string();
    }
    efforts
        .iter()
        .find(|e| e.id == "high")
        .or_else(|| efforts.first())
        .map(|e| e.id.clone())
        .unwrap_or_default()
}

pub fn default_home() -> PathBuf {
    if let Some(v) = std::env::var_os("FRACTAL_WINDOW_HOME") {
        return PathBuf::from(v);
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.join("state")))
        .unwrap_or_else(|| PathBuf::from("state"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changing_project_cannot_keep_another_projects_active_session() {
        let mut state = AppState::default_for(Path::new(r"C:\tmp\owner-one"));
        let first = state.new_session("codex").unwrap();
        state.ensure_project(Path::new(r"C:\tmp\owner-two"));
        assert!(state.active_session().is_none());
        let second = state.new_session("grok").unwrap();
        state.ensure_project(Path::new(r"C:\tmp\owner-one"));
        assert_eq!(state.active_session.as_deref(), Some(first.as_str()));
        assert!(state.select_session(&second));
        assert!(state.active_project().unwrap().sessions.iter().any(|s| s.id == second));
    }

    #[test]
    fn sessions_are_isolated_by_project_and_provider() {
        let mut state = AppState::default_for(Path::new(r"C:\tmp\one"));
        let a = state.new_session("codex").unwrap();
        state.active_session_mut().unwrap().messages.push(ChatMessage::new(
            "you",
            "вы",
            "hello",
        ));
        let b = state.new_session("grok").unwrap();
        assert_ne!(a, b);
        assert_eq!(state.active_session().unwrap().provider, "grok");
        assert!(state.active_session().unwrap().messages.is_empty());
        state.ensure_project(Path::new(r"C:\tmp\two"));
        let c = state.new_session("dsh").unwrap();
        assert_ne!(b, c);
        assert_eq!(state.projects.len(), 2);
    }

    #[test]
    fn effort_is_never_invented() {
        let efforts = vec![
            Choice { id: "low".into(), label: "Low".into(), detail: String::new() },
            Choice { id: "high".into(), label: "High".into(), detail: String::new() },
        ];
        assert_eq!(choose_effort(&efforts, "max"), "high");
        assert_eq!(choose_effort(&efforts, "low"), "low");
        assert_eq!(choose_effort(&[], "high"), "");
    }

    #[test]
    fn empty_or_title_less_session_gets_a_stable_label() {
        let mut s = Session::new("codex", "Новая сессия");
        assert_eq!(s.display_title(), "codex · новая");
        s.messages.push(ChatMessage::new("you", "вы", "first line\nsecond"));
        assert_eq!(s.display_title(), "first line");
    }
}
