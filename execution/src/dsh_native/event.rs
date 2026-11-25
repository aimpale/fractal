//! Strict parser and owner-side state for the shipped `--json` run stream.
//!
//! The emitter is trusted native code, so a malformed known event is a protocol
//! fault. Unknown future event types are counted, not guessed into a turn.

use super::config::{
    MAX_EVENT_LINE_BYTES, MAX_FINAL_BYTES, MAX_TEXT_EVENT_BYTES, MAX_TOOL_CALLS,
    MAX_TOOL_INPUT_BYTES, MAX_TOOL_RESULT_BYTES,
};
use super::error::{DshNativeError, Result};
use super::util::{sha256_bytes, same_path, truncate_utf8};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativePhase {
    TurnStart,
    StepStart,
    StepEnd,
    TurnEnd,
    Other(String),
}

impl NativePhase {
    pub fn parse(value: &str) -> Self {
        match value {
            "turn_start" => Self::TurnStart,
            "step_start" => Self::StepStart,
            "step_end" => Self::StepEnd,
            "turn_end" => Self::TurnEnd,
            other => Self::Other(other.to_string()),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::TurnStart => "turn_start",
            Self::StepStart => "step_start",
            Self::StepEnd => "step_end",
            Self::TurnEnd => "turn_end",
            Self::Other(other) => other,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnReason {
    Completed,
    Failed,
    Error,
    Cancelled,
    Interrupted,
    MaxTurns,
    Other(String),
}

impl TurnReason {
    pub fn parse(value: &str) -> Self {
        match value {
            "completed" => Self::Completed,
            "failed" => Self::Failed,
            "error" => Self::Error,
            "cancelled" => Self::Cancelled,
            "interrupted" => Self::Interrupted,
            "max-turns" | "max_turns" => Self::MaxTurns,
            other => Self::Other(other.to_string()),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Error => "error",
            Self::Cancelled => "cancelled",
            Self::Interrupted => "interrupted",
            Self::MaxTurns => "max-turns",
            Self::Other(other) => other,
        }
    }

    pub fn is_terminal_success(&self) -> bool {
        matches!(self, Self::Completed)
    }

    pub fn is_cancel(&self) -> bool {
        matches!(self, Self::Cancelled | Self::Interrupted)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    Completed,
    Error,
    Other(String),
}

impl ToolStatus {
    pub fn parse(value: &str) -> Self {
        match value {
            "completed" => Self::Completed,
            "error" => Self::Error,
            other => Self::Other(other.to_string()),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Completed => "completed",
            Self::Error => "error",
            Self::Other(other) => other,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UsageTotals {
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
    pub samples: u64,
    /// False means at least one contribution omitted a bucket, or no sample was
    /// observed. Missing is not zero.
    pub complete: bool,
}

impl UsageTotals {
    pub fn add(&mut self, usage: &Usage) {
        let first = self.samples == 0;
        self.input_tokens = self.input_tokens.saturating_add(usage.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(usage.output_tokens);
        self.total_tokens = if first {
            usage.total_tokens
        } else {
            super::util::add_optional(self.total_tokens, usage.total_tokens)
        };
        self.cache_read_tokens = if first {
            usage.cache_read_tokens
        } else {
            super::util::add_optional(self.cache_read_tokens, usage.cache_read_tokens)
        };
        self.cache_write_tokens = if first {
            usage.cache_write_tokens
        } else {
            super::util::add_optional(self.cache_write_tokens, usage.cache_write_tokens)
        };
        self.reasoning_tokens = if first {
            usage.reasoning_tokens
        } else {
            super::util::add_optional(self.reasoning_tokens, usage.reasoning_tokens)
        };
        self.samples = self.samples.saturating_add(1);
        if first {
            self.complete = true;
        }
        // A missing total/cache bucket makes the aggregate unknowable; a
        // missing reasoning bucket is ordinary and does not.
        if usage.total_tokens.is_none()
            || usage.cache_read_tokens.is_none()
            || usage.cache_write_tokens.is_none()
        {
            self.complete = false;
        }
    }

    pub fn mark_incomplete(&mut self) {
        self.complete = false;
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LiveEvent {
    Session {
        session_id: String,
        cwd: Option<String>,
    },
    Status {
        phase: NativePhase,
        turn: Option<u64>,
        step: Option<u64>,
        reason: Option<TurnReason>,
        usage: Option<Usage>,
    },
    Text {
        text: String,
        truncated: bool,
    },
    Thinking {
        bytes: u64,
        truncated: bool,
    },
    ToolCall {
        call_id: String,
        tool: String,
        input: Option<Value>,
        input_sha256: String,
        input_bytes: u64,
    },
    ToolResult {
        call_id: String,
        status: ToolStatus,
        result: String,
        truncated: bool,
        error: Option<Value>,
    },
    Final {
        session_id: Option<String>,
        reason: Option<TurnReason>,
        text: String,
        truncated: bool,
    },
    Unknown {
        kind: String,
    },
}

impl LiveEvent {
    pub fn kind(&self) -> &str {
        match self {
            Self::Session { .. } => "session",
            Self::Status { .. } => "status",
            Self::Text { .. } => "text",
            Self::Thinking { .. } => "thinking",
            Self::ToolCall { .. } => "tool_call",
            Self::ToolResult { .. } => "tool_result",
            Self::Final { .. } => "final",
            Self::Unknown { .. } => "unknown",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolCallRef {
    pub call_id: String,
    pub tool: String,
    pub input: Option<Value>,
    pub input_sha256: String,
    pub input_bytes: u64,
    pub truncated: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolResultRef {
    pub call_id: String,
    pub status: ToolStatus,
    pub result: String,
    pub truncated: bool,
    pub error: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FinalEvent {
    pub session_id: Option<String>,
    pub reason: Option<TurnReason>,
    pub text: String,
    pub truncated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnStateKind {
    Completed,
    Partial,
    Failed,
    Cancelled,
    Unknown,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TurnOutcome {
    pub state: TurnStateKind,
    pub session_id: Option<String>,
    pub reason: Option<TurnReason>,
    pub text: String,
    pub text_truncated: bool,
    pub usage: UsageTotals,
    pub exit_code: Option<i32>,
    pub cancel: CancelState,
    pub detail: String,
}

impl TurnOutcome {
    /// Only a committed native `completed` final plus an observed successful
    /// exit is a delivered useful turn. A receipt or text alone is not.
    pub fn useful(&self) -> bool {
        self.state == TurnStateKind::Completed
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum CancelState {
    NotRequested,
    Requested {
        after_events: u64,
    },
    Applied {
        exit_code: Option<i32>,
    },
    Unknown {
        reason: String,
    },
}

impl Default for CancelState {
    fn default() -> Self {
        Self::NotRequested
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CancelDecision {
    Requested { after_events: u64 },
    AlreadyRequested,
    AlreadyTerminal,
    NotRunning,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExitObservation {
    pub observed: bool,
    pub code: Option<i32>,
    pub success: bool,
}

impl ExitObservation {
    pub fn unknown() -> Self {
        Self {
            observed: false,
            code: None,
            success: false,
        }
    }

    pub fn new(code: i32) -> Self {
        Self {
            observed: true,
            code: Some(code),
            success: code == 0,
        }
    }

    pub fn success() -> Self {
        Self {
            observed: true,
            code: Some(0),
            success: true,
        }
    }
}

#[derive(Clone, Debug)]
struct BoundedText {
    text: String,
    original_bytes: u64,
    truncated: bool,
}

impl BoundedText {
    fn new() -> Self {
        Self {
            text: String::new(),
            original_bytes: 0,
            truncated: false,
        }
    }

    fn push(&mut self, text: &str, limit: usize) {
        self.original_bytes = self.original_bytes.saturating_add(text.len() as u64);
        let remaining = limit.saturating_sub(self.text.len());
        if remaining == 0 {
            if !text.is_empty() {
                self.truncated = true;
            }
            return;
        }
        let (part, cut) = truncate_utf8(text, remaining);
        if cut {
            self.truncated = true;
        }
        self.text.push_str(&part);
    }

    fn set(&mut self, text: &str, truncated: bool, limit: usize) {
        self.original_bytes = text.len() as u64;
        let (part, cut) = truncate_utf8(text, limit);
        self.text = part;
        self.truncated = truncated || cut;
    }
}

#[derive(Clone, Debug)]
pub struct LiveSession {
    cwd: PathBuf,
    profile: String,
    assigned_session_id: Option<String>,
    session_id: Option<String>,
    events: u64,
    text: BoundedText,
    final_event: Option<FinalEvent>,
    last_phase: Option<NativePhase>,
    turn: Option<u64>,
    step: Option<u64>,
    last_turn_reason: Option<TurnReason>,
    usage: UsageTotals,
    tool_calls: Vec<ToolCallRef>,
    tool_results: Vec<ToolResultRef>,
    dropped_tool_calls: u64,
    dropped_tool_results: u64,
    thinking_events: u64,
    thinking_bytes: u64,
    unknown_types: BTreeMap<String, u64>,
    malformed_lines: u64,
    oversized_lines: u64,
    eof: bool,
    post_final_events: u64,
    cancel: CancelState,
}

impl LiveSession {
    pub fn new(cwd: impl Into<PathBuf>, profile: impl Into<String>, assigned_session_id: Option<String>) -> Self {
        Self {
            cwd: cwd.into(),
            profile: profile.into(),
            assigned_session_id,
            session_id: None,
            events: 0,
            text: BoundedText::new(),
            final_event: None,
            last_phase: None,
            turn: None,
            step: None,
            last_turn_reason: None,
            usage: UsageTotals::default(),
            tool_calls: Vec::new(),
            tool_results: Vec::new(),
            dropped_tool_calls: 0,
            dropped_tool_results: 0,
            thinking_events: 0,
            thinking_bytes: 0,
            unknown_types: BTreeMap::new(),
            malformed_lines: 0,
            oversized_lines: 0,
            eof: false,
            post_final_events: 0,
            cancel: CancelState::NotRequested,
        }
    }

    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    pub fn assigned_session_id(&self) -> Option<&str> {
        self.assigned_session_id.as_deref()
    }

    pub fn events(&self) -> u64 {
        self.events
    }

    pub fn text(&self) -> &str {
        &self.text.text
    }

    pub fn text_truncated(&self) -> bool {
        self.text.truncated
    }

    pub fn text_bytes(&self) -> u64 {
        self.text.original_bytes
    }

    pub fn final_event(&self) -> Option<&FinalEvent> {
        self.final_event.as_ref()
    }

    pub fn last_phase(&self) -> Option<&NativePhase> {
        self.last_phase.as_ref()
    }

    pub fn turn(&self) -> Option<u64> {
        self.turn
    }

    pub fn step(&self) -> Option<u64> {
        self.step
    }

    pub fn usage(&self) -> &UsageTotals {
        &self.usage
    }

    pub fn tool_calls(&self) -> &[ToolCallRef] {
        &self.tool_calls
    }

    pub fn tool_results(&self) -> &[ToolResultRef] {
        &self.tool_results
    }

    pub fn unknown_types(&self) -> &BTreeMap<String, u64> {
        &self.unknown_types
    }

    pub fn malformed_lines(&self) -> u64 {
        self.malformed_lines
    }

    pub fn oversized_lines(&self) -> u64 {
        self.oversized_lines
    }

    pub fn thinking_events(&self) -> u64 {
        self.thinking_events
    }

    pub fn thinking_bytes(&self) -> u64 {
        self.thinking_bytes
    }

    pub fn dropped_tool_calls(&self) -> u64 {
        self.dropped_tool_calls
    }

    pub fn dropped_tool_results(&self) -> u64 {
        self.dropped_tool_results
    }

    pub fn post_final_events(&self) -> u64 {
        self.post_final_events
    }

    pub fn eof(&self) -> bool {
        self.eof
    }

    pub fn cancel_state(&self) -> &CancelState {
        &self.cancel
    }

    pub fn turn_active(&self) -> bool {
        self.final_event.is_none() && !self.eof
    }

    pub fn observe_line(&mut self, line: &str) -> Result<LiveEvent> {
        let event = match parse_live_line(line) {
            Ok(event) => event,
            Err(error) => {
                if matches!(error, DshNativeError::OversizedLine { .. }) {
                    self.oversized_lines = self.oversized_lines.saturating_add(1);
                } else {
                    self.malformed_lines = self.malformed_lines.saturating_add(1);
                }
                return Err(error);
            }
        };
        self.observe_event(event)
    }

    /// Apply one already-parsed event. This lets an owner claim custody from
    /// the opening `session` event before any input is admitted.
    pub fn observe_event(&mut self, event: LiveEvent) -> Result<LiveEvent> {
        if self.session_id.is_none() && !matches!(event, LiveEvent::Session { .. }) {
            return Err(DshNativeError::UnboundSession);
        }
        self.events = self.events.saturating_add(1);
        if self.final_event.is_some() {
            self.post_final_events = self.post_final_events.saturating_add(1);
        }
        match &event {
            LiveEvent::Session { session_id, cwd } => {
                if session_id.is_empty() {
                    return Err(DshNativeError::LiveProtocol {
                        detail: "session event has an empty sessionId".into(),
                    });
                }
                if let Some(assigned) = &self.assigned_session_id {
                    if assigned != session_id {
                        return Err(DshNativeError::SessionMismatch {
                            assigned: assigned.clone(),
                            observed: session_id.clone(),
                        });
                    }
                }
                if let Some(bound) = &self.session_id {
                    if bound != session_id {
                        return Err(DshNativeError::SessionMismatch {
                            assigned: bound.clone(),
                            observed: session_id.clone(),
                        });
                    }
                }
                if let Some(cwd) = cwd {
                    if !same_path(Path::new(cwd), &self.cwd) {
                        return Err(DshNativeError::CwdMismatch {
                            expected: self.cwd.clone(),
                            observed: PathBuf::from(cwd),
                        });
                    }
                }
                self.session_id = Some(session_id.clone());
            }
            LiveEvent::Status {
                phase,
                turn,
                step,
                reason,
                usage,
            } => {
                self.last_phase = Some(phase.clone());
                if let Some(turn) = turn {
                    self.turn = Some(*turn);
                }
                if let Some(step) = step {
                    self.step = Some(*step);
                }
                if let Some(reason) = reason {
                    self.last_turn_reason = Some(reason.clone());
                }
                if matches!(phase, NativePhase::StepEnd) {
                    match usage {
                        Some(usage) => self.usage.add(usage),
                        None => self.usage.mark_incomplete(),
                    }
                }
            }
            LiveEvent::Text { text, .. } => {
                self.text.push(text, MAX_FINAL_BYTES);
            }
            LiveEvent::Thinking { bytes, .. } => {
                self.thinking_events = self.thinking_events.saturating_add(1);
                self.thinking_bytes = self.thinking_bytes.saturating_add(*bytes);
            }
            LiveEvent::ToolCall {
                call_id,
                tool,
                input,
                input_sha256,
                input_bytes,
            } => {
                if self.tool_calls.len() < MAX_TOOL_CALLS {
                    self.tool_calls.push(ToolCallRef {
                        call_id: call_id.clone(),
                        tool: tool.clone(),
                        input: input.clone(),
                        input_sha256: input_sha256.clone(),
                        input_bytes: *input_bytes,
                        truncated: input.is_none() && *input_bytes > MAX_TOOL_INPUT_BYTES as u64,
                    });
                } else {
                    self.dropped_tool_calls = self.dropped_tool_calls.saturating_add(1);
                }
            }
            LiveEvent::ToolResult {
                call_id,
                status,
                result,
                truncated,
                error,
            } => {
                if self.tool_results.len() < MAX_TOOL_CALLS {
                    self.tool_results.push(ToolResultRef {
                        call_id: call_id.clone(),
                        status: status.clone(),
                        result: result.clone(),
                        truncated: *truncated,
                        error: error.clone(),
                    });
                } else {
                    self.dropped_tool_results = self.dropped_tool_results.saturating_add(1);
                }
            }
            LiveEvent::Final {
                session_id,
                reason,
                text,
                truncated,
            } => {
                if let Some(session_id) = session_id {
                    if session_id.is_empty() {
                        return Err(DshNativeError::LiveProtocol {
                            detail: "final event has an empty sessionId".into(),
                        });
                    }
                    if let Some(assigned) = &self.assigned_session_id {
                        if assigned != session_id {
                            return Err(DshNativeError::SessionMismatch {
                                assigned: assigned.clone(),
                                observed: session_id.clone(),
                            });
                        }
                    }
                    if let Some(bound) = &self.session_id {
                        if bound != session_id {
                            return Err(DshNativeError::SessionMismatch {
                                assigned: bound.clone(),
                                observed: session_id.clone(),
                            });
                        }
                    }
                    self.session_id = Some(session_id.clone());
                }
                if self.session_id.is_none() {
                    return Err(DshNativeError::UnboundSession);
                }
                self.final_event = Some(FinalEvent {
                    session_id: session_id.clone(),
                    reason: reason.clone(),
                    text: text.clone(),
                    truncated: *truncated,
                });
                if !text.is_empty() {
                    self.text.set(text, *truncated, MAX_FINAL_BYTES);
                }
            }
            LiveEvent::Unknown { kind } => {
                *self.unknown_types.entry(kind.clone()).or_insert(0) += 1;
            }
        }
        Ok(event)
    }

    pub fn observe_eof(&mut self) {
        self.eof = true;
    }

    pub fn request_cancel(&mut self) -> CancelDecision {
        if self.final_event.is_some() || self.eof {
            return CancelDecision::AlreadyTerminal;
        }
        if self.events == 0 {
            return CancelDecision::NotRunning;
        }
        if !matches!(self.cancel, CancelState::NotRequested) {
            return CancelDecision::AlreadyRequested;
        }
        self.cancel = CancelState::Requested {
            after_events: self.events,
        };
        CancelDecision::Requested {
            after_events: self.events,
        }
    }

    pub fn observe_exit(&mut self, exit: ExitObservation) {
        if let CancelState::Requested { .. } = self.cancel {
            self.cancel = if exit.observed {
                CancelState::Applied { exit_code: exit.code }
            } else {
                CancelState::Unknown {
                    reason: "process exit was not observed after the cancel request".into(),
                }
            };
        }
    }

    pub fn outcome(&self, exit: ExitObservation) -> TurnOutcome {
        let text = self.text.text.clone();
        let text_truncated = self.text.truncated;
        let session_id = self.session_id.clone();
        let usage = self.usage.clone();
        let cancel = self.cancel.clone();
        let exit_code = exit.code;
        let Some(final_event) = &self.final_event else {
            let (state, detail) = if text.trim().is_empty() {
                (
                    TurnStateKind::Unknown,
                    "native final event was not observed; exit/therefore no committed answer".to_string(),
                )
            } else {
                (
                    TurnStateKind::Partial,
                    "native final event was not observed; streamed text is not a committed answer".to_string(),
                )
            };
            return TurnOutcome {
                state,
                session_id,
                reason: self.last_turn_reason.clone(),
                text,
                text_truncated,
                usage,
                exit_code,
                cancel,
                detail,
            };
        };
        let reason = final_event.reason.clone();
        let reason_kind = reason.as_ref();
        let (state, detail) = match reason_kind {
            Some(reason) if reason.is_terminal_success() => {
                if text.trim().is_empty() {
                    (
                        TurnStateKind::Failed,
                        "native final completed but no useful text was committed".to_string(),
                    )
                } else if !exit.observed {
                    (
                        TurnStateKind::Partial,
                        "native final completed but process exit was not observed".to_string(),
                    )
                } else if exit.success {
                    (
                        TurnStateKind::Completed,
                        "native final completed with useful text and observed successful exit".to_string(),
                    )
                } else {
                    (
                        TurnStateKind::Partial,
                        format!("native final completed but process exited with {:?}", exit.code),
                    )
                }
            }
            Some(reason) if reason.is_cancel() => (
                TurnStateKind::Cancelled,
                format!("native final turn reason was {}", reason.as_str()),
            ),
            Some(reason @ (TurnReason::Failed | TurnReason::Error | TurnReason::MaxTurns)) => {
                if text.trim().is_empty() {
                    (
                        TurnStateKind::Failed,
                        format!("native final turn reason was {} and no useful text was committed", reason.as_str()),
                    )
                } else {
                    (
                        TurnStateKind::Partial,
                        format!("native final turn reason was {}; text is partial", reason.as_str()),
                    )
                }
            }
            Some(reason) => {
                if text.trim().is_empty() {
                    (
                        TurnStateKind::Unknown,
                        format!("native final turn reason was unknown: {}", reason.as_str()),
                    )
                } else {
                    (
                        TurnStateKind::Partial,
                        format!("native final turn reason was {}; text is partial", reason.as_str()),
                    )
                }
            }
            None => (
                TurnStateKind::Partial,
                "native final had no durable turn reason".to_string(),
            ),
        };
        TurnOutcome {
            state,
            session_id,
            reason,
            text,
            text_truncated,
            usage,
            exit_code,
            cancel,
            detail,
        }
    }
}

fn required_string(value: &Value, field: &str) -> Result<String> {
    value
        .get(field)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| DshNativeError::LiveProtocol {
            detail: format!("missing or non-string {field}"),
        })
}

fn optional_u64(value: &Value, field: &str) -> Result<Option<u64>> {
    match value.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value.as_u64().map(Some).ok_or_else(|| DshNativeError::LiveProtocol {
            detail: format!("{field} is not a non-negative integer"),
        }),
    }
}

fn optional_usage(value: &Value, field: &str) -> Result<Option<Usage>> {
    match value.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => parse_usage(value).map(Some),
    }
}

fn parse_usage(value: &Value) -> Result<Usage> {
    let object = value.as_object().ok_or_else(|| DshNativeError::LiveProtocol {
        detail: "usage is not an object".into(),
    })?;
    let read = |name: &str, required: bool| -> Result<Option<u64>> {
        match object.get(name) {
            None | Some(Value::Null) if !required => Ok(None),
            Some(value) => value.as_u64().map(Some).ok_or_else(|| DshNativeError::LiveProtocol {
                detail: format!("usage.{name} is not a non-negative integer"),
            }),
            None => Err(DshNativeError::LiveProtocol {
                detail: format!("usage.{name} is missing"),
            }),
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

fn parse_reason(value: Option<&Value>) -> Result<Option<TurnReason>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(TurnReason::parse(value))),
        Some(Value::Object(object)) => {
            let kind = object
                .get("kind")
                .and_then(Value::as_str)
                .ok_or_else(|| DshNativeError::LiveProtocol {
                    detail: "turn reason object has no string kind".into(),
                })?;
            Ok(Some(TurnReason::parse(kind)))
        }
        Some(_) => Err(DshNativeError::LiveProtocol {
            detail: "turn reason is neither a string nor an object".into(),
        }),
    }
}

pub fn parse_live_line(line: &str) -> Result<LiveEvent> {
    if line.len() as u64 > MAX_EVENT_LINE_BYTES {
        return Err(DshNativeError::OversizedLine {
            bytes: line.len() as u64,
            limit: MAX_EVENT_LINE_BYTES,
        });
    }
    let value: Value = serde_json::from_str(line).map_err(|error| DshNativeError::LiveProtocol {
        detail: format!("malformed JSON: {error}"),
    })?;
    let kind = value
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| DshNativeError::LiveProtocol {
            detail: "event has no string type".into(),
        })?;
    match kind {
        "session" => {
            let session_id = required_string(&value, "sessionId")?;
            let cwd = value
                .get("cwd")
                .and_then(Value::as_str)
                .map(str::to_string);
            Ok(LiveEvent::Session { session_id, cwd })
        }
        "status" => {
            let phase = NativePhase::parse(&required_string(&value, "phase")?);
            let turn = optional_u64(&value, "turn")?;
            let step = optional_u64(&value, "step")?;
            let reason = parse_reason(value.get("reason"))?;
            let usage = optional_usage(&value, "usage")?;
            Ok(LiveEvent::Status {
                phase,
                turn,
                step,
                reason,
                usage,
            })
        }
        "text" => {
            let raw = required_string(&value, "text")?;
            let (text, truncated) = truncate_utf8(&raw, MAX_TEXT_EVENT_BYTES);
            Ok(LiveEvent::Text { text, truncated })
        }
        "thinking" => {
            let raw = required_string(&value, "text")?;
            Ok(LiveEvent::Thinking {
                bytes: raw.len() as u64,
                truncated: false,
            })
        }
        "tool_call" => {
            let call_id = required_string(&value, "callId")?;
            let tool = required_string(&value, "tool")?;
            let input = value.get("input").cloned();
            let serialized = input
                .as_ref()
                .map(|input| serde_json::to_vec(input).unwrap_or_default())
                .unwrap_or_default();
            let input_bytes = serialized.len() as u64;
            let input_sha256 = sha256_bytes(&serialized);
            let bounded_input = if input_bytes <= MAX_TOOL_INPUT_BYTES as u64 {
                input
            } else {
                None
            };
            Ok(LiveEvent::ToolCall {
                call_id,
                tool,
                input: bounded_input,
                input_sha256,
                input_bytes,
            })
        }
        "tool_result" => {
            let call_id = required_string(&value, "callId")?;
            let status = ToolStatus::parse(&required_string(&value, "status")?);
            let raw = value
                .get("result")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let (result, truncated) = truncate_utf8(&raw, MAX_TOOL_RESULT_BYTES);
            let error = value.get("error").cloned();
            Ok(LiveEvent::ToolResult {
                call_id,
                status,
                result,
                truncated,
                error,
            })
        }
        "final" => {
            let session_id = value
                .get("sessionId")
                .and_then(Value::as_str)
                .map(str::to_string);
            let reason = parse_reason(value.get("reason"))?;
            let raw = required_string(&value, "text")?;
            let (text, truncated) = truncate_utf8(&raw, MAX_FINAL_BYTES);
            Ok(LiveEvent::Final {
                session_id,
                reason,
                text,
                truncated,
            })
        }
        other => Ok(LiveEvent::Unknown {
            kind: other.to_string(),
        }),
    }
}
