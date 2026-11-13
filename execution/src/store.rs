//! Fresh-home state writer and read-only legacy inspection.
//!
//! The host is the only version2 writer. The GUI/CLI never save state. A
//! future, foreign or corrupt state file is refused before any lock/mutation.
//! Version1 is available to an explicit offline inspector only; it is never
//! migrated, backed up or resumed.

use crate::model::{now_ms, AppState, ChatMessage, STATE_VERSION};
use std::fs;
use std::path::{Path, PathBuf};

pub fn state_path(home: &Path) -> PathBuf {
    home.join("state").join("state.json")
}

pub fn lock_path(home: &Path) -> PathBuf {
    home.join("window.instance.lock")
}

#[derive(Clone, Debug)]
pub enum StateClass {
    Fresh,
    Current,
    Legacy(u64),
    Future(u64),
    Corrupt(String),
}

pub fn classify(home: &Path) -> StateClass {
    let path = state_path(home);
    if !path.exists() {
        return StateClass::Fresh;
    }
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) => return StateClass::Corrupt(format!("state read failed: {e}")),
    };
    let value: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(value) => value,
        Err(e) => return StateClass::Corrupt(format!("state is not JSON: {e}")),
    };
    let version = value.get("version").and_then(|v| v.as_u64()).unwrap_or(0);
    if version == STATE_VERSION as u64 {
        if !["projects", "works", "receipts", "host_epoch_last", "clean_shutdown", "last_provider"]
            .iter().all(|key| value.get(*key).is_some()) {
            return StateClass::Corrupt("state2 required identity fields are missing".into());
        }
        match serde_json::from_value::<AppState>(value) {
            Ok(state) => match validate(&state) { Ok(()) => StateClass::Current, Err(e) => StateClass::Corrupt(e) },
            Err(e) => StateClass::Corrupt(format!("invalid state2 structure: {e}")),
        }
    } else if version == 1 {
        StateClass::Legacy(version)
    } else if version == 0 {
        StateClass::Corrupt("state has no supported version marker".into())
    } else {
        StateClass::Future(version)
    }
}

fn validate(state: &AppState) -> Result<(), String> {
    if state.host_epoch_last == u64::MAX { return Err("host epoch allocation is exhausted; no writer may reuse it".into()); }
    if !crate::model::PROVIDERS.contains(&state.last_provider.as_str()) { return Err("unknown last provider; no automatic native switch".into()); }
    use std::collections::HashSet;
    let mut projects = HashSet::new();
    let mut sessions = HashSet::new();
    let mut works = HashSet::new();
    for project in &state.projects {
        if project.id.is_empty() || !projects.insert(project.id.as_str()) || !Path::new(&project.path).is_absolute() {
            return Err("invalid/duplicate project identity or non-absolute project root".into());
        }
        for session in &project.sessions {
            if session.id.is_empty() || !sessions.insert(session.id.as_str()) || !crate::model::PROVIDERS.contains(&session.provider.as_str()) {
                return Err("invalid/duplicate native session owner/provider".into());
            }
            if !matches!(session.mode.as_str(), crate::model::MODE_CHAT | crate::model::MODE_CODEX_DSH_PRIVATE_V1) {
                return Err("unknown logical session mode".into());
            }
            if session.is_work() && (session.provider != "codex" || session.work_id.is_none()) {
                return Err("coordinated session has no exact work binding".into());
            }
            if !session.is_work() && session.work_id.is_some() { return Err("ordinary chat carries a work binding".into()); }
        }
        if project.active_session.as_ref().is_some_and(|id| !project.sessions.iter().any(|s| &s.id == id)) {
            return Err("project selection points to a foreign session".into());
        }
    }
    if state.active_project.as_ref().is_some_and(|id| !projects.contains(id.as_str())) {
        return Err("active project is unknown".into());
    }
    if let Some(id) = &state.active_session {
        if !state.active_project().is_some_and(|p| p.sessions.iter().any(|s| &s.id == id)) {
            return Err("active session belongs to another project".into());
        }
    }
    for work in &state.works {
        if work.work_id.is_empty() || !works.insert(work.work_id.as_str()) || work.mode != crate::model::MODE_CODEX_DSH_PRIVATE_V1 {
            return Err("invalid/duplicate work identity or mode".into());
        }
        let Some(project) = state.projects.iter().find(|p| p.id == work.project_id) else { return Err("work project is missing".into()); };
        if !project.sessions.iter().any(|s| s.id == work.session_id && s.work_id.as_deref() == Some(work.work_id.as_str()) && s.is_work()) {
            return Err("work/session ownership does not match".into());
        }
    }
    if state.projects.iter().flat_map(|p| &p.sessions).any(|s| s.work_id.as_ref().is_some_and(|id| !works.contains(id.as_str()))) {
        return Err("session references a missing work".into());
    }
    let mut requests = HashSet::new();
    if state.receipts.iter().any(|r| r.request_id.is_empty() || !requests.insert(r.request_id.as_str())) { return Err("duplicate receipt identity".into()); }
    Ok(())
}

