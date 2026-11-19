//! Read-only native dsh history: plain projection cache, durable session-event
//! JSONL parser, and the exact bounded command plan for the shipped zstd log.
//!
//! The adapter never writes the native home, never reads auth, and never
//! invents a new session identity. A compressed log is decoded only through a
//! host-run, bounded command plan; the adapter does not silently spawn it.

use super::config::{
    MAX_EVENT_LINE_BYTES, MAX_PLAIN_LOG_BYTES, MAX_PROJECTION_BYTES, MAX_SESSIONS_LISTED,
    MAX_TOOL_INPUT_BYTES, MAX_TOOL_RESULT_BYTES, MAX_TRANSCRIPT_ITEMS, MAX_TRANSCRIPT_TEXT_BYTES,
};
use super::error::{DshNativeError, Result};
use super::event::{ToolStatus, TurnReason, Usage, UsageTotals};
use super::plan::NativeCommandPlan;
use super::util::{
    native_cwd_tag, read_bounded, safe_session_id, sha256_bytes, string_at, truncate_utf8,
    value_at,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

pub const SUPPORTED_PROJECTION_VERSION: u64 = 7;
pub const PROJECTION_CACHE_DIR: &str = "storages/session_projcache/sessions";
pub const SESSION_LOG_FILENAME: &str = "session.v4.jsonl.zstd";
pub const SESSION_PLAIN_FILENAME: &str = "session.v4.jsonl";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    Off,
    Minimal,
    Low,
    Medium,
    High,
    Max,
    Other(String),
}

