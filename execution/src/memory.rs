//! Default automatic memory consumer for the window-owned handoff.
//!
//! No transcript spool or extra model loop. Only host-confirmed delivery and
//! structured tool outcomes enter the core; display lifecycle labels do not
//! manufacture an exit code or a verified result.
//!
//! Wrapper `success` and `exit_code` stay what the provider put on the tool
//! event. Nested rc, isError, partial, and unknown are judged from that
//! observation inside fractal_mem; this module does not promote them. Procedure
//! application is recorded when `HostSession::finish` completes the turn, from
//! the delivered revision plus the actual remedy command. Assistant text, a
//! shared tool name, or the next unrelated exit 0 is not application evidence.

use crate::handoff::{MemoryHooks, NormalizedEvent, TurnContext, TurnOutcome};
use fractal_mem::{HostSession, Memory, Outcome, ProjectRef, ToolObservation};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub struct AutomaticMemory {
    db: PathBuf,
    host: Option<HostSession>,
    attempt: Option<String>,
    notices: Vec<String>,
    last_error: Option<String>,
}

impl AutomaticMemory {
    pub fn new(home: &Path) -> Self {
        Self {
            db: home.join("mem").join("store.db"),
            host: None,
            attempt: None,
            notices: Vec::new(),
            last_error: None,
        }
    }

    fn error(&mut self, phase: &str, error: impl std::fmt::Display) {
        let detail = format!("{phase}: {error}");
        eprintln!("[memory] {detail}");
        if self.last_error.as_deref() != Some(detail.as_str()) {
            self.notices.push("Память временно недоступна; обычная работа продолжается.".into());
        }
        self.last_error = Some(detail);
    }

    fn prepare_host(&mut self, ctx: &TurnContext) -> bool {
        let project = ProjectRef::with_key(&ctx.project_id, &ctx.project_path, &ctx.project_id);
        if self.host.is_none() {
            match Memory::open(&self.db) {
                Ok(mem) => {
                    self.host = Some(HostSession::new(mem, project.clone(), &ctx.session_id, &ctx.provider));
                }
                Err(error) => {
                    self.error("open", error);
                    return false;
                }
            }
        }
        if let Some(host) = self.host.as_mut() {
            host.set_context(project, &ctx.session_id, &ctx.provider);
            if !host.memory_mut().take_maintenance_notices().is_empty() {
                self.notices.push("Обслуживание памяти не завершено; обычная работа продолжается, требуется повторная проверка памяти.".into());
            }
        }
        true
    }

    fn same_attempt(&self, attempt: &str) -> bool {
        self.attempt.as_deref() == Some(attempt)
    }
}

impl MemoryHooks for AutomaticMemory {
    fn before_send(&mut self, ctx: &TurnContext) -> Option<String> {
        if !self.prepare_host(ctx) {
            return None;
        }
        // This seam receives the real user's request from the composer, never a
        // retrieved block or model/tool payload. Core pre-recall controls run here.
        let prepared = self.host.as_mut().unwrap().prepare_with_authority(&ctx.user_text, true);
        match prepared {
            Ok(block) => {
                self.attempt = Some(ctx.attempt_id.clone());
                self.last_error = None;
                let mut sections = Vec::new();
                if let Some(control) = self.host.as_mut().unwrap().take_controls() {
                    let changes = control.forgotten_ids.len()
                        + control.retracted_ids.len()
                        + control.corrected_ids.len()
                        + control.created_ids.len();
                    if changes > 0 {
                        self.notices.push(format!("Память обновлена: {changes}."));
                    }
                    if !control.skipped.is_empty() {
                        self.notices.push("Часть запроса к памяти не применена: цель не определена однозначно.".into());
                    }
                    if control.forget_reports.iter().any(|r| !r.engine_physical_commit || r.checkpoint_busy || !r.snapshots_pending.is_empty()) {
                        self.notices.push("Забытая запись закрыта для использования; очистка части сохранённых копий ещё не завершена.".into());
                    }
                    // A real host action receipt, with no raw target/body. This
                    // keeps the executor informed without impersonating one of
                    // its native tool calls or granting any extra authority.
                    sections.push(format!("[Fractal memory control result]\n{}\n[/Fractal memory control result]",
                        serde_json::json!({"created":control.created_ids,"corrected":control.corrected_ids,
                            "retracted":control.retracted_ids,"forgotten":control.forgotten_ids,
                            "skippedCount":control.skipped.len()})));
                }
                if let Some(text) = block { sections.push(text); }
                if sections.is_empty() { None } else { Some(format!("{}\n\n--- USER REQUEST ---", sections.join("\n\n"))) }
            }
            Err(error) => {
                self.attempt = None;
                self.error("prepare", error);
                None
            }
        }
    }

    fn normalized(&mut self, event: &NormalizedEvent) {
        if !self.same_attempt(&event.attempt_id) {
            return;
        }
        if event.kind == "turn_started" {
            if let Some(host) = self.host.as_mut() {
                if let Err(error) = host.started() {
                    self.error("delivery", error);
                }
            }
        }
        // No streamed tokens, thoughts, raw diagnostics or generic completed
        // lifecycle events are persisted as verified tool observations.
    }

    fn after_turn(&mut self, ctx: &TurnContext, outcome: &TurnOutcome) {
        if !self.same_attempt(&ctx.attempt_id) {
            return;
        }
        let Some(host) = self.host.as_mut() else {
            self.attempt = None;
            return;
        };
        for tool in &outcome.tool_calls {
            let Some(evidence) = &tool.evidence else { continue };
            host.tool(ToolObservation {
                id: tool.call_id.clone(),
                tool: tool.name.clone(),
                command: evidence.command.clone(),
                success: evidence.success,
                exit_code: evidence.exit_code,
                output: evidence.output.clone(),
                error_signature: String::new(),
                source_event_id: format!("{}/tool/{}", ctx.attempt_id, tool.call_id),
            });
        }
        host.assistant(&outcome.assistant_text);
        let state = if outcome.turn_id_source == "none" { Outcome::Unknown } else { match outcome.status.as_str() {
            "completed" | "done" | "end_turn" => Outcome::Success,
            "cancelled" | "interrupted" => Outcome::Cancelled,
            "failed" | "error" | "refused" => Outcome::Failure,
            _ => Outcome::Unknown,
        }};
        let fact = format!("native turn lifecycle: {}; task usefulness not inferred", outcome.status);
        let result = host.finish_with_authority(state, &fact, true);
        self.attempt = None;
        if let Err(error) = result {
            self.error("capture", error);
        }
    }

    fn connection(&mut self, _provider: &str, _native_session_id: Option<&str>, _caps: &Value) {}

    fn take_notices(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notices)
    }
}
