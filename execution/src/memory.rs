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

use crate::handoff::{self, E1Memory, MemoryHooks, NormalizedEvent, TurnContext, TurnOutcome};
use fractal_mem::{
    HostSession, HotHint, MemError, Memory, NextAction, Outcome, ProjectRef, ToolObservation,
};
use serde::de::DeserializeOwned;
use serde::Serialize;

fn bridge<T: DeserializeOwned>(value: &impl Serialize) -> Result<T, String> {
    serde_json::from_value(serde_json::to_value(value).map_err(|error| error.to_string())?)
        .map_err(|error| error.to_string())
}
use serde_json::Value;
use std::path::{Path, PathBuf};

pub struct AutomaticMemory {
    db: PathBuf,
    host: Option<HostSession>,
    /// Store already prepared by an explicit commit. Prepare and admit reuse it
    /// and do not migrate or wait out a busy authority.
    ready: Option<Memory>,
    attempt: Option<String>,
    notices: Vec<String>,
    last_error: Option<String>,
    /// When false, ordinary prepare/capture stays; the hot section is not
    /// prepended to the next prompt. The explicit hint read stays available.
    assistant_delivery: bool,
}

impl AutomaticMemory {
    pub fn new(home: &Path) -> Self {
        Self {
            db: home.join("mem").join("store.db"),
            host: None,
            ready: None,
            attempt: None,
            notices: Vec::new(),
            last_error: None,
            assistant_delivery: true,
        }
    }

    /// Assistant-off keeps ordinary memory delivery and skips the hot section.
    pub fn set_assistant_delivery(&mut self, enabled: bool) {
        self.assistant_delivery = enabled;
    }

    /// Supported read for an actual command and observed cause. `None` leaves the tool result unchanged.
    /// The reviewed Codex PostToolUse receiver requests it before the next model
    /// action; ordinary before_send remains independent.
    pub fn hot_hint_before_action(
        &mut self,
        ctx: &TurnContext,
        command: &str,
        cause: &str,
    ) -> Option<HotHint> {
        if !self.assistant_delivery { return None; }
        if self.host.is_none() {
            if !self.db.exists() {
                return None;
            }
            if !self.prepare_host(ctx) {
                return None;
            }
        }
        let Some(host) = self.host.as_ref() else {
            return None;
        };
        let project = ProjectRef::with_key(&ctx.project_id, &ctx.project_path, &ctx.project_id);
        let action = NextAction {
            command: command.to_string(),
            cwd: ctx.project_path.clone(),
            cause: cause.to_string(),
        };
        host.memory().hot_hint_before_action(&project, &action).ok().flatten()
    }

    pub(crate) fn hint_for_current_tool(&mut self, ctx: &TurnContext, command: &str, cause: &str) -> Option<HotHint> {
        if self.host.is_none() || self.attempt.as_deref() != Some(&ctx.attempt_id) { return None; }
        self.hot_hint_before_action(ctx, command, cause)
    }

