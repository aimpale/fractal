//! Neutral memory hand-off seam for the window prototype.
//!
//! This module defines window-owned turn/tool/outcome records and integration
//! points implemented by the default embedded AutomaticMemory consumer:
//!
//! * `before_send`: called after the user accepts a prompt, before the prompt is
//!   written to the native CLI. An implementation may return a context prefix.
//! * `after_turn`: called once the native turn reaches a terminal outcome.
//!
//! `Spool` is a test fixture only; ordinary launches do not persist a raw spool.
//! Memory failures surface as notices while ordinary CLI work remains available.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
#[cfg(test)] use std::fs;

pub const SCHEMA: &str = "fractal.window.handoff.v1";

/// E1 common seam. These names and shapes are the published contract with the
/// memory zone (`INTERFACE.md`, FR-E1-INTERFACE-20261118-r1). JSON field names
/// equal the Rust names; `E1Scope` and `E1RuleChange` are tagged by `kind` in
/// snake_case. IDs are opaque strings, generations are `u64`, revisions `i64`.
pub const E1_SCHEMA: &str = "fractal.e1.handoff.v1";

/// One automatic memo is deliberately short. A rule that does not fit is
/// dropped whole rather than truncated; the ordinary answer still proceeds.
pub const E1_PACKET_MAX_BYTES: usize = 4 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum E1Scope {
    NoProject,
    Project { project_id: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1TurnIdentity {
    pub session_id: String,
    pub attempt_id: String,
    pub origin_id: String,
    pub owner_epoch: u64,
    pub client_generation: u64,
    pub context_generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1NativeBinding {
    pub adapter: String,
    pub connection_id: String,
    pub thread_id: String,
    pub turn_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1Context {
    pub turn: E1TurnIdentity,
    pub owner_id: String,
    pub cwd: PathBuf,
    pub scope: E1Scope,
    pub native: Option<E1NativeBinding>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct E1Revision {
    pub source_id: String,
    pub memory_id: String,
    pub revision: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1RuleText {
    pub instruction: String,
    pub condition: String,
    pub exceptions: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum E1RuleChange {
    Confirm { rule: E1RuleText },
    Correct { target: E1Revision, instruction: String },
    Withdraw { target: E1Revision },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1RuleCommand {
    pub event_id: String,
    pub context: E1Context,
    pub user_text: String,
    pub change: E1RuleChange,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1RuleReceipt {
    pub event_id: String,
    pub revision: E1Revision,
    pub status: String,
    pub previous: Option<E1Revision>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1Packet {
    pub packet_id: String,
    pub owner_id: String,
    pub visibility: E1Scope,
    pub revisions: Vec<E1Revision>,
    pub text: String,
}

/// The sealed admission handed to the native actor. The actor validates the
/// generations and the memory epoch at the actual `turn/start` serialization;
/// a withdrawal or rule change after this seal drops the memo, not the turn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1Admission {
    pub attempt_id: String,
    pub origin_id: String,
    pub packet_id: String,
    pub text: String,
    pub revisions: Vec<E1Revision>,
    pub revision_key: String,
    pub owner_epoch: u64,
    pub client_generation: u64,
    pub context_generation: u64,
    pub memory_epoch: u64,
    pub admitted_at_ms: u64,
}

impl E1Admission {
    pub fn from_packet(
        attempt_id: &str,
        origin_id: &str,
        packet: &E1Packet,
        owner_epoch: u64,
        client_generation: u64,
        context_generation: u64,
        memory_epoch: u64,
    ) -> Self {
        Self {
            attempt_id: attempt_id.to_string(),
            origin_id: origin_id.to_string(),
            packet_id: packet.packet_id.clone(),
            text: packet.text.clone(),
            revisions: packet.revisions.clone(),
            revision_key: packet.revision_key(),
            owner_epoch,
            client_generation,
            context_generation,
            memory_epoch,
            admitted_at_ms: crate::model::now_ms(),
        }
    }
}

/// Switchable E1 observation. Disabled unless `FRACTAL_E1_OBSERVE` is set.
/// Lines carry IDs, sizes and hashes; the memo/user text is never written.
pub const E1_OBSERVE_ENV: &str = "FRACTAL_E1_OBSERVE";

pub fn e1_observe_enabled() -> bool {
    std::env::var_os(E1_OBSERVE_ENV)
        .is_some_and(|value| !value.is_empty() && value != "0")
}

static E1_OBSERVE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn e1_observe(home: &Path, stage: &str, fields: Value) {
    if !e1_observe_enabled() {
        return;
    }
    let mut record = serde_json::json!({
        "schema": E1_SCHEMA,
        "stage": stage,
        "at_ms": crate::model::now_ms(),
    });
    if let (Some(target), Value::Object(extra)) = (record.as_object_mut(), fields) {
        for (key, value) in extra {
            target.insert(key, value);
        }
    }
    let Ok(line) = serde_json::to_string(&record) else { return };
    let _guard = E1_OBSERVE_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let result = OpenOptions::new()
        .create(true)
        .append(true)
        .open(home.join("e1-observe.jsonl"))
        .and_then(|mut file| writeln!(file, "{line}"));
    if let Err(error) = result {
        eprintln!("[e1-observe] {error}");
    }
}

impl E1Context {
    /// `event_id = {origin_id}/{kind}`; the origin is assigned once per
    /// accepted direct reply or addressed operation and never regenerated.
    pub fn event_id(&self, kind: &str) -> String {
        format!("{}/{kind}", self.turn.origin_id)
    }
}

impl E1RuleChange {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Confirm { .. } => "confirm",
            Self::Correct { .. } => "correct",
            Self::Withdraw { .. } => "withdraw",
        }
    }
}

impl E1RuleText {
    /// Whole condition and every exception are kept verbatim. The memory zone
    /// owns the real wording; this only renders a validated rule.
    pub fn render(&self) -> String {
        let mut out = String::new();
        out.push_str(self.instruction.trim());
        out.push_str("\nУсловие: ");
        out.push_str(self.condition.trim());
        if self.exceptions.is_empty() {
            out.push_str("\nИсключения: нет");
        } else {
            out.push_str("\nИсключения:");
            for exception in &self.exceptions {
                out.push_str("\n- ");
                out.push_str(exception.trim());
            }
        }
        out
    }

    /// A rule without an instruction or without a condition is incomplete and
    /// cannot be confirmed as an E1 form rule.
    pub fn validate(&self) -> Result<(), String> {
        if self.instruction.trim().is_empty() {
            return Err("rule instruction is empty".into());
        }
        if self.condition.trim().is_empty() {
            return Err("rule condition is empty".into());
        }
        Ok(())
    }
}

impl E1Packet {
    /// The final local admission is about a complete, bounded, addressed
    /// packet: non-empty identity, at least one exact revision and text that
    /// fits the short-memo budget. It deliberately does not infer relevance.
    pub fn validate(&self) -> Result<(), String> {
        if self.packet_id.trim().is_empty() {
            return Err("packet_id is empty".into());
        }
        if self.owner_id.trim().is_empty() {
            return Err("packet owner is empty".into());
        }
        if self.revisions.is_empty() {
            return Err("packet has no memory revision".into());
        }
        if self.text.trim().is_empty() {
            return Err("packet text is empty".into());
        }
        if self.text.len() > E1_PACKET_MAX_BYTES {
            return Err(format!(
                "packet text exceeds {E1_PACKET_MAX_BYTES} bytes"
            ));
        }
        for revision in &self.revisions {
            if revision.source_id.trim().is_empty()
                || revision.memory_id.trim().is_empty()
                || revision.revision <= 0
            {
                return Err("packet carries an invalid revision address".into());
            }
        }
        Ok(())
    }

    /// Stable, order-sensitive address of the exact revisions this packet was
    /// prepared from. Used to compare the delivered packet with the admitted
    /// one; it is not a model payload.
    pub fn revision_key(&self) -> String {
        self.revisions
            .iter()
            .map(|r| format!("{}:{}:{}", r.source_id, r.memory_id, r.revision))
            .collect::<Vec<_>>()
            .join("|")
    }
}

/// Operations the host needs from the memory authority. The real
/// implementation lives in `memory::AutomaticMemory` (memory zone); the host
/// only depends on this seam so a deterministic fixture can prove the order
/// prepare → admit → write without a model, network or user database.
pub trait E1Memory {
    fn e1_rule(&mut self, command: &E1RuleCommand) -> Result<E1RuleReceipt, String>;
    fn e1_prepare(&mut self, context: &E1Context) -> Option<E1Packet>;
    fn e1_admit(&mut self, context: &E1Context, packet: &E1Packet) -> Result<(), String>;
}

#[derive(Clone, Debug, Serialize)]
pub struct TurnContext {
    pub schema: &'static str,
    pub at_ms: u64,
    pub project_id: String,
    pub project_path: String,
    pub session_id: String,
    pub provider: String,
    pub native_session_id: Option<String>,
    pub model: String,
    pub effort: String,
    pub attempt_id: String,
    pub user_text: String,
    pub sent_text: String,
    pub capabilities: Value,
}

#[derive(Clone, Debug, Serialize)]
pub struct ToolRecord {
    pub call_id: String,
    pub name: String,
    pub status: String,
    pub detail: String,
    pub evidence: Option<crate::backend::ToolEvidence>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct TurnOutcome {
    pub status: String,
    pub detail: String,
    pub assistant_text: String,
    pub tool_calls: Vec<ToolRecord>,
    pub context_used: u64,
    pub context_size: u64,
    pub duration_ms: u64,
    pub turn_id: String,
    pub turn_id_source: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct NormalizedEvent {
    pub schema: &'static str,
    pub kind: String,
    pub at_ms: u64,
    pub project_id: String,
    pub project_path: String,
    pub session_id: String,
    pub provider: String,
    pub native_session_id: Option<String>,
    pub attempt_id: String,
    pub turn_id: String,
    pub turn_id_source: String,
    pub role: String,
    pub text: String,
    pub tool: Option<ToolRecord>,
    pub status: String,
    pub detail: String,
}

impl NormalizedEvent {
    pub fn new(kind: &str, ctx: &TurnContext) -> Self {
        Self {
            schema: SCHEMA,
            kind: kind.into(),
            at_ms: crate::model::now_ms(),
            project_id: ctx.project_id.clone(),
            project_path: ctx.project_path.clone(),
            session_id: ctx.session_id.clone(),
            provider: ctx.provider.clone(),
            native_session_id: ctx.native_session_id.clone(),
            attempt_id: ctx.attempt_id.clone(),
            turn_id: String::new(),
            turn_id_source: String::new(),
            role: String::new(),
            text: String::new(),
            tool: None,
            status: String::new(),
            detail: String::new(),
        }
    }
}

pub trait MemoryHooks {
    /// The only prompt-modification seam. Returning `None` means no memory
    /// context is available and the original text is sent unchanged.
    fn before_send(&mut self, ctx: &TurnContext) -> Option<String>;
    fn after_turn(&mut self, ctx: &TurnContext, outcome: &TurnOutcome);
    fn normalized(&mut self, event: &NormalizedEvent);
    fn connection(&mut self, provider: &str, native_session_id: Option<&str>, caps: &Value);
    fn take_notices(&mut self) -> Vec<String> { Vec::new() }
}

#[cfg(test)]
pub struct Spool {
    dir: PathBuf,
    warned: bool,
}

#[cfg(test)]
impl Spool {
    pub fn new(home: &Path) -> Self {
        let dir = home.join("handoff");
        let _ = fs::create_dir_all(&dir);
        Self { dir, warned: false }
    }

    fn append(&mut self, file: &str, value: &impl Serialize) {
        let path = self.dir.join(file);
        let line = match serde_json::to_string(value) {
            Ok(line) => line,
            Err(err) => {
                self.warn(format!("handoff serialize: {err}"));
                return;
            }
        };
        match OpenOptions::new().create(true).append(true).open(&path) {
            Ok(mut f) => {
                if let Err(err) = writeln!(f, "{line}") {
                    self.warn(format!("handoff write {}: {err}", path.display()));
                }
            }
            Err(err) => self.warn(format!("handoff open {}: {err}", path.display())),
        }
    }

    fn warn(&mut self, text: String) {
        if !self.warned {
            eprintln!("{text}");
            self.warned = true;
        }
    }
}

#[cfg(test)]
impl MemoryHooks for Spool {
    fn before_send(&mut self, ctx: &TurnContext) -> Option<String> {
        #[derive(Serialize)]
        struct Record<'a> {
            schema: &'static str,
            kind: &'static str,
            context: &'a TurnContext,
        }
        self.append(
            "events.jsonl",
            &Record {
                schema: SCHEMA,
                kind: "before_send",
                context: ctx,
            },
        );
        // No memory engine is assigned. Do not fabricate context.
        None
    }

    fn after_turn(&mut self, ctx: &TurnContext, outcome: &TurnOutcome) {
        #[derive(Serialize)]
        struct Record<'a> {
            schema: &'static str,
            kind: &'static str,
            at_ms: u64,
            context: &'a TurnContext,
            outcome: &'a TurnOutcome,
        }
        self.append(
            "turns.jsonl",
            &Record {
                schema: SCHEMA,
                kind: "after_turn",
                at_ms: crate::model::now_ms(),
                context: ctx,
                outcome,
            },
        );
    }

    fn normalized(&mut self, event: &NormalizedEvent) {
        self.append("events.jsonl", event);
    }

    fn connection(&mut self, provider: &str, native_session_id: Option<&str>, caps: &Value) {
        #[derive(Serialize)]
        struct Record<'a> {
            schema: &'static str,
            kind: &'static str,
            at_ms: u64,
            provider: &'a str,
            native_session_id: Option<&'a str>,
            capabilities: &'a Value,
        }
        self.append(
            "events.jsonl",
            &Record {
                schema: SCHEMA,
                kind: "connection",
                at_ms: crate::model::now_ms(),
                provider,
                native_session_id,
                capabilities: caps,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spool_records_real_shape_and_returns_no_context() {
        let dir = std::env::temp_dir().join(format!(
            "fractal-handoff-{}",
            crate::model::now_ms()
        ));
        let mut spool = Spool::new(&dir);
        let ctx = TurnContext {
            schema: SCHEMA,
            at_ms: 1,
            project_id: "p".into(),
            project_path: "C:\\tmp".into(),
            session_id: "s".into(),
            provider: "codex".into(),
            native_session_id: Some("n".into()),
            model: "m".into(),
            effort: "low".into(),
            attempt_id: "a".into(),
            user_text: "hi".into(),
            sent_text: "hi".into(),
            capabilities: Value::Null,
        };
        assert!(spool.before_send(&ctx).is_none());
        spool.after_turn(
            &ctx,
            &TurnOutcome {
                status: "completed".into(),
                detail: String::new(),
                assistant_text: "ok".into(),
                tool_calls: vec![],
                context_used: 1,
                context_size: 2,
                duration_ms: 3,
                turn_id: "t".into(),
                turn_id_source: "native".into(),
            },
        );
        let events = fs::read_to_string(dir.join("handoff/events.jsonl")).unwrap();
        assert!(events.contains("\"before_send\""));
        let turns = fs::read_to_string(dir.join("handoff/turns.jsonl")).unwrap();
        assert!(turns.contains("\"after_turn\""));
        assert!(turns.contains("\"attempt_id\":\"a\""));
        let _ = fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod e1_contract_tests {
    use super::*;

    fn revision(revision: i64) -> E1Revision {
        E1Revision {
            source_id: "src-1".into(),
            memory_id: "mem-1".into(),
            revision,
        }
    }

    fn context() -> E1Context {
        E1Context {
            turn: E1TurnIdentity {
                session_id: "session-1".into(),
                attempt_id: "0f0e0d0c-0000-4000-8000-000000000001".into(),
                origin_id: "0f0e0d0c-0000-4000-8000-000000000002".into(),
                owner_epoch: 7,
                client_generation: 11,
                context_generation: 3,
            },
            owner_id: "local:fixture".into(),
            cwd: PathBuf::from(r"C:\fixture\project"),
            scope: E1Scope::Project {
                project_id: "project-1".into(),
            },
            native: Some(E1NativeBinding {
                adapter: "codex".into(),
                connection_id: "session-1/11".into(),
                thread_id: "thread-1".into(),
                turn_id: None,
            }),
        }
    }

    fn rule() -> E1RuleText {
        E1RuleText {
            instruction: "Сначала строка «Итог», затем короткие пункты.".into(),
            condition: "во внутрикомандной сводке".into(),
            exceptions: vec!["для учебного разбора оставляй шаги".into()],
        }
    }

    #[test]
    fn wire_shape_uses_contract_field_names_and_kind_tags() {
        let command = E1RuleCommand {
            event_id: context().event_id("confirm"),
            context: context(),
            user_text: "Подтверждаю правило".into(),
            change: E1RuleChange::Confirm { rule: rule() },
        };
        let value = serde_json::to_value(&command).unwrap();
        assert_eq!(value["event_id"], "0f0e0d0c-0000-4000-8000-000000000002/confirm");
        assert_eq!(value["context"]["turn"]["owner_epoch"], 7);
        assert_eq!(value["context"]["turn"]["client_generation"], 11);
        assert_eq!(value["context"]["turn"]["context_generation"], 3);
        assert_eq!(value["context"]["scope"]["kind"], "project");
        assert_eq!(value["context"]["scope"]["project_id"], "project-1");
        assert_eq!(value["context"]["native"]["thread_id"], "thread-1");
        assert_eq!(value["change"]["kind"], "confirm");
        assert_eq!(value["change"]["rule"]["exceptions"][0], "для учебного разбора оставляй шаги");
        let decoded: E1RuleCommand = serde_json::from_value(value).unwrap();
        assert_eq!(decoded, command);

        let no_project = E1Scope::NoProject;
        assert_eq!(serde_json::to_value(no_project).unwrap()["kind"], "no_project");
    }

    #[test]
    fn addressed_operations_expose_a_stable_revision_address() {
        let correct = E1RuleChange::Correct {
            target: revision(1),
            instruction: "Сначала строка «Риски».".into(),
        };
        let value = serde_json::to_value(&correct).unwrap();
        assert_eq!(value["kind"], "correct");
        assert_eq!(value["target"]["memory_id"], "mem-1");
        assert_eq!(value["target"]["revision"], 1);
        let withdraw = E1RuleChange::Withdraw { target: revision(2) };
        assert_eq!(withdraw.kind(), "withdraw");
        assert_eq!(correct.kind(), "correct");
    }

    #[test]
    fn a_packet_is_bounded_and_keeps_every_whole_condition() {
        let mut packet = E1Packet {
            packet_id: "packet-1".into(),
            owner_id: "local:fixture".into(),
            visibility: E1Scope::NoProject,
            revisions: vec![revision(1)],
            text: rule().render(),
        };
        assert!(packet.text.contains("во внутрикомандной сводке"));
        assert!(packet.text.contains("для учебного разбора"));
        assert_eq!(packet.revision_key(), "src-1:mem-1:1");
        assert!(packet.validate().is_ok());

        packet.revisions.clear();
        assert!(packet.validate().is_err());
        packet.revisions.push(revision(1));

        packet.text = "я".repeat(E1_PACKET_MAX_BYTES / 2 + 1);
        assert!(packet.text.len() > E1_PACKET_MAX_BYTES);
        assert!(packet.validate().is_err(), "oversized memo must be dropped, not truncated");

        let incomplete = E1RuleText {
            instruction: "Итог первым.".into(),
            condition: String::new(),
            exceptions: vec![],
        };
        assert!(incomplete.validate().is_err());
    }
}