impl Effort {
    pub fn parse(value: &str) -> Self {
        match value {
            "off" => Self::Off,
            "minimal" => Self::Minimal,
            "low" => Self::Low,
            "medium" => Self::Medium,
            "high" => Self::High,
            "max" => Self::Max,
            other => Self::Other(other.to_string()),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Off => "off",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Max => "max",
            Self::Other(other) => other,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionIdentity {
    pub session_id: String,
    pub cwd: PathBuf,
    pub version: u64,
    pub created_at_ms: Option<u64>,
    pub delegation_depth: u64,
    pub is_seeded: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativePermissions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seeded: Option<bool>,
}

impl NativePermissions {
    fn ensure(&mut self) -> &mut Self {
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelRoute {
    pub provider: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt_update: Option<String>,
    pub source: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionContext {
    pub provider: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt_update: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdapterDefaults {
    pub reasoning_effort: bool,
    pub max_tokens: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnBoundary {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_turn: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_step: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_turn_end: Option<TurnReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_step_boundary: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ProjectionUsage {
    pub totals: UsageTotals,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_turn: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_step: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<Usage>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextPressure {
    pub surface_tokens: u64,
    pub context_window: u64,
    pub pressure_tokens: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxState {
    pub next_turn: u64,
    pub next_step: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserQuestionsState {
    pub active: u64,
    pub settled: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<String>,
    pub turn_open: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionProjection {
    pub session_id: String,
    pub projection_version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format_version: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at_ms: Option<u64>,
    pub cwd: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelRoute>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_model: Option<ModelRoute>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<NativePermissions>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_directory: Option<PathBuf>,
    pub turn: TurnBoundary,
    pub usage: ProjectionUsage,
    pub context: ContextPressure,
    pub inbox: InboxState,
    pub user_questions: UserQuestionsState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_state: Option<ApprovalState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_bytes: Option<u64>,
}

impl SessionProjection {
    pub fn summary(&self) -> SessionSummary {
        SessionSummary {
            session_id: self.session_id.clone(),
            title: self.title.clone(),
            cwd: self.cwd.clone(),
            provider: self.model.as_ref().map(|model| model.provider.clone()),
            model: self.model.as_ref().map(|model| model.model.clone()),
            permission: self.permissions.clone(),
            turn_open: self
                .approval_state
                .as_ref()
                .map(|state| state.turn_open)
                .or_else(|| self.turn.open)
                .unwrap_or(false),
            last_turn: self.turn.current_turn,
            last_step: self.turn.current_step,
            created_at_ms: self.created_at_ms,
            log_present: self.log_path.is_some(),
            log_bytes: self.log_bytes,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionSummary {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub cwd: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission: Option<NativePermissions>,
    pub turn_open: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_turn: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_step: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at_ms: Option<u64>,
    pub log_present: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_bytes: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SessionList {
    pub sessions: Vec<SessionSummary>,
    pub skipped: Vec<SessionListSkip>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionListSkip {
    pub session_id: String,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum TranscriptItem {
    User {
        seq: u64,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<String>,
        truncated: bool,
    },
    Assistant {
        seq: u64,
        turn: u64,
        step: u64,
        text: String,
        truncated: bool,
    },
    Tool {
        seq: u64,
        call_id: String,
        tool: String,
        status: ToolStatus,
        text: String,
        truncated: bool,
    },
    SystemOmitted {
        seq: u64,
        bytes: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobState {
    pub job_id: String,
    pub kind: String,
    pub owner: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<String>,
    pub producer_reported: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registered_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_seq: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogDeliveryReceipt {
    pub session_id: Option<String>,
    pub through_seq: Option<u64>,
    pub format_version: Option<u64>,
    pub seq: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct EventCounts {
    pub total: u64,
    pub session: u64,
    pub permission: u64,
    pub sandbox: u64,
    pub approval: u64,
    pub turn: u64,
    pub step: u64,
    pub user_messages: u64,
    pub assistant_messages: u64,
    pub tool_calls: u64,
    pub tool_results: u64,
    pub jobs: u64,
    pub request_header: u64,
    pub request_context: u64,
    pub title: u64,
    pub delivery: u64,
    pub unknown: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionSnapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<SessionIdentity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelRoute>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<SessionContext>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Effort>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter_defaults: Option<AdapterDefaults>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<NativePermissions>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub turn: TurnBoundary,
    pub usage: UsageTotals,
    pub jobs: Vec<JobState>,
    pub transcript: Vec<TranscriptItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_delivery: Option<LogDeliveryReceipt>,
    pub counts: EventCounts,
    pub unknown_event_types: BTreeMap<String, u64>,
    pub malformed_lines: u64,
    pub oversized_lines: u64,
    pub duplicate_events: u64,
    pub out_of_order_events: u64,
    pub transcript_omitted_front: u64,
    pub tool_names: Vec<String>,
    pub retry_attempts: u64,
    pub usage_complete: bool,
    pub log_truncated: bool,
}

impl SessionSnapshot {
    pub fn new() -> Self {
        Self {
            identity: None,
            model: None,
            context: None,
            effort: None,
            max_tokens: None,
            adapter_defaults: None,
            permissions: None,
            title: None,
            turn: TurnBoundary::default(),
            usage: UsageTotals::default(),
            jobs: Vec::new(),
            transcript: Vec::new(),
            log_delivery: None,
            counts: EventCounts::default(),
            unknown_event_types: BTreeMap::new(),
            malformed_lines: 0,
            oversized_lines: 0,
            duplicate_events: 0,
            out_of_order_events: 0,
            transcript_omitted_front: 0,
            tool_names: Vec::new(),
            retry_attempts: 0,
            usage_complete: true,
            log_truncated: false,
        }
    }
}

impl Default for SessionSnapshot {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum SessionEvent {
    Session(SessionIdentity),
    PermissionPreset {
        preset: String,
    },
    SandboxMode {
        mode: String,
    },
    ApprovalPolicy {
        policy: String,
    },
    TurnStart {
        turn: u64,
    },
    TurnEnd {
        turn: u64,
        reason: Option<TurnReason>,
    },
    StepStart {
        turn: u64,
        step: u64,
    },
    StepEnd {
        turn: u64,
        step: u64,
    },
    UserMessage {
        text: String,
        source: Option<String>,
        bytes: u64,
    },
    SystemMessage {
        bytes: u64,
    },
    AssistantMessage {
        turn: u64,
        step: u64,
        text: String,
        reasoning_bytes: u64,
        usage: Option<Usage>,
    },
    AssistantAttempt {
        turn: u64,
        step: u64,
        usage: Option<Usage>,
    },
    ToolCall {
        call_id: String,
        tool: String,
        input_sha256: String,
        input_bytes: u64,
        input: Option<Value>,
    },
    ToolResult {
        call_id: String,
        tool: Option<String>,
        status: ToolStatus,
        text: String,
        truncated: bool,
        error: Option<Value>,
    },
    JobRegistered {
        job_id: String,
        kind: String,
        owner: String,
    },
    JobSettled {
        job_id: String,
        kind: String,
        owner: String,
        status: String,
        cause: Option<String>,
        producer_reported: bool,
    },
    InboxSpliced {
        target: Option<String>,
        start: Option<u64>,
        inserted: u64,
    },
    RequestHeader {
        provider: String,
        model: String,
        max_tokens: Option<u64>,
        effort: Option<Effort>,
        adapter_defaults: Option<AdapterDefaults>,
        tools: Vec<String>,
        reason: Option<String>,
    },
    RequestContext {
        provider: String,
        model: String,
        context_window: Option<u64>,
        system_prompt_update: Option<String>,
    },
    SessionTitle {
        title: String,
        source: Option<String>,
    },
    DeliveryAccepted {
        session_id: Option<String>,
        through_seq: Option<u64>,
        format_version: Option<u64>,
    },
    Unknown {
        kind: String,
    },
}

#[derive(Clone, Debug, Default)]
struct PendingStepUsage {
    attempt: Option<Usage>,
    message: Option<Usage>,
    attempts: u64,
}

pub struct SessionLogParser {
    snapshot: SessionSnapshot,
    last_seq: Option<u64>,
    seen_seqs: HashSet<u64>,
    pending_usage: BTreeMap<(u64, u64), PendingStepUsage>,
    pending_tools: BTreeMap<String, String>,
    jobs: BTreeMap<String, JobState>,
    open_step: Option<(u64, u64)>,
    capture_tool_inputs: bool,
}

impl SessionLogParser {
    pub fn new() -> Self {
        Self::with_tool_inputs(false)
    }

    pub fn with_tool_inputs(capture: bool) -> Self {
        Self {
            snapshot: SessionSnapshot::new(),
            last_seq: None,
            seen_seqs: HashSet::new(),
            pending_usage: BTreeMap::new(),
            pending_tools: BTreeMap::new(),
            jobs: BTreeMap::new(),
            open_step: None,
            capture_tool_inputs: capture,
        }
    }

    pub fn snapshot(&self) -> &SessionSnapshot {
        &self.snapshot
    }

    pub fn observe_line(&mut self, line: &str) -> Option<SessionEvent> {
        if line.len() as u64 > MAX_EVENT_LINE_BYTES {
            self.snapshot.oversized_lines = self.snapshot.oversized_lines.saturating_add(1);
            return None;
        }
        let value: Value = match serde_json::from_str(line) {
            Ok(value) => value,
            Err(_) => {
                self.snapshot.malformed_lines = self.snapshot.malformed_lines.saturating_add(1);
                return None;
            }
        };
        let seq = value.get("seq").and_then(Value::as_u64);
        if let Some(seq) = seq {
            if !self.seen_seqs.insert(seq) {
                self.snapshot.duplicate_events = self.snapshot.duplicate_events.saturating_add(1);
                return None;
            }
            match self.last_seq {
                Some(last) if seq <= last => {
                    self.snapshot.out_of_order_events =
                        self.snapshot.out_of_order_events.saturating_add(1);
                }
                _ => self.last_seq = Some(seq),
            }
            if self.seen_seqs.len() > 200_000 {
                self.snapshot.log_truncated = true;
                return None;
            }
        }
        let event = match parse_session_event(&value, self.capture_tool_inputs) {
            Ok(event) => event,
            Err(_) => {
                self.snapshot.malformed_lines = self.snapshot.malformed_lines.saturating_add(1);
                return None;
            }
        };
        self.apply(&event, seq);
        Some(event)
    }

    pub fn finish(mut self) -> SessionSnapshot {
        if let Some((turn, step)) = self.open_step.take() {
            self.finish_step(turn, step);
        }
        self.snapshot.jobs = self.jobs.values().cloned().collect();
        self.snapshot.usage_complete = self.snapshot.usage.complete && self.snapshot.usage_complete;
        self.snapshot
    }

    fn finish_step(&mut self, turn: u64, step: u64) {
        let Some(pending) = self.pending_usage.remove(&(turn, step)) else {
            // A step with no assistant/attempt sample leaves the token total
            // unknowable; do not publish the remaining samples as complete.
            self.snapshot.usage_complete = false;
            return;
        };
        if pending.attempts > 1 {
            self.snapshot.retry_attempts = self
                .snapshot
                .retry_attempts
                .saturating_add(pending.attempts.saturating_sub(1));
            // The committed message usage does not include retried attempts;
            // the native JSON stream is the complete per-step source.
            if pending.message.is_some() {
                self.snapshot.usage_complete = false;
            }
        }
        if let Some(usage) = pending.message.or(pending.attempt) {
            self.snapshot.usage.add(&usage);
        } else {
            self.snapshot.usage.mark_incomplete();
            self.snapshot.usage_complete = false;
        }
    }

    fn pending_for(&mut self, turn: u64, step: u64) -> &mut PendingStepUsage {
        self.pending_usage.entry((turn, step)).or_default()
    }

    fn push_transcript(&mut self, item: TranscriptItem) {
        if self.snapshot.transcript.len() >= MAX_TRANSCRIPT_ITEMS {
            self.snapshot.transcript.remove(0);
            self.snapshot.transcript_omitted_front =
                self.snapshot.transcript_omitted_front.saturating_add(1);
        }
        self.snapshot.transcript.push(item);
    }

    fn apply(&mut self, event: &SessionEvent, seq: Option<u64>) {
        self.snapshot.counts.total = self.snapshot.counts.total.saturating_add(1);
        match event {
            SessionEvent::Session(identity) => {
                self.snapshot.counts.session = self.snapshot.counts.session.saturating_add(1);
                self.snapshot.identity = Some(identity.clone());
            }
            SessionEvent::PermissionPreset { preset } => {
                self.snapshot.counts.permission = self.snapshot.counts.permission.saturating_add(1);
                self.snapshot
                    .permissions
                    .get_or_insert(NativePermissions {
                        preset: None,
                        sandbox: None,
                        approval: None,
                        seeded: None,
                    })
                    .ensure()
                    .preset = Some(preset.clone());
            }
            SessionEvent::SandboxMode { mode } => {
                self.snapshot.counts.sandbox = self.snapshot.counts.sandbox.saturating_add(1);
                self.snapshot
                    .permissions
                    .get_or_insert(NativePermissions {
                        preset: None,
                        sandbox: None,
                        approval: None,
                        seeded: None,
                    })
                    .ensure()
                    .sandbox = Some(mode.clone());
            }
            SessionEvent::ApprovalPolicy { policy } => {
                self.snapshot.counts.approval = self.snapshot.counts.approval.saturating_add(1);
                self.snapshot
                    .permissions
                    .get_or_insert(NativePermissions {
                        preset: None,
                        sandbox: None,
                        approval: None,
                        seeded: None,
                    })
                    .ensure()
                    .approval = Some(policy.clone());
            }
            SessionEvent::TurnStart { turn } => {
                self.snapshot.counts.turn = self.snapshot.counts.turn.saturating_add(1);
                self.snapshot.turn.current_turn = Some(*turn);
                self.snapshot.turn.current_step = None;
                self.snapshot.turn.open = Some(true);
            }
            SessionEvent::TurnEnd { turn, reason } => {
                self.snapshot.counts.turn = self.snapshot.counts.turn.saturating_add(1);
                if let Some((open_turn, open_step)) = self.open_step {
                    if open_turn == *turn {
                        self.open_step = None;
                        self.finish_step(open_turn, open_step);
                    }
                }
                self.snapshot.turn.current_turn = Some(*turn);
                self.snapshot.turn.current_step = None;
                self.snapshot.turn.last_turn_end = reason.clone();
                self.snapshot.turn.open = Some(false);
            }
            SessionEvent::StepStart { turn, step } => {
                self.snapshot.counts.step = self.snapshot.counts.step.saturating_add(1);
                self.snapshot.turn.current_turn = Some(*turn);
                self.snapshot.turn.current_step = Some(*step);
                self.snapshot.turn.last_step_boundary = Some("start".into());
                self.open_step = Some((*turn, *step));
            }
            SessionEvent::StepEnd { turn, step } => {
                self.snapshot.counts.step = self.snapshot.counts.step.saturating_add(1);
                if self.open_step == Some((*turn, *step)) {
                    self.open_step = None;
                }
                self.finish_step(*turn, *step);
                self.snapshot.turn.current_turn = Some(*turn);
                self.snapshot.turn.current_step = Some(*step);
                self.snapshot.turn.last_step_boundary = Some("end".into());
            }
            SessionEvent::UserMessage { text, source, .. } => {
                self.snapshot.counts.user_messages =
                    self.snapshot.counts.user_messages.saturating_add(1);
                let (text, truncated) = truncate_utf8(text, MAX_TRANSCRIPT_TEXT_BYTES);
                self.push_transcript(TranscriptItem::User {
                    seq: seq.unwrap_or(0),
                    text,
                    source: source.clone(),
                    truncated,
                });
            }
            SessionEvent::SystemMessage { bytes } => {
                self.push_transcript(TranscriptItem::SystemOmitted {
                    seq: seq.unwrap_or(0),
                    bytes: *bytes,
                });
            }
            SessionEvent::AssistantMessage {
                turn,
                step,
                text,
                usage,
                ..
            } => {
                self.snapshot.counts.assistant_messages = self
                    .snapshot
                    .counts
                    .assistant_messages
                    .saturating_add(1);
                if let Some(usage) = usage {
                    let pending = self.pending_for(*turn, *step);
                    pending.message = Some(match pending.message {
                        Some(mut existing) => {
                            merge_usage(&mut existing, usage);
                            existing
                        }
                        None => *usage,
                    });
                }
                let (text, truncated) = truncate_utf8(text, MAX_TRANSCRIPT_TEXT_BYTES);
                if !text.trim().is_empty() {
                    self.push_transcript(TranscriptItem::Assistant {
                        seq: seq.unwrap_or(0),
                        turn: *turn,
                        step: *step,
                        text,
                        truncated,
                    });
                }
            }
            SessionEvent::AssistantAttempt { turn, step, usage } => {
                let pending = self.pending_for(*turn, *step);
                pending.attempts = pending.attempts.saturating_add(1);
                if let Some(usage) = usage {
                    pending.attempt = Some(match pending.attempt {
                        Some(mut existing) => {
                            merge_usage(&mut existing, usage);
                            existing
                        }
                        None => *usage,
                    });
                }
            }
            SessionEvent::ToolCall {
                call_id,
                tool,
                input_sha256,
                input_bytes,
                input,
            } => {
                self.snapshot.counts.tool_calls = self.snapshot.counts.tool_calls.saturating_add(1);
                self.pending_tools.insert(call_id.clone(), tool.clone());
                let _ = (input_sha256, input_bytes, input);
            }
            SessionEvent::ToolResult {
                call_id,
                tool,
                status,
                text,
                truncated,
                error,
            } => {
                self.snapshot.counts.tool_results =
                    self.snapshot.counts.tool_results.saturating_add(1);
                let tool = tool
                    .clone()
                    .or_else(|| self.pending_tools.get(call_id).cloned())
                    .unwrap_or_else(|| "unknown".into());
                let (text, cut) = truncate_utf8(text, MAX_TRANSCRIPT_TEXT_BYTES);
                let _ = error;
                self.push_transcript(TranscriptItem::Tool {
                    seq: seq.unwrap_or(0),
                    call_id: call_id.clone(),
                    tool,
                    status: status.clone(),
                    text,
                    truncated: *truncated || cut,
                });
            }
            SessionEvent::JobRegistered {
                job_id,
                kind,
                owner,
            } => {
                self.snapshot.counts.jobs = self.snapshot.counts.jobs.saturating_add(1);
                self.jobs.insert(
                    job_id.clone(),
                    JobState {
                        job_id: job_id.clone(),
                        kind: kind.clone(),
                        owner: owner.clone(),
                        status: None,
                        cause: None,
                        producer_reported: false,
                        registered_seq: seq,
                        settled_seq: None,
                    },
                );
            }
            SessionEvent::JobSettled {
                job_id,
                kind,
                owner,
                status,
                cause,
                producer_reported,
            } => {
                self.snapshot.counts.jobs = self.snapshot.counts.jobs.saturating_add(1);
                let entry = self.jobs.entry(job_id.clone()).or_insert_with(|| JobState {
                    job_id: job_id.clone(),
                    kind: kind.clone(),
                    owner: owner.clone(),
                    status: None,
                    cause: None,
                    producer_reported: false,
                    registered_seq: None,
                    settled_seq: None,
                });
                entry.kind = kind.clone();
                entry.owner = owner.clone();
                entry.status = Some(status.clone());
                entry.cause = cause.clone();
                entry.producer_reported = *producer_reported;
                entry.settled_seq = seq;
            }
            SessionEvent::InboxSpliced { .. } => {}
            SessionEvent::RequestHeader {
                provider,
                model,
                max_tokens,
                effort,
                adapter_defaults,
                tools,
                ..
            } => {
                self.snapshot.counts.request_header =
                    self.snapshot.counts.request_header.saturating_add(1);
                self.snapshot.model = Some(ModelRoute {
                    provider: provider.clone(),
                    model: model.clone(),
                    context_window: self
                        .snapshot
                        .model
                        .as_ref()
                        .and_then(|route| route.context_window),
                    system_prompt_update: self
                        .snapshot
                        .model
                        .as_ref()
                        .and_then(|route| route.system_prompt_update.clone()),
                    source: "request_header".into(),
                });
                self.snapshot.effort = effort.clone();
                self.snapshot.max_tokens = *max_tokens;
                self.snapshot.adapter_defaults = adapter_defaults.clone();
                self.snapshot.tool_names = tools.clone();
            }
            SessionEvent::RequestContext {
                provider,
                model,
                context_window,
                system_prompt_update,
            } => {
                self.snapshot.counts.request_context =
                    self.snapshot.counts.request_context.saturating_add(1);
                self.snapshot.context = Some(SessionContext {
                    provider: provider.clone(),
                    model: model.clone(),
                    context_window: *context_window,
                    system_prompt_update: system_prompt_update.clone(),
                });
                match &mut self.snapshot.model {
                    Some(route) if route.source == "request_header" => {
                        route.context_window = *context_window;
                        route.system_prompt_update = system_prompt_update.clone();
                    }
                    Some(route) => {
                        route.context_window = *context_window;
                        route.system_prompt_update = system_prompt_update.clone();
                    }
                    None => {
                        self.snapshot.model = Some(ModelRoute {
                            provider: provider.clone(),
                            model: model.clone(),
                            context_window: *context_window,
                            system_prompt_update: system_prompt_update.clone(),
                            source: "request_context".into(),
                        });
                    }
                }
            }
            SessionEvent::SessionTitle { title, .. } => {
                self.snapshot.counts.title = self.snapshot.counts.title.saturating_add(1);
                self.snapshot.title = Some(title.clone());
            }
            SessionEvent::DeliveryAccepted {
                session_id,
                through_seq,
                format_version,
            } => {
                self.snapshot.counts.delivery = self.snapshot.counts.delivery.saturating_add(1);
                self.snapshot.log_delivery = Some(LogDeliveryReceipt {
                    session_id: session_id.clone(),
                    through_seq: *through_seq,
                    format_version: *format_version,
                    seq,
                });
            }
            SessionEvent::Unknown { kind } => {
                self.snapshot.counts.unknown = self.snapshot.counts.unknown.saturating_add(1);
                *self.snapshot.unknown_event_types.entry(kind.clone()).or_insert(0) += 1;
            }
        }
    }
}

impl Default for SessionLogParser {
    fn default() -> Self {
        Self::new()
    }
}

pub fn parse_jsonl(text: &str) -> SessionSnapshot {
    let mut parser = SessionLogParser::new();
    for line in text.lines() {
        let _ = parser.observe_line(line);
    }
    parser.finish()
}

fn merge_usage(target: &mut Usage, next: &Usage) {
    target.input_tokens = target.input_tokens.saturating_add(next.input_tokens);
    target.output_tokens = target.output_tokens.saturating_add(next.output_tokens);
    target.total_tokens = super::util::add_optional(target.total_tokens, next.total_tokens);
    target.cache_read_tokens =
        super::util::add_optional(target.cache_read_tokens, next.cache_read_tokens);
    target.cache_write_tokens =
        super::util::add_optional(target.cache_write_tokens, next.cache_write_tokens);
    target.reasoning_tokens =
        super::util::add_optional(target.reasoning_tokens, next.reasoning_tokens);
}

fn parse_session_event(value: &Value, capture_tool_inputs: bool) -> Result<SessionEvent> {
    let kind = value
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| DshNativeError::History {
            session_id: String::new(),
            reason: "session event has no string type".into(),
        })?;
    let data = value.get("data").unwrap_or(&Value::Null);
    match kind {
        "session" => {
            let session_id = value
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| history_error("session event has no id"))?
                .to_string();
            let cwd = value
                .get("cwd")
                .and_then(Value::as_str)
                .ok_or_else(|| history_error("session event has no cwd"))?;
            Ok(SessionEvent::Session(SessionIdentity {
                session_id,
                cwd: PathBuf::from(cwd),
                version: value.get("version").and_then(Value::as_u64).unwrap_or(0),
                created_at_ms: value.get("createdAt").and_then(Value::as_u64),
                delegation_depth: value
                    .get("delegationDepth")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                is_seeded: value.get("isSeeded").and_then(Value::as_bool).unwrap_or(false),
            }))
        }
        "permission/preset" => Ok(SessionEvent::PermissionPreset {
            preset: required_data_str(data, "preset")?,
        }),
        "sandbox/mode" => Ok(SessionEvent::SandboxMode {
            mode: required_data_str(data, "mode")?,
        }),
        "approval/policy" => Ok(SessionEvent::ApprovalPolicy {
            policy: required_data_str(data, "policy")?,
        }),
        "turn/start" => Ok(SessionEvent::TurnStart {
            turn: required_data_u64(data, "turn")?,
        }),
        "turn/end" => Ok(SessionEvent::TurnEnd {
            turn: required_data_u64(data, "turn")?,
            reason: parse_optional_reason(data.get("reason"))?,
        }),
        "step/start" => Ok(SessionEvent::StepStart {
            turn: required_data_u64(data, "turn")?,
            step: required_data_u64(data, "step")?,
        }),
        "step/end" => Ok(SessionEvent::StepEnd {
            turn: required_data_u64(data, "turn")?,
            step: required_data_u64(data, "step")?,
        }),
        "user/message" => {
            let raw = text_blocks(data.get("content")).unwrap_or_default();
            let bytes = raw.len() as u64;
            let source = source_label(data.get("source"));
            Ok(SessionEvent::UserMessage {
                text: raw,
                source,
                bytes,
            })
        }
        "system/message" => Ok(SessionEvent::SystemMessage {
            bytes: data
                .get("message")
                .map(|message| serde_json::to_vec(message).map(|bytes| bytes.len()).unwrap_or(0))
                .unwrap_or(0) as u64,
        }),
        "assistant/message" => {
            let text = text_blocks(value_at(data, &["message", "content"]))
                .unwrap_or_default();
            let reasoning_bytes = reasoning_bytes(value_at(data, &["message", "content"]));
            let usage = data.get("usage").and_then(|usage| parse_usage(usage).ok());
            Ok(SessionEvent::AssistantMessage {
                turn: data.get("turn").and_then(Value::as_u64).unwrap_or(0),
                step: data.get("step").and_then(Value::as_u64).unwrap_or(0),
                text,
                reasoning_bytes,
                usage,
            })
        }
        "assistant/attempt" => {
            let usage = value_at(data, &["stream"])
                .and_then(last_stream_usage)
                .or_else(|| data.get("usage").and_then(|usage| parse_usage(usage).ok()));
            Ok(SessionEvent::AssistantAttempt {
                turn: data.get("turn").and_then(Value::as_u64).unwrap_or(0),
                step: data.get("step").and_then(Value::as_u64).unwrap_or(0),
                usage,
            })
        }
        "tool/call" => {
            let call_id = required_data_str(data, "callId")?;
            let tool = required_data_str(data, "name")?;
            let arguments = data
                .get("arguments")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let input_bytes = arguments.len() as u64;
            let input_sha256 = sha256_bytes(arguments.as_bytes());
            let input = if capture_tool_inputs && input_bytes <= MAX_TOOL_INPUT_BYTES as u64 {
                if arguments.is_empty() {
                    Some(Value::Object(Default::default()))
                } else {
                    Some(
                        serde_json::from_str(&arguments)
                            .unwrap_or_else(|_| Value::String(arguments.clone())),
                    )
                }
            } else {
                None
            };
            Ok(SessionEvent::ToolCall {
                call_id,
                tool,
                input_sha256,
                input_bytes,
                input,
            })
        }
        "tool/result" => {
            let call_id = value_at(data, &["message", "toolCallId"])
                .and_then(Value::as_str)
                .or_else(|| data.get("callId").and_then(Value::as_str))
                .unwrap_or("")
                .to_string();
            let text = text_blocks(value_at(data, &["message", "content"])).unwrap_or_default();
            let (text, truncated) = truncate_utf8(&text, MAX_TOOL_RESULT_BYTES);
            let is_error = value_at(data, &["message", "isError"])
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || data.get("error").is_some();
            let status = if is_error {
                ToolStatus::Error
            } else {
                ToolStatus::Completed
            };
            Ok(SessionEvent::ToolResult {
                call_id,
                tool: None,
                status,
                text,
                truncated,
                error: data.get("error").cloned(),
            })
        }
        "job/registered" => Ok(SessionEvent::JobRegistered {
            job_id: required_data_str(data, "jobId")?,
            kind: data
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string(),
            owner: data
                .get("owner")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        }),
        "job/settled" => Ok(SessionEvent::JobSettled {
            job_id: required_data_str(data, "jobId")?,
            kind: data
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string(),
            owner: data
                .get("owner")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            status: data
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string(),
            cause: data.get("cause").and_then(Value::as_str).map(str::to_string),
            producer_reported: data
                .get("producerReported")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }),
        "agent/inbox/spliced" => Ok(SessionEvent::InboxSpliced {
            target: data.get("target").and_then(Value::as_str).map(str::to_string),
            start: data.get("start").and_then(Value::as_u64),
            inserted: data
                .get("inserted")
                .and_then(Value::as_array)
                .map(|items| items.len() as u64)
                .unwrap_or(0),
        }),
        "request/header" => {
            let header = data.get("header").unwrap_or(&Value::Null);
            let config = header.get("config").unwrap_or(&Value::Null);
            let provider = config
                .get("provider")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| history_error("request/header has no provider"))?;
            let model = config
                .get("model")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| history_error("request/header has no model"))?;
            let effort = config
                .get("reasoningEffort")
                .and_then(Value::as_str)
                .map(Effort::parse);
            let adapter_defaults = header.get("adapterDefaults").map(|defaults| AdapterDefaults {
                reasoning_effort: defaults
                    .get("reasoningEffort")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                max_tokens: defaults
                    .get("maxTokens")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            });
            let mut tools = Vec::new();
            if let Some(items) = header.get("tools").and_then(Value::as_array) {
                for item in items.iter().take(256) {
                    if let Some(name) = item.as_str() {
                        tools.push(name.to_string());
                    } else if let Some(name) = item
                        .get("name")
                        .or_else(|| item.get("id"))
                        .and_then(Value::as_str)
                    {
                        tools.push(name.to_string());
                    }
                }
            }
            Ok(SessionEvent::RequestHeader {
                provider: provider.to_string(),
                model: model.to_string(),
                max_tokens: config.get("maxTokens").and_then(Value::as_u64),
                effort,
                adapter_defaults,
                tools,
                reason: data.get("reason").and_then(Value::as_str).map(str::to_string),
            })
        }
        "request/context" => Ok(SessionEvent::RequestContext {
            provider: required_data_str(data, "provider")?,
            model: required_data_str(data, "model")?,
            context_window: data.get("contextWindow").and_then(Value::as_u64),
            system_prompt_update: data
                .get("systemPromptUpdate")
                .and_then(Value::as_str)
                .map(str::to_string),
        }),
        "session/title" => Ok(SessionEvent::SessionTitle {
            title: required_data_str(data, "title")?,
            source: source_label(data.get("source")),
        }),
        "session-log-deepseek/delivery-accepted" => Ok(SessionEvent::DeliveryAccepted {
            session_id: data.get("sessionId").and_then(Value::as_str).map(str::to_string),
            through_seq: data.get("throughSeq").and_then(Value::as_u64),
            format_version: data
                .get("sessionFormatVersion")
                .and_then(Value::as_u64),
        }),
        other => Ok(SessionEvent::Unknown {
            kind: other.to_string(),
        }),
    }
}

fn required_data_str(data: &Value, field: &str) -> Result<String> {
    data.get(field)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| history_error(&format!("event data has no string {field}")))
}

fn required_data_u64(data: &Value, field: &str) -> Result<u64> {
    data.get(field)
        .and_then(Value::as_u64)
        .ok_or_else(|| history_error(&format!("event data has no integer {field}")))
}

fn parse_optional_reason(value: Option<&Value>) -> Result<Option<TurnReason>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(TurnReason::parse(value))),
        Some(Value::Object(object)) => {
            let kind = object
                .get("kind")
                .and_then(Value::as_str)
                .ok_or_else(|| history_error("turn reason has no kind"))?;
            Ok(Some(TurnReason::parse(kind)))
        }
        Some(_) => Err(history_error("turn reason is not a string/object")),
    }
}

fn parse_usage(value: &Value) -> Result<Usage> {
    let object = value
        .as_object()
        .ok_or_else(|| history_error("usage is not an object"))?;
    let read = |name: &str, required: bool| -> Result<Option<u64>> {
        match object.get(name) {
            None | Some(Value::Null) if !required => Ok(None),
            Some(value) => value.as_u64().map(Some).ok_or_else(|| {
                history_error(&format!("usage.{name} is not a non-negative integer"))
            }),
            None => Err(history_error(&format!("usage.{name} is missing"))),
        }
    };
    Ok(Usage {
        input_tokens: read("inputTokens", true)?.unwrap_or(0),
        output_tokens: read("outputTokens", true)?.unwrap_or(0),
        total_tokens: read("totalTokens", false)?,
        cache_read_tokens: read("cacheReadTokens", false)?,
        cache_write_tokens: read("cacheWriteTokens", false)?,
        reasoning_tokens: read("reasoningTokens", false)?,
    })
}

fn text_blocks(value: Option<&Value>) -> Option<String> {
    let value = value?;
    if let Some(text) = value.as_str() {
        return Some(text.to_string());
    }
    let blocks = value.as_array()?;
    let mut out = String::new();
    for block in blocks {
        if block.get("type").and_then(Value::as_str) == Some("text") {
            if let Some(text) = block.get("text").and_then(Value::as_str) {
                out.push_str(text);
            }
        }
    }
    Some(out)
}

fn reasoning_bytes(value: Option<&Value>) -> u64 {
    let Some(blocks) = value.and_then(Value::as_array) else {
        return 0;
    };
    blocks
        .iter()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("reasoning"))
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .map(|text| text.len() as u64)
        .sum()
}

fn source_label(value: Option<&Value>) -> Option<String> {
    let value = value?;
    if let Some(text) = value.as_str() {
        return Some(text.to_string());
    }
    value
        .get("kind")
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn last_stream_usage(stream: &Value) -> Option<Usage> {
    let object = stream.as_object()?;
    let mut last = None;
    for value in object.values() {
        if let Some(usage) = value.get("usage").and_then(|usage| parse_usage(usage).ok()) {
            last = Some(usage);
        }
    }
    last
}

fn history_error(message: &str) -> DshNativeError {
    DshNativeError::History {
        session_id: String::new(),
        reason: message.to_string(),
    }
}

pub struct NativeHomeReader {
    home: PathBuf,
}

impl NativeHomeReader {
    pub fn new(home: impl Into<PathBuf>) -> Result<Self> {
        let home = home.into();
        let canonical = std::fs::canonicalize(&home).map_err(|error| DshNativeError::Io {
            path: home.clone(),
            reason: error.to_string(),
        })?;
        if !canonical.is_dir() {
            return Err(DshNativeError::NotADirectory {
                kind: "native home".into(),
                path: canonical,
            });
        }
        Ok(Self { home: canonical })
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn projection_path(&self, session_id: &str) -> Result<PathBuf> {
        if !safe_session_id(session_id) {
            return Err(DshNativeError::InvalidSessionId {
                session_id: session_id.to_string(),
            });
        }
        Ok(self
            .home
            .join(PROJECTION_CACHE_DIR)
            .join(format!("{session_id}.json")))
    }

    pub fn projection(&self, session_id: &str) -> Result<SessionProjection> {
        let path = self.projection_path(session_id)?;
        let canonical = std::fs::canonicalize(&path).map_err(|error| DshNativeError::History {
            session_id: session_id.to_string(),
            reason: format!("{}: {error}", path.display()),
        })?;
        if !canonical.starts_with(&self.home) {
            return Err(DshNativeError::History {
                session_id: session_id.to_string(),
                reason: format!(
                    "projection {} escapes the configured native home",
                    canonical.display()
                ),
            });
        }
        let bytes = read_bounded(&canonical, MAX_PROJECTION_BYTES).map_err(|reason| {
            DshNativeError::History {
                session_id: session_id.to_string(),
                reason: format!("{}: {reason}", canonical.display()),
            }
        })?;
        let value: Value = serde_json::from_slice(&bytes).map_err(|error| {
            DshNativeError::History {
                session_id: session_id.to_string(),
                reason: format!("projection JSON: {error}"),
            }
        })?;
        let mut projection = projection_from_value(session_id, &value)?;
        if let Some(log) = self.locate_log(session_id)? {
            projection.log_bytes = std::fs::metadata(&log).ok().map(|metadata| metadata.len());
            projection.log_path = Some(log);
        }
        Ok(projection)
    }

    pub fn list(&self) -> SessionList {
        let directory = self.home.join(PROJECTION_CACHE_DIR);
        let mut sessions = Vec::new();
        let mut skipped = Vec::new();
        let Ok(entries) = std::fs::read_dir(&directory) else {
            return SessionList { sessions, skipped };
        };
        let mut seen = 0usize;
        for entry in entries.flatten() {
            if seen >= MAX_SESSIONS_LISTED {
                break;
            }
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let Some(session_id) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            if !safe_session_id(session_id) {
                skipped.push(SessionListSkip {
                    session_id: session_id.to_string(),
                    reason: "unsafe session id".into(),
                });
                continue;
            }
            seen += 1;
            match self.projection(session_id) {
                Ok(projection) => sessions.push(projection.summary()),
                Err(error) => skipped.push(SessionListSkip {
                    session_id: session_id.to_string(),
                    reason: error.to_string(),
                }),
            }
        }
        sessions.sort_by(|left, right| {
            right
                .created_at_ms
                .cmp(&left.created_at_ms)
                .then_with(|| left.session_id.cmp(&right.session_id))
        });
        SessionList { sessions, skipped }
    }

    pub fn locate_log(&self, session_id: &str) -> Result<Option<PathBuf>> {
        if !safe_session_id(session_id) {
            return Err(DshNativeError::InvalidSessionId {
                session_id: session_id.to_string(),
            });
        }
        let sessions = self.home.join("sessions");
        let Ok(entries) = std::fs::read_dir(&sessions) else {
            return Ok(None);
        };
        let mut matches = Vec::new();
        let mut inspected = 0usize;
        for entry in entries.flatten() {
            if inspected >= MAX_SESSIONS_LISTED {
                break;
            }
            inspected += 1;
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let candidate_dir = if path.file_name().and_then(|name| name.to_str()) == Some(session_id) {
                Some(path.clone())
            } else {
                let candidate = path.join(session_id);
                candidate.is_dir().then_some(candidate)
            };
            let Some(candidate_dir) = candidate_dir else {
                continue;
            };
            for filename in [SESSION_LOG_FILENAME, SESSION_PLAIN_FILENAME] {
                let candidate = candidate_dir.join(filename);
                if candidate.is_file() {
                    let canonical = std::fs::canonicalize(&candidate).map_err(|error| {
                        DshNativeError::Io {
                            path: candidate.clone(),
                            reason: error.to_string(),
                        }
                    })?;
                    if !canonical.starts_with(&self.home) {
                        return Err(DshNativeError::History {
                            session_id: session_id.to_string(),
                            reason: format!(
                                "session log {} escapes the configured native home",
                                canonical.display()
                            ),
                        });
                    }
                    matches.push(canonical);
                }
            }
        }
        matches.sort();
        matches.dedup();
        match matches.len() {
            0 => Ok(None),
            1 => Ok(matches.into_iter().next()),
            _ => Err(DshNativeError::History {
                session_id: session_id.to_string(),
                reason: "more than one native session log matched".into(),
            }),
        }
    }

    /// Read an already-plain JSONL log. A compressed log returns an explicit
    /// `DecoderRequired`; the adapter does not silently return empty history.
    pub fn read_plain_log(&self, session_id: &str) -> Result<Option<String>> {
        let Some(path) = self.locate_log(session_id)? else {
            return Ok(None);
        };
        if path.extension().and_then(|ext| ext.to_str()) == Some("zstd") {
            return Err(DshNativeError::DecoderRequired { path });
        }
        let bytes = read_bounded(&path, MAX_PLAIN_LOG_BYTES).map_err(|reason| {
            DshNativeError::History {
                session_id: session_id.to_string(),
                reason,
            }
        })?;
        String::from_utf8(bytes)
            .map(Some)
            .map_err(|error| DshNativeError::History {
                session_id: session_id.to_string(),
                reason: format!("native log is not UTF-8: {error}"),
            })
    }

    /// Build the exact bounded decoder command. The host owns process custody,
    /// timeout and output capture; this function does not spawn anything.
    pub fn node_zstd_command(
        &self,
        node: &Path,
        session_id: &str,
    ) -> Result<NativeCommandPlan> {
        if !node.is_file() {
            return Err(DshNativeError::NotAFile {
                kind: "node decoder".into(),
                path: node.to_path_buf(),
            });
        }
        let Some(path) = self.locate_log(session_id)? else {
            return Err(DshNativeError::SessionUnavailable {
                session_id: session_id.to_string(),
            });
        };
        if path.extension().and_then(|ext| ext.to_str()) != Some("zstd") {
            return Err(DshNativeError::History {
                session_id: session_id.to_string(),
                reason: "session log is already plain JSONL; use read_plain_log".into(),
            });
        }
        let args = vec![
            "--input-type=module".to_string(),
            "-e".to_string(),
            NODE_ZSTD_SCRIPT.to_string(),
            path.display().to_string(),
        ];
        Ok(NativeCommandPlan {
            program: node.to_path_buf(),
            args,
            cwd: self.home.clone(),
            env: Vec::new(),
            display: format!(
                "node --input-type=module -e <dsh-zstd-decoder> {}",
                path.display()
            ),
        })
    }
}

fn projection_from_value(session_id: &str, value: &Value) -> Result<SessionProjection> {
    let version = value.get("version").and_then(Value::as_u64).unwrap_or(0);
    if version != SUPPORTED_PROJECTION_VERSION {
        return Err(DshNativeError::UnsupportedProjectionVersion {
            observed: version,
            supported: SUPPORTED_PROJECTION_VERSION,
        });
    }
    let record = value.get("record").unwrap_or(&Value::Null);
    let identity = record.get("identity").unwrap_or(&Value::Null);
    let rows = record.get("rows").unwrap_or(&Value::Null);
    let cwd = string_at(identity, &["cwd"])
        .or_else(|| string_at(rows, &["workingDirectory", "val"]))
        .ok_or_else(|| DshNativeError::History {
            session_id: session_id.to_string(),
            reason: "projection has no cwd".into(),
        })?;
    let model = rows
        .get("modelSelection")
        .and_then(|row| row.get("val"))
        .and_then(|value| value.get("lastUsed"))
        .and_then(model_from_value);
    let pending_model = rows
        .get("modelSelection")
        .and_then(|row| row.get("val"))
        .and_then(|value| value.get("pending"))
        .and_then(model_from_value);
    let permissions = rows
        .get("permissions")
        .and_then(|row| row.get("val"))
        .map(|value| NativePermissions {
            preset: value.get("preset").and_then(Value::as_str).map(str::to_string),
            sandbox: value.get("sandbox").and_then(Value::as_str).map(str::to_string),
            approval: value.get("approval").and_then(Value::as_str).map(str::to_string),
            seeded: value.get("seeded").and_then(Value::as_bool),
        });
    let turn_value = rows.get("turnBoundary").and_then(|row| row.get("val"));
    let last_usage_step = rows
        .get("tokenUsage")
        .and_then(|row| row.get("val"))
        .and_then(|value| value.get("last"))
        .and_then(|value| value.get("step"))
        .and_then(Value::as_u64);
    let turn = TurnBoundary {
        current_turn: turn_value.and_then(|value| value.get("lastTurn")).and_then(Value::as_u64),
        current_step: last_usage_step,
        last_turn_end: None,
        open: value_at(rows, &["approvalState", "val", "turnOpen"]).and_then(Value::as_bool),
        last_step_boundary: turn_value
            .and_then(|value| value.get("lastStepBoundary"))
            .and_then(|value| value.get("kind"))
            .and_then(Value::as_str)
            .map(str::to_string),
    };
    let usage_value = rows.get("tokenUsage").and_then(|row| row.get("val"));
    let totals = usage_value.and_then(|value| value.get("totals"));
    let usage = ProjectionUsage {
        totals: UsageTotals {
            input_tokens: totals
                .and_then(|value| value.get("uncachedInputTokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0),
            output_tokens: totals
                .and_then(|value| value.get("outputTokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0),
            total_tokens: None,
            cache_read_tokens: totals
                .and_then(|value| value.get("cacheReadTokens"))
                .and_then(Value::as_u64),
            cache_write_tokens: totals
                .and_then(|value| value.get("cacheWriteTokens"))
                .and_then(Value::as_u64),
            reasoning_tokens: None,
            samples: totals.is_some() as u64,
            complete: totals.is_some(),
        },
        last_turn: usage_value
            .and_then(|value| value.get("last"))
            .and_then(|value| value.get("turn"))
            .and_then(Value::as_u64),
        last_step: usage_value
            .and_then(|value| value.get("last"))
            .and_then(|value| value.get("step"))
            .and_then(Value::as_u64),
        last: usage_value
            .and_then(|value| value.get("last"))
            .and_then(|value| value.get("buckets"))
            .map(|buckets| Usage {
                input_tokens: buckets
                    .get("uncachedInputTokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                output_tokens: buckets.get("outputTokens").and_then(Value::as_u64).unwrap_or(0),
                total_tokens: None,
                cache_read_tokens: buckets.get("cacheReadTokens").and_then(Value::as_u64),
                cache_write_tokens: buckets.get("cacheWriteTokens").and_then(Value::as_u64),
                reasoning_tokens: None,
            }),
    };
    let context_value = rows.get("contextPressure").and_then(|row| row.get("val"));
    let context = ContextPressure {
        surface_tokens: context_value
            .and_then(|value| value.get("surfaceTokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
        context_window: context_value
            .and_then(|value| value.get("contextWindow"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
        pressure_tokens: context_value
            .and_then(|value| value.get("pressureTokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
    };
    let inbox_value = rows.get("inbox").and_then(|row| row.get("val"));
    let inbox = InboxState {
        next_turn: inbox_value
            .and_then(|value| value.get("next-turn"))
            .and_then(Value::as_array)
            .map(|items| items.len() as u64)
            .unwrap_or(0),
        next_step: inbox_value
            .and_then(|value| value.get("next-step"))
            .and_then(Value::as_array)
            .map(|items| items.len() as u64)
            .unwrap_or(0),
    };
    let questions = value_at(rows, &["userQuestions", "val", "questions"]);
    let user_questions = UserQuestionsState {
        active: questions
            .and_then(|value| value.get("active"))
            .and_then(Value::as_array)
            .map(|items| items.len() as u64)
            .unwrap_or(0),
        settled: questions
            .and_then(|value| value.get("settled"))
            .and_then(Value::as_array)
            .map(|items| items.len() as u64)
            .unwrap_or(0),
    };
    let approval_state = rows
        .get("approvalState")
        .and_then(|row| row.get("val"))
        .map(|value| ApprovalState {
            policy: value.get("policy").and_then(Value::as_str).map(str::to_string),
            turn_open: value.get("turnOpen").and_then(Value::as_bool).unwrap_or(false),
        });
    Ok(SessionProjection {
        session_id: session_id.to_string(),
        projection_version: version,
        format_version: identity.get("formatVersion").and_then(Value::as_u64),
        created_at_ms: identity.get("createdAt").and_then(Value::as_u64),
        cwd: PathBuf::from(cwd),
        title: rows
            .get("title")
            .and_then(|row| row.get("val"))
            .and_then(Value::as_str)
            .map(str::to_string),
        model,
        pending_model,
        permissions,
        working_directory: rows
            .get("workingDirectory")
            .and_then(|row| row.get("val"))
            .and_then(Value::as_str)
            .map(PathBuf::from),
        turn,
        usage,
        context,
        inbox,
        user_questions,
        sandbox_mode: rows
            .get("sandboxMode")
            .and_then(|row| row.get("val"))
            .and_then(Value::as_str)
            .map(str::to_string),
        approval_state,
        log_path: None,
        log_bytes: None,
    })
}

fn model_from_value(value: &Value) -> Option<ModelRoute> {
    Some(ModelRoute {
        provider: value.get("provider")?.as_str()?.to_string(),
        model: value.get("model")?.as_str()?.to_string(),
        context_window: None,
        system_prompt_update: None,
        source: "projection".into(),
    })
}

/// Node 24 ships zstd in `node:zlib`; the dsh log appends one small frame per
/// event, so the decoder walks frame magic and merges false positives into the
/// next candidate. It only reads the given file and writes JSONL to stdout.
pub const NODE_ZSTD_SCRIPT: &str = r#"import { readFileSync } from 'node:fs';
import { zstdDecompressSync } from 'node:zlib';
const file = process.argv[1];
const b = readFileSync(file);
const starts = [];
for (let i = 0; i + 4 <= b.length; i += 1) {
  if (b[i] === 0x28 && b[i + 1] === 0xb5 && b[i + 2] === 0x2f && b[i + 3] === 0xfd) starts.push(i);
}
if (starts.length === 0) { process.stderr.write('dsh-zstd: no frame\n'); process.exit(3); }
let start = 0;
const parts = [];
while (start < starts.length) {
  let end = start + 1;
  let ok = false;
  while (end <= starts.length) {
    const from = starts[start];
    const to = end < starts.length ? starts[end] : b.length;
    try { parts.push(zstdDecompressSync(b.subarray(from, to)).toString('utf8')); ok = true; break; }
    catch { end += 1; }
  }
  if (!ok) { process.stderr.write('dsh-zstd: frame decode failed\n'); process.exit(4); }
  start = end;
}
process.stdout.write(parts.join(''));
"#;

/// The native cwd tag is a lookup hint only; `locate_log` also walks the
/// session root, so a tag mismatch cannot create a false positive.
pub fn session_cwd_tag(cwd: &Path) -> String {
    native_cwd_tag(cwd)
}

