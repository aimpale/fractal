//! ML.AI print mode uses one process per turn. Its session and run IDs come
//! from the CLI. Result text is authoritative only with the matching final and exit.
use super::{same_dir, Event, Headless, ProcessCommand};
use crate::queue::Sender;
use serde_json::Value;
use std::path::{Path, PathBuf};

pub(super) const MODE: &str = "ask";

pub(super) fn executable() -> String {
    if let Some(path) = std::env::var_os("FRACTAL_MLAI_CLI").filter(|p| !p.is_empty()) {
        return PathBuf::from(path).to_string_lossy().into_owned();
    }
    let installed = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
        .map(|p| p.join("Programs/ML AI Code/resources/engine/bin/mlai.mjs"));
    crate::install::find_executable("mlai.exe").or_else(|| {
        let shim = crate::install::find_executable("mlai.cmd")?;
        let entry = shim.parent()?.join("node_modules/mlai-code/bin/mlai.mjs");
        entry.is_file().then_some(entry)
    }).or_else(|| installed.filter(|p| p.is_file())).unwrap_or_default().to_string_lossy().into_owned()
}

fn native_id(value: &str) -> bool {
    uuid::Uuid::parse_str(value).is_ok_and(|id| id.to_string().eq_ignore_ascii_case(value))
}

pub(super) fn command(entry: &str, resume: Option<&str>, text: &str) -> Result<ProcessCommand, String> {
    if text.encode_utf16().count() > 30_000 {
        return Err("ML.AI CLI принимает до 30 000 символов UTF-16 с инструкциями; задача не отправлена".into());
    }
    let path = Path::new(entry);
    let mut cmd = if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("mjs")) {
        let node = crate::install::find_executable("node.exe").ok_or("Для запуска ML.AI CLI нужен node.exe")?;
        let mut cmd = ProcessCommand::new(node);
        cmd.arg(path);
        cmd
    } else {
        ProcessCommand::new(path)
    };
    if let Some(id) = resume {
        if !native_id(id) { return Err("Сохранённый ID ML.AI не является полным UUID; новая сессия не открыта".into()); }
        cmd.arg("--resume").arg(id);
    }
    cmd.args(["--mode", MODE, "--no-agent-teams", "--no-tui", "--output-format", "stream-json", "--print"]);
    if let Some(home) = std::env::var_os("FRACTAL_MLAI_HOME").filter(|p| !p.is_empty()) { cmd.env("MLAI_HOME", home); }
    Ok(cmd)
}

impl Headless {
    fn bind_mlai_id(&mut self, id: &str, tx: &Sender<Event>) -> bool {
        if !native_id(id) || self.session_id.as_deref().is_some_and(|previous| previous != id) {
            self.finish("unknown", "ML.AI вернул другой или недопустимый ID сессии".into(), tx);
            return false;
        }
        if !self.session_confirmed {
            self.session_id = Some(id.to_string());
            self.session_confirmed = true;
            let _ = tx.send(Event::SessionReady { native_id: id.to_string() });
        }
        true
    }