fn refuse_class(class: &StateClass) -> std::io::Result<()> {
    match class {
        StateClass::Fresh | StateClass::Current => Ok(()),
        StateClass::Legacy(v) => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("legacy state version {v} is inspect-only; no migration or writer start"),
        )),
        StateClass::Future(v) => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("state version {v} is newer than this host; bytes are unchanged"),
        )),
        StateClass::Corrupt(reason) => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("state is corrupt; bytes are unchanged: {reason}"),
        )),
    }
}

/// One host writer per data home. The check happens before creating/truncating
/// any lock so a future/corrupt home remains byte-for-byte unchanged.
pub fn claim_home(home: &Path) -> std::io::Result<fs::File> {
    refuse_class(&classify(home))?;
    fs::create_dir_all(home)?;
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0);
    }
    options.open(lock_path(home))
}

#[derive(Debug)]
pub struct LoadedState {
    pub state: AppState,
    pub note: Option<String>,
}

pub fn load_writer(home: &Path, default_cwd: &Path) -> std::io::Result<LoadedState> {
    let class = classify(home);
    refuse_class(&class)?;
    if matches!(class, StateClass::Fresh) {
        return Ok(LoadedState {
            state: AppState::default_for(default_cwd),
            note: Some("Новый authority home создан в version2".into()),
        });
    }
    let bytes = fs::read(state_path(home))?;
    let state: AppState = serde_json::from_slice(&bytes).map_err(|e| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("version2 state did not deserialize: {e}"),
        )
    })?;
    if state.version != STATE_VERSION {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("state version {} changed during load", state.version),
        ));
    }
    validate(&state).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    Ok(LoadedState { state, note: None })
}

/// Offline read-only inspection. It accepts legacy1/current2 but performs no
/// write, backup, default selection or native resume. Future/corrupt refuse.
pub fn inspect_read_only(home: &Path) -> std::io::Result<serde_json::Value> {
    let class = classify(home);
    match class {
        StateClass::Current | StateClass::Legacy(_) => {
            let bytes = fs::read(state_path(home))?;
            serde_json::from_slice(&bytes).map_err(|e| {
                std::io::Error::new(std::io::ErrorKind::InvalidData, format!("state read failed: {e}"))
            })
        }
        StateClass::Fresh => Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "no state file at this home",
        )),
        StateClass::Future(v) => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("future state version {v} refused for inspection"),
        )),
        StateClass::Corrupt(reason) => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("corrupt state refused for inspection: {reason}"),
        )),
    }
}

pub fn save(home: &Path, state: &AppState) -> std::io::Result<()> {
    let path = state_path(home);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(state)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let tmp = path.with_extension("json.tmp");
    use std::io::Write;
    let mut file = fs::File::create(&tmp)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, &path)
}

