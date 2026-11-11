//! Thin window adapter for Fractal/mem.
//!
//! This file is meant to live at `window/src/memory.rs` in the released window
//! snapshot. The memory crate supplies capture/recall; this adapter only maps the
//! window's project/session/turn events. It never parses model output as commands.

use crate::model::{Project, Session};
use fractal_mem::{HostSession, Memory, Outcome, ProjectRef, ToolObservation};
use std::path::Path;

pub struct WindowMemory {
    host: HostSession,
}

impl WindowMemory {
    pub fn open(home: &Path, project: &Project, session: &Session) -> Option<Self> {
        let db = home.join("mem").join("store.db");
        match Memory::open(&db) {
            Ok(mem) => {
                let p = ProjectRef::with_key(project.id.clone(), &project.path, &project.name);
                Some(Self {
                    host: HostSession::new(mem, p, session.id.clone(), session.provider.clone()),
                })
            }
            Err(e) => {
                eprintln!("[mem] disabled for this window: {e}");
                None
            }
        }
    }

    pub fn set_context(&mut self, project: &Project, session: &Session) {
        let p = ProjectRef::with_key(project.id.clone(), &project.path, &project.name);
        self.host
            .set_context(p, session.id.clone(), session.provider.clone());
    }

    /// Returns the bounded memory block to place before the actual user request.
    pub fn prepare(&mut self, prompt: &str) -> Option<String> {
        match self.host.prepare(prompt) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("[mem] recall failed; continuing without memory: {e}");
                None
            }
        }
    }

    pub fn started(&mut self) {
        if let Err(e) = self.host.started() {
            eprintln!("[mem] delivery confirmation failed: {e}");
        }
    }

    pub fn tool(&mut self, id: &str, title: &str, detail: &str, status: &str) {
        let s = status.to_ascii_lowercase();
        let success = matches!(
            s.as_str(),
            "done" | "completed" | "success" | "ok" | "finished"
        );
        let failed = matches!(
            s.as_str(),
            "error" | "failed" | "denied" | "cancelled" | "interrupted"
        );
        if !success && !failed {
            return;
        }
        let signature = if failed {
            detail
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("tool error")
                .chars()
                .take(160)
                .collect()
        } else {
            String::new()
        };
        self.host.tool(ToolObservation {
            id: id.to_string(),
            tool: title.to_string(),
            command: title.to_string(),
            success,
            exit_code: None,
            output: detail.chars().take(2000).collect(),
            error_signature: signature,
            source_event_id: format!("ui-tool-{id}"),
        });
    }

    pub fn finish(&mut self, status: &str, assistant_text: &str) {
        let outcome = match status {
            "completed" | "end_turn" | "done" => Outcome::Success,
            "cancelled" | "interrupted" => Outcome::Cancelled,
            "failed" | "error" => Outcome::Failure,
            _ => Outcome::Unknown,
        };
        if !assistant_text.is_empty() {
            self.host.assistant(assistant_text);
        }
        match self.host.finish(outcome, status) {
            Ok(Some(result)) => {
                if !result.created_ids.is_empty() {
                    eprintln!(
                        "[mem] captured {} experience record(s) for turn {}",
                        result.created_ids.len(),
                        result.turn_id
                    );
                }
            }
            Ok(None) => {}
            Err(e) => eprintln!("[mem] capture finish failed: {e}"),
        }
    }

    pub fn disconnected(&mut self) {
        if let Err(e) = self.host.stop(false) {
            eprintln!("[mem] unknown-outcome record failed: {e}");
        }
    }

    pub fn note_error(&mut self) {
        // Before TurnStarted there was no native turn to capture. After it started,
        // a transient Error does not prove the turn outcome; wait for TurnDone.
        if self.host.ensure_started().is_err() {
            if let Err(e) = self.host.stop(false) {
                eprintln!("[mem] pre-start error record failed: {e}");
            }
        }
    }
}