    pub(super) fn observe_mlai(&mut self, value: Value, tx: &Sender<Event>) {
        let field = |key| value.get(key).and_then(Value::as_str).unwrap_or("");
        match field("type") {
            "session" => {
                let run = field("runId");
                if !same_dir(field("root"), &self.cwd) || field("mode") != "ask" || run.is_empty() || run.len() > 256 {
                    self.finish("unknown", "ML.AI не подтвердил папку, режим Ask и ID запуска".into(), tx);
                    return;
                }
                if !self.bind_mlai_id(field("id"), tx) { return; }
                if let Some(prior) = &self.native_run {
                    if prior != run { self.finish("unknown", "ID запуска ML.AI изменился в одном ходе".into(), tx); }
                    return;
                }
                self.native_run = Some(run.to_string());
                let _ = tx.send(Event::ModeCurrent { id: "ask".into() });
                // A new native run supersedes a prior login refusal. The run
                // itself carries no account identity or entitlement check.
                let _ = tx.send(Event::ProviderAccount {
                    provider: "mlai".into(), auth: "unknown".into(), reason: None,
                    source: "native-run-started".into(), observed_at: crate::model::now_ms(),
                    connection_epoch: self.epoch,
                });
                if let Some(attempt_id) = self.current_attempt.clone() {
                    let _ = tx.send(Event::TurnStarted { attempt_id, turn_id: run.to_string() });
                }
            }
            "result" => {
                let success = field("subtype") == "success" && field("state") == "completed"
                    && value["exitCode"].as_i64() == Some(0) && value["is_error"].as_bool() == Some(false);
                if self.final_seen || (success && (self.native_run.is_none() || field("mode") != "ask")) {
                    self.finish("unknown", "Нет однозначного результата подтверждённого запуска ML.AI".into(), tx);
                    return;
                }
                if success || !field("sessionId").is_empty() {
                    if !self.bind_mlai_id(field("sessionId"), tx) { return; }
                }
                self.final_seen = true;
                if success {
                    let text = field("text");
                    if !text.is_empty() {
                        self.text_open = true;
                        self.text = text.to_string();
                        let _ = tx.send(Event::AssistantStart { id: self.current_attempt.clone().unwrap_or_default() });
                    }
                    self.final_outcome = Some(("completed".into(), String::new()));
                } else {
                    if value["exitCode"].as_i64() == Some(4) {
                        let _ = tx.send(Event::ProviderAccount {
                            provider: "mlai".into(), auth: "login_required".into(),
                            reason: Some("ML.AI CLI: требуется вход через mlai login".into()),
                            source: "native-cli-auth-refusal".into(), observed_at: crate::model::now_ms(),
                            connection_epoch: self.epoch,
                        });
                    }
                    let detail: String = field("error").chars().take(500).collect();
                    self.final_outcome = Some(("failed".into(), if detail.is_empty() {
                        format!("ML.AI: {}", field("subtype"))
                    } else { detail }));
                }
            }
            _ => {} // Intermediate agent events are not completion or a grant.
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{event_channel, wire_channel};
    use serde_json::json;
    use std::sync::{Arc, atomic::AtomicU64, mpsc};

    const SESSION: &str = "16d3e988-8705-4438-a530-526757573859";

    fn turn() -> Headless {
        Headless {
            provider: "mlai", native_run: None, cwd: std::env::current_dir().unwrap().display().to_string(),
            epoch: 1, session_confirmed: false, program: String::new(), profile: "ask".into(),
            permission_mode: "ask".into(), approval: String::new(), pending_input: None, session_id: None,
            current_attempt: Some("issued".into()), busy: true, cancel_pending: false, final_seen: false,
            final_outcome: None, text_open: false, text: String::new(), turns: 0, proc: None,
            dropped: Arc::new(AtomicU64::new(0)), proto_tx: wire_channel().0, diag_tx: mpsc::sync_channel(1).0,
        }
    }

    #[test]
    fn native_run_and_result_must_match_the_selected_session_scope() {
        let (tx, rx) = event_channel();
        let mut turn = turn();
        let session = json!({"type":"session","id":SESSION,"runId":"run-one","root":turn.cwd,"mode":"ask"});
        turn.observe_mlai(session.clone(), &tx);
        turn.observe_mlai(session, &tx);
        turn.observe_mlai(json!({"type":"result","subtype":"success","state":"completed","sessionId":SESSION,
            "mode":"ask","is_error":false,"exitCode":0,"text":"result"}), &tx);
        assert_eq!(turn.native_run.as_deref(), Some("run-one"));
        assert_eq!(turn.text, "result");
        assert_eq!(turn.final_outcome.as_ref().unwrap().0, "completed");
        let facts: Vec<_> = rx.try_iter().collect();
        assert_eq!(facts.iter().filter(|v| matches!(v,Event::TurnStarted { attempt_id, turn_id } if attempt_id == "issued" && turn_id=="run-one")).count(),1);
        assert!(facts.iter().any(|v| matches!(v, Event::ProviderAccount {auth, source, ..} if auth=="unknown" && source=="native-run-started")));
        assert!(facts.iter().all(|v| !matches!(v,Event::NativeTerminal { .. })), "a final still needs process exit");
    }

    #[test]
    fn wrong_session_and_missing_login_never_become_a_successful_turn() {
        let (tx, rx) = event_channel();
        let mut denied = turn();
        denied.observe_mlai(json!({"type":"result","subtype":"error_during_execution","state":"error",
            "sessionId":SESSION,"exitCode":4,"error":"Not signed in. Run mlai login."}), &tx);
        assert_eq!(denied.session_id.as_deref(), Some(SESSION));
        assert_eq!(denied.final_outcome.as_ref().unwrap().0,"failed");
        let mut wrong = turn();
        wrong.session_id = Some(SESSION.into());
        wrong.observe_mlai(json!({"type":"session","id":"e63c1a47-08fd-4efb-99d8-a80128f51ecc",
            "runId":"other","root":wrong.cwd,"mode":"ask"}), &tx);
        assert_eq!(wrong.session_id.as_deref(), Some(SESSION));
        assert!(!wrong.busy);
        assert!(rx.try_iter().all(|v| !matches!(v, Event::TurnStarted { .. } | Event::NativeTerminal { .. })));
    }

    #[test]
    fn resume_accepts_only_full_native_uuid_and_prompt_stays_off_argv() {
        let command = command("mlai.exe", Some(SESSION), "ordinary question").unwrap();
        let args: Vec<_> = command.get_args().map(|x| x.to_string_lossy()).collect();
        assert_eq!(args.iter().map(|x| x.as_ref()).collect::<Vec<&str>>(),
            ["--resume",SESSION,"--mode","ask","--no-agent-teams","--no-tui","--output-format","stream-json","--print"]);
        assert!(super::command("mlai.exe", Some("latest"), "ordinary question").is_err());
        assert!(super::command("mlai.exe", None, &"x".repeat(30_001)).is_err());
    }
}