/// Conservative restart classification. A coordinated work and every direct
/// in-flight attempt become Unknown; no native reconnect, replay or send occurs.
/// Drafts are restored from the durable original user message.
pub fn recover_interrupted(state: &mut AppState) -> usize {
    let mut changed = 0usize;
    let now = now_ms();
    for project in &mut state.projects {
        for session in &mut project.sessions {
            let Some(attempt) = session.in_flight.take() else { continue };
            changed += 1;
            let user_id = format!("user-{attempt}");
            let mut original = None;
            for message in &mut session.messages {
                let interrupted_user = message.id == user_id;
                if interrupted_user {
                    original = Some(message.body.clone());
                }
                if interrupted_user
                    || matches!(
                        message.status.as_str(),
                        "pending" | "streaming" | "running" | "in_progress"
                    )
                {
                    message.status = "unknown".into();
                    message.updated_at = now;
                }
            }
            if let Some(original) = original {
                if session.draft.is_empty() {
                    session.draft = original;
                }
            }
            let notice = if session.is_work() {
                "Предыдущий host завершился до terminal coordinated work; native recovery/resume/return не выполняются. Исход неизвестен, частичные факты сохранены для inspect."
            } else {
                "Предыдущий host завершился во время хода; исход неизвестен. Частичный результат сохранён, автоматического повтора нет."
            };
            session.messages.push(ChatMessage::new("notice", "СИСТЕМА", notice));
            session.updated_at = now;
        }
    }
    for work in &mut state.works {
        if work.terminal_at_ms.is_none() && work.revoke_adopted_at_ms.is_none() {
            work.stage = "unknown".into();
            work.stage_label = "исход неизвестен".into();
            work.terminal_status = "unknown_after_crash".into();
            work.terminal_at_ms = Some(now);
            work.needs_human = true;
            work.can_stop = false;
            work.last_error = "previous host exited before terminal classification; no replay".into();
            work.updated_at_ms = now;
            work.facts.push(crate::model::WorkFactRecord {
                label: "Восстановление".into(),
                value: "owner crash; coordinated native replay unsupported".into(),
                status: "unknown".into(),
                source: "host".into(),
                event_ref: format!("{}/recovery", work.work_id),
                epistemic: "host_observed".into(),
            });
            changed += 1;
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ChatMessage;

    fn home(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("fractal-exec-store-{tag}-{}", now_ms()))
    }

    #[test]
    #[cfg(windows)]
    fn one_host_owns_a_home_and_release_allows_reopen() {
        let dir = home("owner");
        let lease = claim_home(&dir).unwrap();
        assert!(claim_home(&dir).is_err());
        drop(lease);
        drop(claim_home(&dir).unwrap());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn future_state_is_refused_before_lock_or_mutation() {
        let dir = home("future");
        let path = state_path(&dir);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let original = br#"{"version":999,"unknown":"preserve"}"#;
        fs::write(&path, original).unwrap();
        assert!(claim_home(&dir).is_err());
        assert!(load_writer(&dir, &dir).is_err());
        assert_eq!(fs::read(&path).unwrap(), original);
        assert!(!lock_path(&dir).exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn legacy_state_is_inspect_only_and_not_rewritten() {
        let dir = home("legacy");
        let path = state_path(&dir);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let original = br#"{"version":1,"projects":[],"active_project":null}"#;
        fs::write(&path, original).unwrap();
        assert!(claim_home(&dir).is_err());
        assert!(inspect_read_only(&dir).is_ok());
        assert_eq!(fs::read(&path).unwrap(), original);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn round_trip_keeps_draft_native_id_mode_and_messages() {
        let dir = home("roundtrip");
        fs::create_dir_all(&dir).unwrap();
        let mut state = AppState::default_for(&dir);
        state.new_session("codex");
        let s = state.active_session_mut().unwrap();
        s.native_session_id = Some("native-1".into());
        s.draft = "draft text".into();
        s.mode = "codex-dsh-private-v1".into();
        s.work_id = Some("work-1".into());
        s.messages.push(ChatMessage::new("you", "вы", "hi"));
        let session_id = s.id.clone();
        state.works.push(crate::model::WorkRecord { work_id:"work-1".into(), session_id,
            project_id:state.active_project.clone().unwrap(), mode:crate::model::MODE_CODEX_DSH_PRIVATE_V1.into(), ..Default::default() });
        save(&dir, &state).unwrap();
        let loaded = load_writer(&dir, &dir).unwrap();
        let s = loaded.state.active_session().unwrap();
        assert_eq!(s.native_session_id.as_deref(), Some("native-1"));
        assert_eq!(s.draft, "draft text");
        assert_eq!(s.mode, "codex-dsh-private-v1");
        assert_eq!(s.messages.len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_state_is_not_replaced() {
        let dir = home("corrupt");
        let path = state_path(&dir);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"{not json").unwrap();
        let before = fs::read(&path).unwrap();
        assert!(claim_home(&dir).is_err());
        assert!(load_writer(&dir, &dir).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn restart_marks_partial_unknown_and_restores_draft_without_retry() {
        let dir = home("restart");
        fs::create_dir_all(&dir).unwrap();
        let mut state = AppState::default_for(&dir);
        state.new_session("codex");
        let s = state.active_session_mut().unwrap();
        s.in_flight = Some("attempt-1".into());
        let mut user = ChatMessage::new("you", "you", "unfinished request");
        user.id = "user-attempt-1".into();
        user.status = "done".into();
        let mut partial = ChatMessage::new("assistant", "Codex", "partial");
        partial.status = "streaming".into();
        s.messages.extend([user, partial]);
        let changed = recover_interrupted(&mut state);
        assert_eq!(changed, 1);
        let s = state.active_session().unwrap();
        assert_eq!(s.draft, "unfinished request");
        assert_eq!(s.messages[1].status, "unknown");
        assert_eq!(s.messages[2].role, "notice");
        assert!(s.in_flight.is_none());
        let _ = fs::remove_dir_all(&dir);
    }
}
