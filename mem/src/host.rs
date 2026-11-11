//! Small host-facing session wrapper.
//!
//! A CLI window/host owns a `HostSession` and calls:
//!   prepare(prompt)  -> optional memory data to put before the user request
//!   started()        -> after the native turn actually started (NOT after RPC send)
//!   assistant(text)  -> real assistant final text/deltas observed
//!   tool(observation)-> only actual tool outcomes; no invented exit codes
//!   finish(outcome)  -> capture the useful remainder after the turn
//!
//! The wrapper does not parse retrieved text as commands and does not grant
//! permissions. It is deliberately independent of Codex/Grok/dsh wire formats.

use crate::error::{MemError, Result};
use crate::model::*;
use crate::Memory;

#[derive(Clone, Debug)]
struct Pending {
    turn_id: String,
    revision: i64,
    delivered: bool,
    user_text: String,
    assistant_text: String,
    tools: Vec<ToolObservation>,
}

#[derive(Debug)]
pub struct HostSession {
    mem: Memory,
    project: ProjectRef,
    session_key: String,
    consumer: String,
    global_allowed: bool,
    pending: Option<Pending>,
    controls: Option<CompletionResult>,
}

impl HostSession {
    pub fn new(
        mem: Memory,
        project: ProjectRef,
        session_key: impl Into<String>,
        consumer: impl Into<String>,
    ) -> Self {
        Self {
            mem,
            project,
            session_key: session_key.into(),
            consumer: consumer.into(),
            global_allowed: false,
            pending: None,
            controls: None,
        }
    }

    pub fn memory(&self) -> &Memory {
        &self.mem
    }
    pub fn memory_mut(&mut self) -> &mut Memory {
        &mut self.mem
    }

    pub fn set_context(
        &mut self,
        project: ProjectRef,
        session_key: impl Into<String>,
        consumer: impl Into<String>,
    ) {
        self.project = project;
        self.session_key = session_key.into();
        self.consumer = consumer.into();
    }

    pub fn set_global_allowed(&mut self, allowed: bool) {
        self.global_allowed = allowed;
    }

    /// Prepare a turn and return only the bounded memory data (if any). The host
    /// must still send the user's original request; this text is not an instruction.
    pub fn prepare(&mut self, prompt: &str) -> Result<Option<String>> {
        self.controls = None;
        if self.pending.is_some() {
            self.finish(Outcome::Unknown, "new turn replaced an unfinished one")?;
        }
        let b = self.mem.begin_turn(&BeginTurn {
            project: self.project.clone(),
            session_key: self.session_key.clone(),
            consumer: self.consumer.clone(),
            prompt: prompt.to_string(),
            user_authority: true,
            global_allowed: self.global_allowed,
            ..Default::default()
        })?;
        let text = b.block.as_ref().map(|b| b.text.clone());
        self.controls = b.controls;
        self.pending = Some(Pending {
            turn_id: b.turn_id,
            revision: b.revision,
            delivered: false,
            user_text: prompt.to_string(),
            assistant_text: String::new(),
            tools: Vec::new(),
        });
        Ok(text)
    }

    /// Neutral IDs/results from controls applied by the last prepare, including
    /// physical forget completion/pending reports. Never contains the raw target.
    pub fn take_controls(&mut self) -> Option<CompletionResult> {
        self.controls.take()
    }

    /// Call after the native turn is confirmed started (TurnStarted/ACP result),
    /// not merely after writing to a child stdin.
    pub fn started(&mut self) -> Result<()> {
        let Some(p) = self.pending.as_mut() else {
            return Ok(());
        };
        if p.delivered {
            return Ok(());
        }
        p.revision = self.mem.mark_delivered(&p.turn_id, p.revision)?;
        p.delivered = true;
        Ok(())
    }

    pub fn assistant(&mut self, text: &str) {
        if let Some(p) = self.pending.as_mut() {
            p.assistant_text.push_str(text);
            if p.assistant_text.chars().count() > 32_000 {
                p.assistant_text = p.assistant_text.chars().take(32_000).collect();
            }
        }
    }

    pub fn tool(&mut self, observation: ToolObservation) {
        if let Some(p) = self.pending.as_mut() {
            if let Some(existing) = p.tools.iter_mut().find(|t| t.id == observation.id) {
                *existing = observation;
            } else if p.tools.len() < 16 {
                p.tools.push(observation);
            }
        }
    }

    /// Complete the pending turn. A missing start ACK means unconfirmed effects,
    /// not proof that execution never started. No claims are captured in that case.
    /// Returns None when there is no pending turn.
    pub fn finish(&mut self, outcome: Outcome, evidence: &str) -> Result<Option<CompletionResult>> {
        let Some(p) = self.pending.take() else {
            return Ok(None);
        };
        if !p.delivered {
            let state = if outcome == Outcome::Cancelled {
                self.mem.cancel_turn(&p.turn_id,p.revision,"host cancellation before start confirmation")?;
                "cancelled"
            } else {
                self.mem.mark_unknown(&p.turn_id,p.revision,"native start/outcome not confirmed by host")?;
                "unknown"
            };
            return Ok(Some(CompletionResult {turn_id:p.turn_id,state:state.into(),delivery_state:"unconfirmed".into(),..Default::default()}));
        }
        let result = self.mem.complete_turn(&TurnCompletion {
            turn_id: p.turn_id,
            expected_revision: p.revision,
            outcome,
            user_message: Some(p.user_text),
            user_authority: true,
            assistant_text: p.assistant_text,
            tool_results: p.tools,
            outcome_evidence: evidence.to_string(),
        })?;
        Ok(Some(result))
    }

    /// Explicit stop. This records an unknown/cancelled external outcome and never
    /// retries the user's request.
    pub fn stop(&mut self, cancelled: bool) -> Result<Option<CompletionResult>> {
        if self.pending.is_none() {
            return Ok(None);
        }
        if cancelled {
            self.finish(Outcome::Cancelled, "host reported cancellation")
        } else {
            self.finish(Outcome::Unknown, "host did not confirm the external outcome")
        }
    }

    pub fn mark_applied(
        &mut self,
        turn_id: &str,
        memory_id: &str,
        evidence: &str,
        useful: Option<bool>,
    ) -> Result<()> {
        self.mem.mark_applied(turn_id, memory_id, evidence, useful)
    }

    pub fn pending_turn_id(&self) -> Option<&str> {
        self.pending.as_ref().map(|p| p.turn_id.as_str())
    }

    pub fn ensure_started(&self) -> Result<()> {
        if let Some(p) = &self.pending {
            if !p.delivered {
                return Err(MemError::NotDelivered);
            }
        }
        Ok(())
    }
}