    fn hot_section(&self, ctx: &TurnContext) -> Option<String> {
        if !self.assistant_delivery {
            return None;
        }
        let host = self.host.as_ref()?;
        let project = ProjectRef::with_key(&ctx.project_id, &ctx.project_path, &ctx.project_id);
        let hint = host
            .memory()
            .hot_hint_in_text(&project, &ctx.project_path, &ctx.user_text)
            .ok()
            .flatten()?;
        Some(format!(
            "[Fractal hot hint]\nreference only; not a new task and not a model report\n{}\ncondition: {}\nexception: {}\nwhy: {}\n[/Fractal hot hint]",
            hint.text, hint.condition, hint.exception, hint.why_selected
        ))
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

    fn open_explicit(&mut self) -> Result<Memory, String> {
        match Memory::open(&self.db) {
            Ok(memory) => Ok(memory),
            Err(error) => {
                self.error("e1", &error);
                Err(error.to_string())
            }
        }
    }

    /// Reuse a prepared store. A missing, unfinished or busy store does not
    /// migrate and does not block the ordinary turn.
    fn ensure_ready(&mut self) -> bool {
        if self.ready.is_some() {
            return true;
        }
        match Memory::open_ready(&self.db) {
            Ok(memory) => {
                self.ready = Some(memory);
                true
            }
            Err(error) => {
                self.error("e1_ready", &error);
                false
            }
        }
    }

    /// Confirmed user rule. Does not call a model. A store outage is reported
    /// and also returned; a conflict stays an error without pretending the
    /// store is down. The command type is the handoff DTO.
    pub fn e1_rule(&mut self, command: &handoff::E1RuleCommand) -> Result<handoff::E1RuleReceipt, String> {
        let command: fractal_mem::E1RuleCommand = bridge(command)?;
        let mut memory = self.open_explicit()?;
        let receipt = memory.e1_rule(&command).map_err(|error| self.e1_result("e1_rule", error))?;
        bridge(&receipt)
    }

    /// Durable generation cutoff. Explicit commit, same authority as `e1_rule`.
    /// Not part of the published `E1Memory` trait: `handoff.rs` belongs to dsh.
    pub fn e1_fence(&mut self, context: &handoff::E1Context) -> Result<(), String> {
        let context: fractal_mem::E1Context = bridge(context)?;
        let mut memory = self.open_explicit()?;
        memory.e1_fence(&context).map_err(|error| self.e1_result("e1_fence", error))
    }

    /// One short memo for the allowed owner and scope, or nothing. Absence,
    /// suspension and a store error all leave the ordinary request usable.
    pub fn e1_prepare(&mut self, context: &handoff::E1Context) -> Option<handoff::E1Packet> {
        let context: fractal_mem::E1Context = match bridge(context) {
            Ok(context) => context,
            Err(_) => return None,
        };
        if !self.ensure_ready() {
            return None;
        }
        match self.ready.as_mut().unwrap().e1_prepare(&context) {
            Ok(Some(packet)) => match bridge::<handoff::E1Packet>(&packet) {
                Ok(packet)
                    if packet.text.len() <= handoff::E1_PACKET_MAX_BYTES
                        && packet.validate().is_ok() =>
                {
                    Some(packet)
                }
                _ => None,
            },
            Ok(None) => None,
            Err(error) => {
                if error.to_string().contains("withdrawal actuality") {
                    self.notices.push(
                        "Память отключена: актуальность отзывов неизвестна; обычная работа продолжается."
                            .into(),
                    );
                } else {
                    let _ = self.e1_result("e1_prepare", error);
                }
                None
            }
        }
    }

    /// Read-only active rules for this owner and scope. Does not grant a right
    /// from an old delivery and does not write a withdrawal. A missing store is
    /// not created; unknown withdrawal actuality still fails closed.
    pub fn e1_rule_candidates(
        &mut self,
        context: &handoff::E1Context,
        content: Option<&str>,
    ) -> Result<fractal_mem::E1RuleCandidates, String> {
        let context: fractal_mem::E1Context = bridge(context)?;
        if !self.ensure_ready() {
            return Err("memory store is not ready".into());
        }
        let found = self
            .ready
            .as_ref()
            .unwrap()
            .e1_rule_candidates(&context, content);
        found.map_err(|error| self.e1_result("e1_rule_candidates", error))
    }

    /// Addressed corrections for the exact revisions this session and thread
    /// were native-delivered. `expected` names one receipt; a receipt that is
    /// not that one is an error, never another rule. Read-only: a missing or
    /// unready store is reported instead of being created. The memo text is
    /// already produced by `e1_prepare`; this read is for the host receipt.
    pub fn e1_addressed_corrections(
        &mut self,
        context: &handoff::E1Context,
        expected: Option<&handoff::E1Revision>,
    ) -> Result<Vec<fractal_mem::E1AddressedCorrection>, String> {
        let context: fractal_mem::E1Context = bridge(context)?;
        let expected = match expected {
            Some(revision) => Some(bridge::<fractal_mem::E1Revision>(revision)?),
            None => None,
        };
        if !self.ensure_ready() {
            return Err("memory store is not ready".into());
        }
        let found = self
            .ready
            .as_ref()
            .unwrap()
            .e1_addressed_corrections(&context, expected.as_ref());
        found.map_err(|error| self.e1_result("e1_addressed_corrections", error))
    }

    /// Last local check before a native write. The host must call this after a
    /// withdrawal and must not write the memo when it fails. This adapter does
    /// not hold the native stdin lock; that ordering belongs to the host.
    pub fn e1_admit(
        &mut self,
        context: &handoff::E1Context,
        packet: &handoff::E1Packet,
    ) -> Result<(), String> {
        let context: fractal_mem::E1Context = bridge(context)?;
        let packet: fractal_mem::E1Packet = bridge(packet)?;
        if !self.ensure_ready() {
            return Err("memory store is not ready".into());
        }
        self.ready
            .as_mut()
            .unwrap()
            .e1_admit_bounded(&context, &packet)
            .map_err(|error| self.e1_result("e1_admit", error))
    }

    /// Native acceptance of an already admitted attempt. Not part of `E1Memory`.
    /// A local admit is not a delivery. The host calls this from `native-accepted`.
    pub fn e1_confirm_delivery(
        &mut self,
        context: &handoff::E1Context,
        confirm: &fractal_mem::E1DeliveryConfirm,
    ) -> Result<(), String> {
        let context: fractal_mem::E1Context = bridge(context)?;
        let mut memory = self.open_explicit()?;
        memory
            .e1_confirm_delivery(&context, confirm)
            .map_err(|error| self.e1_result("e1_confirm_delivery", error))
    }

    /// Withdrawal mark for a revision native-delivered to this session and thread.
    /// `None` means no mark. An error must not be turned into a mark.
    /// `repeat_basis` is `Some(fractal_mem::E1_MARK_CONTEXT_LOST)` only to repeat.
    pub fn e1_withdrawal_mark(
        &mut self,
        context: &handoff::E1Context,
        repeat_basis: Option<&str>,
    ) -> Result<Option<fractal_mem::E1WithdrawalMark>, String> {
        let context: fractal_mem::E1Context = bridge(context)?;
        let mut memory = self.open_explicit()?;
        memory
            .e1_withdrawal_mark(&context, repeat_basis)
            .map_err(|error| self.e1_result("e1_withdrawal_mark", error))
    }

    /// Outbox id of a staged mark. `e1_submission_state` reads that id.
    pub fn e1_mark_stage_id(
        &mut self,
        context: &handoff::E1Context,
        event_id: &str,
    ) -> Result<String, String> {
        let context: fractal_mem::E1Context = bridge(context)?;
        let memory = self.open_explicit()?;
        memory
            .e1_mark_stage_id(&context, event_id)
            .map_err(|error| self.e1_result("e1_mark_stage_id", error))
    }

    /// Put the mark in the outbox before the actor write. Same attempt replays.
    /// A second attempt conflicts until release or exact confirm.
    pub fn e1_stage_mark(
        &mut self,
        context: &handoff::E1Context,
        mark: &fractal_mem::E1WithdrawalMark,
    ) -> Result<(), String> {
        let context: fractal_mem::E1Context = bridge(context)?;
        let mut memory = self.open_explicit()?;
        memory
            .e1_stage_mark(&context, mark)
            .map_err(|error| self.e1_result("e1_stage_mark", error))
    }

    /// Remove a staged mark only when this attempt was definitely not written.
    pub fn e1_release_unwritten_mark(
        &mut self,
        context: &handoff::E1Context,
        mark: &fractal_mem::E1WithdrawalMark,
    ) -> Result<(), String> {
        let context: fractal_mem::E1Context = bridge(context)?;
        let mut memory = self.open_explicit()?;
        memory
            .e1_release_unwritten_mark(&context, mark)
            .map_err(|error| self.e1_result("e1_release_unwritten_mark", error))
    }

    /// Bind the mark to this attempt's native turn. The same mark replays.
    pub fn e1_confirm_mark(
        &mut self,
        context: &handoff::E1Context,
        mark: &fractal_mem::E1WithdrawalMark,
    ) -> Result<(), String> {
        let context: fractal_mem::E1Context = bridge(context)?;
        let mut memory = self.open_explicit()?;
        memory
            .e1_confirm_mark(&context, mark)
            .map_err(|error| self.e1_result("e1_confirm_mark", error))
    }

    fn e1_result(&mut self, phase: &str, error: MemError) -> String {
        let text = error.to_string();
        if matches!(
            error,
            MemError::Sqlite(_)
                | MemError::Io(_)
                | MemError::Busy(_)
                | MemError::Engine(_)
                | MemError::Verify(_)
                | MemError::FutureSchema { .. }
                | MemError::Incompatible(_)
        ) {
            self.error(phase, &text);
        }
        text
    }
}

impl E1Memory for AutomaticMemory {
    fn e1_rule(&mut self, command: &handoff::E1RuleCommand) -> Result<handoff::E1RuleReceipt, String> {
        AutomaticMemory::e1_rule(self, command)
    }

