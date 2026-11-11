//! Neutral memory hand-off seam for the window prototype.
//!
//! This module does not retrieve or invent memory. It appends normalized,
//! window-owned turn/tool/outcome records under `<runtime>/handoff/` and offers
//! the two integration points the memory master needs:
//!
//! * `before_send`: called after the user accepts a prompt, before the prompt is
//!   written to the native CLI. An implementation may return a context prefix.
//! * `after_turn`: called once the native turn reaches a terminal outcome.
//!
//! The default `Spool` implementation records data and returns no prefix. The
//! window runs normally when the memory binary is absent.

use serde::Serialize;
use serde_json::Value;
#[cfg(test)] use std::fs::{self, OpenOptions};
#[cfg(test)] use std::io::Write;
#[cfg(test)] use std::path::{Path, PathBuf};

pub const SCHEMA: &str = "fractal.window.handoff.v1";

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

#[derive(Clone, Debug, Serialize)]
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