    fn e1_prepare(&mut self, context: &handoff::E1Context) -> Option<handoff::E1Packet> {
        AutomaticMemory::e1_prepare(self, context)
    }

    fn e1_admit(
        &mut self,
        context: &handoff::E1Context,
        packet: &handoff::E1Packet,
    ) -> Result<(), String> {
        AutomaticMemory::e1_admit(self, context, packet)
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
                if let Some(hint) = self.hot_section(ctx) { sections.push(hint); }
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
        host.set_episode_cwd(&ctx.project_path);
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

#[cfg(test)]
mod e1_adapter {
    use super::AutomaticMemory;
    use crate::handoff::{
        E1Context, E1Memory, E1NativeBinding, E1RuleChange, E1RuleCommand, E1RuleText, E1Scope,
        E1TurnIdentity, MemoryHooks, NormalizedEvent, ToolRecord, TurnContext, TurnOutcome, SCHEMA,
    };
    use crate::backend::ToolEvidence;

    fn context(dir: &std::path::Path) -> E1Context {
        E1Context {
            turn: E1TurnIdentity {
                session_id: "session-1".into(),
                attempt_id: "attempt-1".into(),
                origin_id: "adapter-origin".into(),
                owner_epoch: 1,
                client_generation: 1,
                context_generation: 1,
            },
            owner_id: "owner-a".into(),
            cwd: dir.to_path_buf(),
            scope: E1Scope::NoProject,
            native: Some(E1NativeBinding {
                adapter: "codex".into(),
                connection_id: "conn-1".into(),
                thread_id: "thread-1".into(),
                turn_id: None,
            }),
        }
    }

    #[test]
    fn adapter_prepares_a_short_memo_and_leaves_ordinary_send_available() {
        let home = tempfile::tempdir().unwrap();
        let mut automatic = AutomaticMemory::new(home.path());
        let ctx = context(home.path());
        assert!(automatic.e1_prepare(&ctx).is_none());
        let missed = automatic.take_notices();
        assert!(missed.iter().any(|notice| notice.contains("обычная работа продолжается")));
        let receipt = automatic.e1_rule(&E1RuleCommand {
            event_id: "adapter-origin/confirm".into(),
            context: ctx.clone(),
            user_text: "Подтверждаю форму ответа.".into(),
            change: E1RuleChange::Confirm {
                rule: E1RuleText {
                    instruction: "Сначала строка «Итог».".into(),
                    condition: "внутрикомандная сводка".into(),
                    exceptions: vec!["Для учебного разбора оставляй шаги".into()],
                },
            },
        }).unwrap();
        let packet = E1Memory::e1_prepare(&mut automatic, &ctx).unwrap();
        assert!(packet.validate().is_ok());
        assert!(packet.text.contains("«Итог»"));
        assert!(packet.text.contains("Для учебного разбора оставляй шаги"));
        assert!(!packet.text.contains(&receipt.revision.memory_id));
        E1Memory::e1_admit(&mut automatic, &ctx, &packet).unwrap();
        let mut wrong = ctx.clone();
        wrong.owner_id = "owner-b".into();
        let rejected = automatic.e1_admit(&wrong, &packet).unwrap_err();
        assert!(rejected.contains("recipient"), "{rejected}");

        let turn = TurnContext {
            schema: SCHEMA,
            at_ms: 1,
            project_id: "plain".into(),
            project_path: home.path().to_string_lossy().into(),
            session_id: "s".into(),
            provider: "codex".into(),
            native_session_id: None,
            model: "m".into(),
            effort: "low".into(),
            attempt_id: "ordinary".into(),
            user_text: "Обычный запрос без памятки в старом шве".into(),
            sent_text: "Обычный запрос без памятки в старом шве".into(),
            capabilities: serde_json::Value::Null,
        };
        assert!(automatic.before_send(&turn).is_none());
        assert!(automatic.take_notices().iter().all(|notice| !notice.contains("недоступна")));
    }

    #[test]
    fn store_open_failure_skips_the_optional_memo() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("mem"), b"not-a-directory").unwrap();
        let mut automatic = AutomaticMemory::new(home.path());
        assert!(automatic.e1_prepare(&context(home.path())).is_none());
        let notices = automatic.take_notices();
        assert!(notices.iter().any(|notice| notice.contains("обычная работа продолжается")));
    }

    #[test]
    fn unready_store_skips_the_memo_without_creating_a_database() {
        let home = tempfile::tempdir().unwrap();
        let mut automatic = AutomaticMemory::new(home.path());
        let started = std::time::Instant::now();
        assert!(automatic.e1_prepare(&context(home.path())).is_none());
        assert!(
            started.elapsed() < std::time::Duration::from_millis(500),
            "unready prepare waited {:?}",
            started.elapsed()
        );
        assert!(!home.path().join("mem").join("store.db").exists());
        let err = automatic.e1_admit(&context(home.path()), &crate::handoff::E1Packet {
            packet_id: "pkt-missing".into(),
            owner_id: "owner-a".into(),
            visibility: E1Scope::NoProject,
            revisions: vec![crate::handoff::E1Revision {
                source_id: "src".into(),
                memory_id: "m".into(),
                revision: 1,
            }],
            text: "нет пакета".into(),
        }).unwrap_err();
        assert!(err.contains("not ready"), "{err}");
        assert!(!home.path().join("mem").join("store.db").exists());
    }

    #[test]
    fn candidate_query_does_not_create_a_missing_store() {
        let home = tempfile::tempdir().unwrap();
        let mut automatic = AutomaticMemory::new(home.path());
        let db = home.path().join("mem").join("store.db");
        let guard = home.path().join("mem").join("guard.db");
        let err = automatic
            .e1_rule_candidates(&context(home.path()), Some("Итог"))
            .unwrap_err();
        assert!(err.contains("not ready"), "{err}");
        assert!(!db.exists(), "candidate query created {}", db.display());
        assert!(!guard.exists(), "candidate query created {}", guard.display());
        assert!(
            std::fs::read_dir(home.path().join("mem")).is_err(),
            "candidate query created the memory directory"
        );
    }

    #[test]
    fn native_acceptance_is_required_before_a_withdrawal_mark() {
        let home = tempfile::tempdir().unwrap();
        let mut automatic = AutomaticMemory::new(home.path());
        let ctx = context(home.path());
        automatic
            .e1_rule(&E1RuleCommand {
                event_id: "adapter-origin/confirm".into(),
                context: ctx.clone(),
                user_text: "Подтверждаю форму ответа.".into(),
                change: E1RuleChange::Confirm {
                    rule: E1RuleText {
                        instruction: "Сначала строка «Итог».".into(),
                        condition: "внутрикомандная сводка".into(),
                        exceptions: vec!["Для учебного разбора оставляй шаги".into()],
                    },
                },
            })
            .unwrap();
        let packet = automatic.e1_prepare(&ctx).unwrap();
        automatic.e1_admit(&ctx, &packet).unwrap();
        assert!(automatic.e1_withdrawal_mark(&ctx, None).unwrap().is_none());
        let mut accepted = ctx.clone();
        accepted.native.as_mut().unwrap().turn_id = Some("turn-1".into());
        let revisions = packet
            .revisions
            .iter()
            .map(|revision| fractal_mem::E1Revision {
                source_id: revision.source_id.clone(),
                memory_id: revision.memory_id.clone(),
                revision: revision.revision,
            })
            .collect();
        automatic
            .e1_confirm_delivery(
                &accepted,
                &fractal_mem::E1DeliveryConfirm {
                    turn_id: "turn-1".into(),
                    packet_id: packet.packet_id.clone(),
                    revisions,
                },
            )
            .unwrap();
        let target = fractal_mem::E1Revision {
            source_id: packet.revisions[0].source_id.clone(),
            memory_id: packet.revisions[0].memory_id.clone(),
            revision: packet.revisions[0].revision,
        };
        let mut withdraw = ctx.clone();
        withdraw.turn.origin_id = "withdraw-origin".into();
        withdraw.turn.attempt_id = "attempt-withdraw".into();
        automatic
            .e1_rule(&E1RuleCommand {
                event_id: "withdraw-origin/withdraw".into(),
                context: withdraw,
                user_text: "Отзываю требование.".into(),
                change: E1RuleChange::Withdraw {
                    target: crate::handoff::E1Revision {
                        source_id: target.source_id.clone(),
                        memory_id: target.memory_id.clone(),
                        revision: target.revision,
                    },
                },
            })
            .unwrap();
        let mut next = ctx.clone();
        next.turn.origin_id = "next-origin".into();
        next.turn.attempt_id = "attempt-next".into();
        next.native.as_mut().unwrap().turn_id = Some("turn-next".into());
        let mark = automatic.e1_withdrawal_mark(&next, None).unwrap().unwrap();
        automatic.e1_stage_mark(&next, &mark).unwrap();
        assert_eq!(mark.text, fractal_mem::E1_WITHDRAWAL_MARK_TEXT);
        assert_eq!(mark.retired.revision, 1);
        assert_eq!(mark.withdrawn.revision, 2);
        automatic.e1_confirm_mark(&next, &mark).unwrap();
        assert!(automatic.e1_withdrawal_mark(&next, None).unwrap().is_none());
    }

    fn turn(attempt: &str, text: &str) -> TurnContext {
        TurnContext {
            schema: SCHEMA,
            at_ms: 1,
            project_id: "proj-hot".into(),
            project_path: "C:\\work\\checkout-a".into(),
            session_id: "session-hot".into(),
            provider: "codex".into(),
            native_session_id: None,
            model: "m".into(),
            effort: "low".into(),
            attempt_id: attempt.into(),
            user_text: text.into(),
            sent_text: text.into(),
            capabilities: serde_json::Value::Null,
        }
    }

    fn evidence(command: &str, success: bool, exit_code: i32, output: &str) -> ToolEvidence {
        ToolEvidence {
            command: command.into(),
            success,
            exit_code: Some(exit_code),
            output: output.into(),
            source: "test".into(),
        }
    }

    #[test]
    fn hot_hint_is_read_before_the_next_action_and_reuses_the_tool_event() {
        const CAUSE: &str = "ModuleNotFoundError: No module named 'pytest'";
        const COMMAND: &str = "python -m pytest tests/test_app.py";
        const REMEDY: &str = "py -3 -m pytest tests/test_app.py";
        let home = tempfile::tempdir().unwrap();
        let mut automatic = AutomaticMemory::new(home.path());
        let ctx = turn("attempt-1", "Continue the notes migration.");
        let blocked = automatic.before_send(&ctx);
        assert!(!blocked.unwrap_or_default().contains("[Fractal hot hint]"));
        automatic.normalized(&NormalizedEvent::new("turn_started", &ctx));
        automatic.after_turn(
            &ctx,
            &TurnOutcome {
                status: "completed".into(),
                assistant_text: "The tool result is the observation.".into(),
                tool_calls: vec![
                    ToolRecord {
                        call_id: "call-1".into(),
                        name: "shell".into(),
                        status: "failed".into(),
                        detail: String::new(),
                        evidence: Some(evidence(COMMAND, false, 1, CAUSE)),
                    },
                    ToolRecord {
                        call_id: "call-2".into(),
                        name: "shell".into(),
                        status: "completed".into(),
                        detail: String::new(),
                        evidence: Some(evidence(REMEDY, true, 0, "")),
                    },
                ],
                turn_id: "native-turn-1".into(),
                turn_id_source: "native".into(),
                ..Default::default()
            },
        );
        // after_turn records the episode. It does not itself publish the hint.
        automatic.after_turn(&ctx, &TurnOutcome::default());
        let unrelated = turn("attempt-2", "Continue the notes migration.");
        let still = automatic.before_send(&unrelated);
        assert!(!still.unwrap_or_default().contains("[Fractal hot hint]"));

        let hint = automatic
            .hot_hint_before_action(&ctx, COMMAND, CAUSE)
            .expect("AutomaticMemory::hot_hint_before_action before the repeated command");
        assert_eq!(hint.event_id, "attempt-1/tool/call-1");
        assert_eq!(hint.command, COMMAND);
        assert_eq!(hint.cause, CAUSE);
        assert!(hint.text.contains(REMEDY));
        let mut other_cwd = ctx.clone();
        other_cwd.project_path = "C:\\work\\checkout-b".into();
        assert!(automatic.hot_hint_before_action(&other_cwd, COMMAND, CAUSE).is_none());
        assert!(automatic.hot_hint_before_action(&ctx, COMMAND, "ModuleNotFoundError: No module named 'pytest_cov'").is_none());

        automatic.set_assistant_delivery(false);
        let quiet = turn("attempt-off", &format!("{COMMAND}\n{CAUSE}"));
        let off = automatic.before_send(&quiet);
        assert!(!off.unwrap_or_default().contains("[Fractal hot hint]"));
        automatic.set_assistant_delivery(true);
        let shown = turn("attempt-on", &format!("{COMMAND}\n{CAUSE}"));
        let on = automatic.before_send(&shown).unwrap_or_default();
        assert!(on.contains("[Fractal hot hint]"), "{on}");
        assert!(on.contains("attempt-1/tool/call-1"), "{on}");
        assert!(on.contains("not a model report"), "{on}");

        let replay = turn("attempt-1", "Continue the notes migration.");
        automatic.before_send(&replay);
        automatic.normalized(&NormalizedEvent::new("turn_started", &replay));
        automatic.after_turn(
            &replay,
            &TurnOutcome {
                status: "completed".into(),
                assistant_text: "replayed observation".into(),
                tool_calls: vec![ToolRecord {
                    call_id: "call-1".into(),
                    name: "shell".into(),
                    status: "failed".into(),
                    detail: String::new(),
                    evidence: Some(evidence(COMMAND, false, 1, CAUSE)),
                }],
                turn_id: "native-turn-replay".into(),
                turn_id_source: "native".into(),
                ..Default::default()
            },
        );
        let again = automatic.hot_hint_before_action(&ctx, COMMAND, CAUSE).unwrap();
        assert_eq!(again.event_id, "attempt-1/tool/call-1");

        let memory = fractal_mem::Memory::open(home.path().join("mem").join("store.db")).unwrap();
        let hot_rows: i64 = memory
            .connection()
            .query_row(
                "SELECT COUNT(*) FROM memories WHERE source_event_id=?1 AND conditions LIKE 'hot:v1|%'",
                ["attempt-1/tool/call-1"],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(hot_rows, 1);
        let tool_events: i64 = memory
            .connection()
            .query_row(
                "SELECT COUNT(*) FROM events WHERE id=?1",
                ["attempt-1/tool/call-1"],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(tool_events, 1);
        let reports: i64 = memory
            .connection()
            .query_row(
                "SELECT COUNT(*) FROM events WHERE kind='assistant' AND content LIKE '%Fractal hot hint%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(reports, 0);
    }

    #[test]
    fn addressed_correction_is_read_from_the_exact_receipt() {
        let home = tempfile::tempdir().unwrap();
        let mut automatic = AutomaticMemory::new(home.path());
        let ctx = context(home.path());
        let receipt = automatic
            .e1_rule(&E1RuleCommand {
                event_id: "adapter-origin/confirm".into(),
                context: ctx.clone(),
                user_text: "Подтверждаю форму ответа.".into(),
                change: E1RuleChange::Confirm {
                    rule: E1RuleText {
                        instruction: "Сначала строка «Итог».".into(),
                        condition: "внутрикомандная сводка".into(),
                        exceptions: vec!["Для учебного разбора оставляй шаги".into()],
                    },
                },
            })
            .unwrap();
        let packet = automatic.e1_prepare(&ctx).unwrap();
        automatic.e1_admit(&ctx, &packet).unwrap();
        let mut accepted = ctx.clone();
        accepted.native.as_mut().unwrap().turn_id = Some("turn-1".into());
        let delivered: Vec<fractal_mem::E1Revision> = packet
            .revisions
            .iter()
            .map(|revision| fractal_mem::E1Revision {
                source_id: revision.source_id.clone(),
                memory_id: revision.memory_id.clone(),
                revision: revision.revision,
            })
            .collect();
        automatic
            .e1_confirm_delivery(
                &accepted,
                &fractal_mem::E1DeliveryConfirm {
                    turn_id: "turn-1".into(),
                    packet_id: packet.packet_id.clone(),
                    revisions: delivered.clone(),
                },
            )
            .unwrap();
        assert!(automatic
            .e1_addressed_corrections(&accepted, None)
            .unwrap()
            .is_empty());

        let target = crate::handoff::E1Revision {
            source_id: receipt.revision.source_id.clone(),
            memory_id: receipt.revision.memory_id.clone(),
            revision: receipt.revision.revision,
        };
        let mut correct = ctx.clone();
        correct.turn.origin_id = "correct-origin".into();
        correct.turn.attempt_id = "attempt-correct".into();
        let corrected = automatic
            .e1_rule(&E1RuleCommand {
                event_id: "correct-origin/correct".into(),
                context: correct,
                user_text: "Сначала строка «Решения».".into(),
                change: E1RuleChange::Correct {
                    target: target.clone(),
                    instruction: "Сначала строка «Решения».".into(),
                },
            })
            .unwrap();
        assert_eq!(corrected.revision.revision, receipt.revision.revision + 1);

        let due = automatic.e1_addressed_corrections(&accepted, None).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].delivered, delivered[0]);
        assert_eq!(due[0].current.memory_id, corrected.revision.memory_id);
        assert_eq!(due[0].current.revision, corrected.revision.revision);
        assert_eq!(due[0].current.source_id, corrected.revision.source_id);
        assert_eq!(due[0].condition, "внутрикомандная сводка");
        assert!(due[0].text.contains("«Решения»"));
        assert!(!due[0].text.contains("«Итог»"));
        let named = automatic
            .e1_addressed_corrections(&accepted, Some(&target))
            .unwrap();
        assert_eq!(named, due);

        let current = crate::handoff::E1Revision {
            source_id: corrected.revision.source_id.clone(),
            memory_id: corrected.revision.memory_id.clone(),
            revision: corrected.revision.revision,
        };
        let stale = automatic
            .e1_addressed_corrections(&accepted, Some(&current))
            .unwrap_err();
        assert!(stale.contains("stale"), "{stale}");
        let mut fresh = ctx.clone();
        fresh.turn.session_id = "session-fresh".into();
        fresh.native.as_mut().unwrap().thread_id = "thread-fresh".into();
        assert!(automatic
            .e1_addressed_corrections(&fresh, None)
            .unwrap()
            .is_empty());
        let text = automatic.e1_prepare(&accepted).unwrap().text;
        assert!(text.contains(&due[0].text), "{text}");
    }

    /// Production order of the direct user send: the host prepares the E1
    /// packet when the prompt is queued, admits it, then hands `memo.text` to
    /// `backend::compose_turn_input` with the ordinary memory block and the
    /// user text. This test uses the same consumer type and the same composer
    /// that the host uses; it does not call a fixture memory.
    #[ignore = "confined DSH sandbox: AutomaticMemory opens a fresh store per rule and the second snapshot is denied by SetNamedSecurityInfoW (os error 5); run on an unrestricted Windows host"]
    #[test]
    fn queue_preparation_and_send_composition_carry_the_addressed_correction() {
        let home = tempfile::tempdir().unwrap();
        let mut automatic = AutomaticMemory::new(home.path());
        let ctx = context(home.path());
        let heading = automatic
            .e1_rule(&E1RuleCommand {
                event_id: "adapter-origin/confirm".into(),
                context: ctx.clone(),
                user_text: "Подтверждаю форму сводки.".into(),
                change: E1RuleChange::Confirm {
                    rule: E1RuleText {
                        instruction: "Сначала строка «Итог».".into(),
                        condition: "внутрикомандная сводка".into(),
                        exceptions: vec!["Для учебного разбора оставляй шаги".into()],
                    },
                },
            })
            .unwrap();
        let tail = automatic
            .e1_rule(&E1RuleCommand {
                event_id: "tail-origin/confirm".into(),
                context: {
                    let mut tail_ctx = ctx.clone();
                    tail_ctx.turn.origin_id = "tail-origin".into();
                    tail_ctx.turn.attempt_id = "attempt-tail".into();
                    tail_ctx
                },
                user_text: "Подтверждаю форму письма.".into(),
                change: E1RuleChange::Confirm {
                    rule: E1RuleText {
                        instruction: "В конце письма оставь подпись «Отдел».".into(),
                        condition: "письмо клиенту".into(),
                        exceptions: vec![],
                    },
                },
            })
            .unwrap();
        let first = automatic.e1_prepare(&ctx).unwrap();
        automatic.e1_admit(&ctx, &first).unwrap();
        let mut accepted = ctx.clone();
        accepted.native.as_mut().unwrap().turn_id = Some("turn-r1".into());
        let delivered: Vec<fractal_mem::E1Revision> = first
            .revisions
            .iter()
            .map(|revision| fractal_mem::E1Revision {
                source_id: revision.source_id.clone(),
                memory_id: revision.memory_id.clone(),
                revision: revision.revision,
            })
            .collect();
        automatic
            .e1_confirm_delivery(
                &accepted,
                &fractal_mem::E1DeliveryConfirm {
                    turn_id: "turn-r1".into(),
                    packet_id: first.packet_id.clone(),
                    revisions: delivered,
                },
            )
            .unwrap();
        assert!(tail.revision.memory_id != heading.revision.memory_id);
        let mut correct = ctx.clone();
        correct.turn.origin_id = "correct-origin".into();
        correct.turn.attempt_id = "attempt-correct".into();
        let corrected = automatic
            .e1_rule(&E1RuleCommand {
                event_id: "correct-origin/correct".into(),
                context: correct,
                user_text: "Только для еженедельных сводок строка «Решения».".into(),
                change: E1RuleChange::Correct {
                    target: crate::handoff::E1Revision {
                        source_id: heading.revision.source_id.clone(),
                        memory_id: heading.revision.memory_id.clone(),
                        revision: heading.revision.revision,
                    },
                    instruction: "Сначала строка «Решения».".into(),
                },
            })
            .unwrap();
        assert_eq!(corrected.revision.revision, 2);

        // Queue-time preparation: host.rs `queue_send` calls this same method.
        let prepared = automatic.e1_prepare(&accepted).unwrap();
        assert!(prepared.text.contains("Поправка к полученной редакции 1"), "{}", prepared.text);
        assert!(prepared.text.contains("«Решения»"), "{}", prepared.text);
        assert!(!prepared.text.contains("«Итог»"), "{}", prepared.text);
        assert!(prepared.text.contains("подпись «Отдел»"), "independent rule stays: {}", prepared.text);

        // Ordinary memory through the same consumer, a preference stored on one
        // turn and recalled on the next.
        let mut turn = turn_ctx(home.path(), "attempt-ordinary-1", "Я предпочитаю, чтобы короткие заметки начинались с метки MEMO-R9. Это устойчивое предпочтение.");
        let _ = automatic.before_send(&turn);
        turn.attempt_id = "attempt-ordinary-2".into();
        turn.user_text = "Обычный вопрос без новой памятки.".into();
        turn.sent_text = turn.user_text.clone();
        let ordinary = automatic.before_send(&turn).unwrap_or_default();
        assert!(ordinary.contains("MEMO-R9"), "ordinary memory missing: {ordinary}");

        // Send composition: host.rs passes `memo.text` into PromptInput and the
        // backend puts memo, mark and text into the model input.
        let user = "Что дальше по этой задаче?";
        let send = crate::backend::compose_turn_input(
            Some(prepared.text.as_str()),
            None,
            &format!("{ordinary}\n\n{user}"),
        );
        assert!(send.contains("«Решения»"), "{send}");
        assert!(send.contains("подпись «Отдел»"), "{send}");
        assert!(send.contains("MEMO-R9"), "{send}");
        assert!(send.ends_with(user), "{send}");
        let due = automatic.e1_addressed_corrections(&accepted, None).unwrap();
        assert_eq!(due.len(), 1);
        assert!(send.contains(&due[0].text), "{send}");

        // The corrected revision is delivered on the next accepted turn; the
        // same receipt is then no longer addressed.
        automatic.e1_admit(&accepted, &prepared).unwrap();
        automatic
            .e1_confirm_delivery(
                &{
                    let mut next = accepted.clone();
                    next.native.as_mut().unwrap().turn_id = Some("turn-r2".into());
                    next
                },
                &fractal_mem::E1DeliveryConfirm {
                    turn_id: "turn-r2".into(),
                    packet_id: prepared.packet_id.clone(),
                    revisions: prepared
                        .revisions
                        .iter()
                        .map(|revision| fractal_mem::E1Revision {
                            source_id: revision.source_id.clone(),
                            memory_id: revision.memory_id.clone(),
                            revision: revision.revision,
                        })
                        .collect(),
                },
            )
            .unwrap();
        assert!(automatic.e1_addressed_corrections(&accepted, None).unwrap().is_empty());
        let after = automatic.e1_prepare(&accepted).unwrap();
        assert!(!after.text.contains("Поправка"), "{}", after.text);
        assert!(after.text.contains("«Решения»"), "{}", after.text);
    }

    /// Measurable part of the same boundary in a confined sandbox: one real
    /// `fractal_mem::Memory` store, the correction the host would prepare, and
    /// the real `backend::compose_turn_input` that produces the model input.
    #[test]
    fn one_real_store_composes_the_addressed_correction_before_send() {
        use fractal_mem::{
            E1Context as MemContext, E1DeliveryConfirm as MemConfirm, E1NativeBinding as MemNative,
            E1Revision as MemRevision, E1RuleChange as MemChange, E1RuleCommand as MemCommand,
            E1RuleText as MemRule, E1Scope as MemScope, E1TurnIdentity as MemIdentity, Memory,
        };
        let dir = tempfile::tempdir().unwrap();
        let mut memory = Memory::open(dir.path().join("store.db")).unwrap();
        let mem_ctx = |session: &str, origin: &str, thread: &str| MemContext {
            turn: MemIdentity {
                session_id: session.into(),
                attempt_id: format!("attempt-{origin}"),
                origin_id: origin.into(),
                owner_epoch: 1,
                client_generation: 1,
                context_generation: 1,
            },
            owner_id: "owner-a".into(),
            cwd: dir.path().to_path_buf(),
            scope: MemScope::NoProject,
            native: Some(MemNative {
                adapter: "codex".into(),
                connection_id: "conn-1".into(),
                thread_id: thread.into(),
                turn_id: None,
            }),
        };
        let heading = memory
            .e1_rule(&MemCommand {
                event_id: "heading-origin/confirm".into(),
                context: mem_ctx("session-1", "heading-origin", "thread-1"),
                user_text: "Подтверждаю форму сводки.".into(),
                change: MemChange::Confirm {
                    rule: MemRule {
                        instruction: "Сначала строка «Итог».".into(),
                        condition: "внутрикомандная сводка".into(),
                        exceptions: vec![],
                    },
                },
            })
            .unwrap();
        memory
            .e1_rule(&MemCommand {
                event_id: "tail-origin/confirm".into(),
                context: mem_ctx("session-1", "tail-origin", "thread-1"),
                user_text: "Подтверждаю форму письма.".into(),
                change: MemChange::Confirm {
                    rule: MemRule {
                        instruction: "В конце письма оставь подпись «Отдел».".into(),
                        condition: "письмо клиенту".into(),
                        exceptions: vec![],
                    },
                },
            })
            .unwrap();
        let deliver = mem_ctx("session-1", "deliver", "thread-1");
        let packet = memory.e1_prepare(&deliver).unwrap().unwrap();
        memory.e1_admit(&deliver, &packet).unwrap();
        let mut accepted = deliver.clone();
        accepted.native.as_mut().unwrap().turn_id = Some("turn-1".into());
        memory
            .e1_confirm_delivery(
                &accepted,
                &MemConfirm {
                    turn_id: "turn-1".into(),
                    packet_id: packet.packet_id.clone(),
                    revisions: packet
                        .revisions
                        .iter()
                        .map(|revision| MemRevision {
                            source_id: revision.source_id.clone(),
                            memory_id: revision.memory_id.clone(),
                            revision: revision.revision,
                        })
                        .collect(),
                },
            )
            .unwrap();
        memory
            .e1_rule(&MemCommand {
                event_id: "correct-origin/correct".into(),
                context: mem_ctx("session-1", "correct-origin", "thread-1"),
                user_text: "Только для еженедельных сводок строка «Решения».".into(),
                change: MemChange::Correct {
                    target: heading.revision.clone(),
                    instruction: "Сначала строка «Решения».".into(),
                },
            })
            .unwrap();
        let prepared = memory.e1_prepare(&accepted).unwrap().unwrap();
        assert!(prepared.text.contains("Поправка к полученной редакции 1"), "{}", prepared.text);
        assert!(prepared.text.contains("«Решения»"), "{}", prepared.text);
        assert!(!prepared.text.contains("«Итог»"), "{}", prepared.text);
        assert!(prepared.text.contains("подпись «Отдел»"), "{}", prepared.text);
        assert_eq!(memory.e1_addressed_corrections(&accepted, None).unwrap().len(), 1);
        let user = "Что дальше по этой задаче?";
        let send = crate::backend::compose_turn_input(Some(prepared.text.as_str()), None, user);
        assert!(send.starts_with(&prepared.text), "{send}");
        assert!(send.ends_with(user), "{send}");
        assert!(send.contains("«Решения»"), "{send}");
        assert!(send.contains("подпись «Отдел»"), "{send}");
    }

    /// The withdrawal half of the same boundary: a non-heading rule is retired
    /// and its addressed mark is the text the host stages and the backend
    /// composes into the model input.
    #[test]
    fn one_real_store_composes_the_addressed_withdrawal_mark_before_send() {
        use fractal_mem::{
            E1Context as MemContext, E1DeliveryConfirm as MemConfirm, E1NativeBinding as MemNative,
            E1Revision as MemRevision, E1RuleChange as MemChange, E1RuleCommand as MemCommand,
            E1RuleText as MemRule, E1Scope as MemScope, E1TurnIdentity as MemIdentity, Memory,
        };
        let dir = tempfile::tempdir().unwrap();
        let mut memory = Memory::open(dir.path().join("store.db")).unwrap();
        let mem_ctx = |origin: &str, thread: &str| MemContext {
            turn: MemIdentity {
                session_id: "session-1".into(),
                attempt_id: format!("attempt-{origin}"),
                origin_id: origin.into(),
                owner_epoch: 1,
                client_generation: 1,
                context_generation: 1,
            },
            owner_id: "owner-a".into(),
            cwd: dir.path().to_path_buf(),
            scope: MemScope::NoProject,
            native: Some(MemNative {
                adapter: "codex".into(),
                connection_id: "conn-1".into(),
                thread_id: thread.into(),
                turn_id: None,
            }),
        };
        memory
            .e1_rule(&MemCommand {
                event_id: "heading-origin/confirm".into(),
                context: mem_ctx("heading-origin", "thread-1"),
                user_text: "Подтверждаю форму сводки.".into(),
                change: MemChange::Confirm {
                    rule: MemRule {
                        instruction: "Сначала строка «Итог».".into(),
                        condition: "внутрикомандная сводка".into(),
                        exceptions: vec![],
                    },
                },
            })
            .unwrap();
        let tail = memory
            .e1_rule(&MemCommand {
                event_id: "tail-origin/confirm".into(),
                context: mem_ctx("tail-origin", "thread-1"),
                user_text: "Подтверждаю форму письма.".into(),
                change: MemChange::Confirm {
                    rule: MemRule {
                        instruction: "В конце письма оставь подпись «Отдел».".into(),
                        condition: "письмо клиенту".into(),
                        exceptions: vec![],
                    },
                },
            })
            .unwrap();
        let deliver = mem_ctx("deliver", "thread-1");
        let packet = memory.e1_prepare(&deliver).unwrap().unwrap();
        memory.e1_admit(&deliver, &packet).unwrap();
        let mut accepted = deliver.clone();
        accepted.native.as_mut().unwrap().turn_id = Some("turn-1".into());
        memory
            .e1_confirm_delivery(
                &accepted,
                &MemConfirm {
                    turn_id: "turn-1".into(),
                    packet_id: packet.packet_id.clone(),
                    revisions: packet
                        .revisions
                        .iter()
                        .map(|revision| MemRevision {
                            source_id: revision.source_id.clone(),
                            memory_id: revision.memory_id.clone(),
                            revision: revision.revision,
                        })
                        .collect(),
                },
            )
            .unwrap();
        memory
            .e1_rule(&MemCommand {
                event_id: "withdraw-tail/withdraw".into(),
                context: mem_ctx("withdraw-tail", "thread-1"),
                user_text: "Отзываю требование о подписи.".into(),
                change: MemChange::Withdraw {
                    target: tail.revision.clone(),
                },
            })
            .unwrap();
        let mut next = mem_ctx("next-origin", "thread-1");
        next.native.as_mut().unwrap().turn_id = Some("turn-2".into());
        let mark = memory.e1_withdrawal_mark(&next, None).unwrap().unwrap();
        assert_eq!(mark.condition, "письмо клиенту");
        assert_ne!(mark.text, fractal_mem::E1_WITHDRAWAL_MARK_TEXT);
        assert!(mark.text.contains("письмо клиенту"), "{}", mark.text);
        assert!(mark.text.contains("редакция 1"), "{}", mark.text);
        memory.e1_stage_mark(&next, &mark).unwrap();
        let user = "Продолжай без подписи.";
        let send = crate::backend::compose_turn_input(None, Some(mark.text.as_str()), user);
        assert!(send.starts_with(&mark.text), "{send}");
        assert!(send.ends_with(user), "{send}");
    }

    fn turn_ctx(dir: &std::path::Path, attempt: &str, text: &str) -> TurnContext {
        TurnContext {
            schema: SCHEMA,
            at_ms: 1,
            project_id: "plain".into(),
            project_path: dir.to_string_lossy().into(),
            session_id: "session-1".into(),
            provider: "codex".into(),
            native_session_id: None,
            model: "m".into(),
            effort: "low".into(),
            attempt_id: attempt.into(),
            user_text: text.into(),
            sent_text: text.into(),
            capabilities: serde_json::Value::Null,
        }
    }
}
