//! Fresh-home state writer and read-only legacy inspection.
//!
//! The host is the only version3 writer. The GUI/CLI never save state. A
//! future, foreign or corrupt state file is refused before any lock/mutation.
//! Versions 1 and 2 are available to an explicit offline inspector only.
//! `import_state2_copy` builds a version3 value from a caller-supplied copy.
//! It does not open, rewrite or migrate a live home.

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
    let bytes = match read_state(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind()==std::io::ErrorKind::NotFound=>return StateClass::Fresh,
        Err(e) => return StateClass::Corrupt(format!("state read failed: {e}")),
    };
    let value: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(value) => value,
        Err(e) => return StateClass::Corrupt(format!("state is not JSON: {e}")),
    };
    let version = value.get("version").and_then(|v| v.as_u64()).unwrap_or(0);
    if version == STATE_VERSION as u64 {
        if !["projects", "unbound_sessions", "works", "receipts", "host_epoch_last", "clean_shutdown", "last_provider", "presentation", "index_revision", "native_scope_restrictions"]
            .iter().all(|key| value.get(*key).is_some()) {
            return StateClass::Corrupt("state4 required identity fields are missing".into());
        }
        match serde_json::from_value::<AppState>(value) {
            Ok(state) => match validate(&state).and_then(|_|validate_home(home,&state)) { Ok(()) => StateClass::Current, Err(e) => StateClass::Corrupt(e) },
            Err(e) => StateClass::Corrupt(format!("invalid state4 structure: {e}")),
        }
    } else if version == 1 || version == 2 || version == 3 {
        StateClass::Legacy(version)
    } else if version == 0 {
        StateClass::Corrupt("state has no supported version marker".into())
    } else {
        StateClass::Future(version)
    }
}

fn validate_sessions<'a>(sessions: &'a [crate::model::Session], seen: &mut std::collections::HashSet<&'a str>) -> Result<(), String> {
    for session in sessions {
        if !crate::bounded::safe_component(&session.id) || !seen.insert(session.id.as_str()) || !crate::model::PROVIDERS.contains(&session.provider.as_str()) {
            return Err("invalid/duplicate native session owner/provider".into());
        }
        if !matches!(session.mode.as_str(), crate::model::MODE_CHAT | crate::model::MODE_CODEX_DSH_PRIVATE_V1) {
            return Err("unknown logical session mode".into());
        }
        if session.is_work() && (session.provider != "codex" || session.work_id.is_none()) {
            return Err("coordinated session has no exact work binding".into());
        }
        if !session.is_work() && session.work_id.is_some() { return Err("ordinary chat carries a work binding".into()); }
        let mut attachments = std::collections::HashSet::new();
        for attachment in &session.attachments {
            if attachment.id.is_empty() || !attachments.insert(attachment.id.as_str()) || attachment.sha256.len() != 64 {
                return Err("invalid attachment identity".into());
            }
            if crate::bounded::stage_file(Path::new("."), &session.id, &attachment.staged_rel).is_err() {
                return Err("attachment stage is outside the owned namespace".into());
            }
            crate::attachments::validate_record(&session.id, attachment)?;
        }
        if let Some(guard)=&session.draft_restore_guard {
            if guard.attempt_id.is_empty() || guard.attempt_id.len()>160
                || guard.client_edit_id.is_empty() || guard.client_edit_id.len()>160
                || guard.cleared_revision<=guard.source_revision || guard.cleared_revision>session.draft_revision {
                return Err("invalid draft restore ownership".into());
            }
        }
        if let Some(link)=&session.linked_context {
            use sha2::{Digest,Sha256};
            if session.is_work() || link.origin!="linked_history" || link.source_session_id==session.id
                || !crate::bounded::safe_component(&link.source_session_id)
                || link.text.len()>32*1024 || link.sha256!=format!("{:x}",Sha256::digest(link.text.as_bytes())) {
                return Err("invalid linked reference origin, identity, or bounds".into());
            }
        }
        if let Some(outcome)=&session.last_outcome {
            if outcome.attempt_id.is_empty() || outcome.attempt_id.len()>160
                || !matches!(outcome.state.as_str(),"completed"|"cancelled"|"failed"|"refused"|"max_tokens"|"unknown")
                || outcome.native_session_id.as_ref().is_some_and(|v|v.len()>1024)
                || outcome.native_turn_id.as_ref().is_some_and(|v|v.len()>1024) {
                return Err("invalid bounded observed outcome".into());
            }
        }
    }
    Ok(())
}

fn validate(state: &AppState) -> Result<(), String> {
    if state.host_epoch_last == u64::MAX { return Err("host epoch allocation is exhausted; no writer may reuse it".into()); }
    if !crate::model::PROVIDERS.contains(&state.last_provider.as_str()) { return Err("unknown last provider; no automatic native switch".into()); }
    if state.native_scope_restrictions.len()>3 || state.native_scope_restrictions.iter().any(|p|!crate::model::PROVIDERS.contains(&p.as_str())) {
        return Err("invalid bounded native permission restriction facts".into());
    }
    use std::collections::HashSet;
    let mut projects = HashSet::new();
    let mut sessions = HashSet::new();
    let mut works = HashSet::new();
    for project in &state.projects {
        if project.id.is_empty() || project.path.is_empty() || !projects.insert(project.id.as_str()) || !Path::new(&project.path).is_absolute() {
            return Err("invalid/duplicate project identity or non-absolute project root".into());
        }
        validate_sessions(&project.sessions, &mut sessions)?;
        if project.active_session.as_ref().is_some_and(|id| !project.sessions.iter().any(|s| &s.id == id)) {
            return Err("project selection points to a foreign session".into());
        }
    }
    validate_sessions(&state.unbound_sessions, &mut sessions)?;
    if state.unbound_sessions.iter().any(|s| s.is_work() || !s.scratch_path.is_empty() && !crate::bounded::scratch_shape_ok(&s.id, &s.scratch_path)) {
        return Err("unbound session has a work binding or a scratch path outside the owned namespace".into());
    }
    if state.active_project.as_ref().is_some_and(|id| !projects.contains(id.as_str())) {
        return Err("active project is unknown".into());
    }
    if let Some(id) = &state.active_session {
        let in_project = state.active_project().is_some_and(|p| p.sessions.iter().any(|s| &s.id == id));
        let unbound = state.unbound_sessions.iter().any(|s| &s.id == id);
        if unbound && state.active_project.is_some() {
            return Err("unbound session is paired with a project selection".into());
        }
        if in_project == unbound {
            return Err("active session does not match its project binding".into());
        }
    }
    if let Some(id) = &state.presentation.selected_session {
        if !sessions.contains(id.as_str()) { return Err("presentation selection is unknown".into()); }
    }
    if state.presentation.open_sessions.iter().any(|id| !sessions.contains(id.as_str())) {
        return Err("presentation lists an unknown session".into());
    }
    for work in &state.works {
        if work.work_id.is_empty() || !works.insert(work.work_id.as_str()) {
            return Err("invalid/duplicate work identity or mode".into());
        }
        let Some(project) = state.projects.iter().find(|p| p.id == work.project_id) else { return Err("work project is missing".into()); };
        if work.mode == crate::model::MODE_ADDRESSED_RETURN_V1 {
            let Some(session) = project.sessions.iter().find(|s| s.id == work.session_id) else {
                return Err("addressed work has no logical primary session".into());
            };
            let origin_thread = work.native_thread_id.as_str();
            let codex_binding = session.provider == "codex"
                && session.native_session_id.as_deref() == Some(origin_thread);
            // A confirmed switch keeps the Codex thread on switch_origin and
            // the live session provider is dsh. A dsh id that merely repeats
            // the Codex string is not this origin; the origin receipt is.
            let switched_dsh = session.provider == "dsh"
                && session.switch_origin.as_ref().is_some_and(|origin| {
                    origin.provider == "codex" && origin.native_session_id.as_deref() == Some(origin_thread)
                });
            // A completed return retains its original address after an explicit
            // same-tab context change. Historical evidence cannot admit delivery.
            let archived_origin = work.terminal_at_ms.is_some() && work.delivery_state != "pending"
                && session.native_thread_history.iter().any(|old| old == origin_thread);
            if session.is_work() || session.work_id.is_some() || work.primary_provider != "codex"
                || work.worker_provider != "dsh" || origin_thread.is_empty()
                || work.return_kind != "existing_thread" || !(codex_binding || switched_dsh || archived_origin) {
                return Err("addressed work does not match its ordinary Codex primary".into());
            }
            continue;
        }
        if work.mode != crate::model::MODE_CODEX_DSH_PRIVATE_V1 {
            return Err("invalid/duplicate work identity or mode".into());
        }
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
        let _ = default_cwd;
        return Ok(LoadedState {
            state: AppState::fresh(),
            note: Some("Новый authority home создан в version4".into()),
        });
    }
    let bytes = read_state(&state_path(home))?;
    let state: AppState = serde_json::from_slice(&bytes).map_err(|e| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("version4 state did not deserialize: {e}"),
        )
    })?;
    if state.version != STATE_VERSION {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("state version {} changed during load", state.version),
        ));
    }
    validate(&state).and_then(|_|validate_home(home,&state)).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    Ok(LoadedState { state, note: None })
}

/// Offline read-only inspection. It accepts legacy1/current2 but performs no
/// write, backup, default selection or native resume. Future/corrupt refuse.
pub fn inspect_read_only(home: &Path) -> std::io::Result<serde_json::Value> {
    let class = classify(home);
    match class {
        StateClass::Current | StateClass::Legacy(_) => {
            let bytes = read_state(&state_path(home))?;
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

/// An unavailable endpoint is not proof that its authority is absent. A live
/// Windows owner holds this existing zero-byte lock without sharing; do not
/// substitute a disk snapshot while that writer still owns the home. This
/// never creates, acquires or truncates an owner lock.
pub fn inspect_offline(home: &Path) -> std::io::Result<serde_json::Value> {
    match crate::owned_io::read_snapshot(&lock_path(home),0) {
        Ok(_) => {},
        Err(e) if e.kind()==std::io::ErrorKind::NotFound => {},
        Err(e) => return Err(std::io::Error::new(e.kind(),format!("owner_unavailable: offline inspection withheld (os_code={:?})",e.raw_os_error()))),
    }
    inspect_read_only(home)
}

const MAX_STATE_BYTES:usize=64*1024*1024;
fn read_state(path:&Path)->std::io::Result<Vec<u8>> {crate::owned_io::read_snapshot(path,MAX_STATE_BYTES)}
fn validate_home(home:&Path,state:&AppState)->Result<(),String> {
    for session in &state.unbound_sessions {
        if !session.scratch_path.is_empty() {crate::bounded::scratch_matches(home,&session.id,&session.scratch_path)?;}
    }
    for session in state.iter_sessions() {
        if let Some(link)=&session.linked_context {
            let source=state.session(&link.source_session_id).ok_or("linked reference source is missing")?;
            if source.is_work() || state.project_of_session(&source.id).map(|p|&p.id)!=state.project_of_session(&session.id).map(|p|&p.id) {
                return Err("linked reference crosses its ordinary project scope".into());
            }
        }
    }
    Ok(())
}
pub fn save(home: &Path, state: &AppState) -> std::io::Result<()> {
    validate(state).and_then(|_|validate_home(home,state)).map_err(|e|std::io::Error::new(std::io::ErrorKind::InvalidData,e))?;
    let path=state_path(home);
    let parent=path.parent().unwrap();
    crate::owned_io::directory(parent,true)?;
    let text=serde_json::to_vec_pretty(state).map_err(|e|std::io::Error::new(std::io::ErrorKind::InvalidData,e))?;
    if text.len()>MAX_STATE_BYTES {return Err(std::io::Error::new(std::io::ErrorKind::InvalidData,"state exceeds64MiB; no truncated save"));}
    let tmp=parent.join(format!("{}.json.tmp",crate::model::new_id("state")));
    crate::owned_io::create_new(&tmp,&text)?;
    let result=fs::rename(&tmp,&path);
    if result.is_err() {let _=crate::owned_io::delete(&tmp,&path);}
    result
}

/// Conservative restart classification. A coordinated work and every direct
/// in-flight attempt become Unknown; no native reconnect, replay or send occurs.
/// Drafts are restored from the durable original user message.
fn recover_session(session: &mut crate::model::Session, now: u64) -> bool {
    let Some(attempt) = session.in_flight.take() else { return false };
    let user_id = format!("user-{attempt}");
    let mut original = None;
    for message in &mut session.messages {
        let interrupted_user = message.id == user_id;
        if interrupted_user { original = Some(message.body.clone()); }
        if interrupted_user || matches!(message.status.as_str(), "pending" | "streaming" | "running" | "in_progress") {
            message.status = "unknown".into();
            message.updated_at = now;
        }
    }
    if let Some(original) = original {
        restore_draft(session, &attempt, &original);
    }
    let notice = if session.is_work() {
        "Предыдущий host завершился до terminal coordinated work; native recovery/resume/return не выполняются. Исход неизвестен, частичные факты сохранены для inspect."
    } else {
        "Предыдущий host завершился во время хода; исход неизвестен. Частичный результат сохранён, автоматического повтора нет."
    };
    session.messages.push(ChatMessage::new("notice", "СИСТЕМА", notice));
    session.last_outcome=Some(crate::model::ObservedOutcome{attempt_id:attempt,state:"unknown".into(),source:crate::model::OutcomeSource::Recovery,observed_at:now,connection_epoch:None,native_session_id:session.native_session_id.clone(),native_turn_id:None,cause:None});
    session.recovery_state = "unknown".into();
    session.recovery_basis = session.recovery_basis.saturating_add(1);
    session.updated_at = now;
    true
}

pub fn recover_interrupted(state: &mut AppState) -> usize {
    let mut changed = 0usize;
    let now = now_ms();
    for project in &mut state.projects {
        for session in &mut project.sessions {
            if recover_session(session, now) { changed += 1; }
        }
    }
    for session in &mut state.unbound_sessions {
        if recover_session(session, now) { changed += 1; }
    }
    for work in &mut state.works {
        if work.terminal_at_ms.is_none() && work.revoke_adopted_at_ms.is_none()
            && crate::delegation::restart_disposition(work) == crate::delegation::RestartDisposition::KeepPending
        {
            work.stage = "return_deferred".into();
            work.stage_label = "ожидает возврата".into();
            work.needs_human = false;
            work.can_stop = true;
            work.can_revoke = true;
            work.updated_at_ms = now;
            work.facts.push(crate::model::WorkFactRecord {
                label: "Восстановление".into(),
                value: "pending addressed return kept for the original logical primary; not sent again".into(),
                status: "known".into(),
                source: "host".into(),
                event_ref: format!("{}/return-pending", work.work_id),
                epistemic: "host_observed".into(),
            });
            changed += 1;
            continue;
        }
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

/// Build a version3 state from a version2 JSON copy. The input bytes are not
/// written. Live homes are never passed here by the writer startup path.
pub fn import_state2_copy(bytes: &[u8]) -> Result<AppState, String> {
    let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| format!("state2 copy is not JSON: {e}"))?;
    let version = value.get("version").and_then(|v| v.as_u64()).unwrap_or(0);
    if version != 2 && version != 3 { return Err(format!("import expects a state2/3 copy, found {version}")); }
    let mut value = value;
    value["version"] = serde_json::json!(STATE_VERSION);
    if value.get("unbound_sessions").is_none() { value["unbound_sessions"] = serde_json::json!([]); }
    if value.get("presentation").is_none() {
        value["presentation"] = serde_json::json!({
            "revision": 0,
            "open_sessions": [],
            "selected_session": value.get("active_session").cloned().unwrap_or(serde_json::Value::Null),
            "selected_project": value.get("active_project").cloned().unwrap_or(serde_json::Value::Null),
        });
    }
    if value.get("index_revision").is_none() { value["index_revision"] = serde_json::json!(0); }
    value["native_scope_restrictions"]=serde_json::json!([]);
    let mut state: AppState = serde_json::from_value(value).map_err(|e| format!("legacy copy does not map to state4: {e}"))?;
    for session in state.projects.iter_mut().flat_map(|p| p.sessions.iter_mut()).chain(state.unbound_sessions.iter_mut()) {
        // Old ownership and pseudo-link labels are not evidence for new guards.
        session.draft_restore_guard=None;
        session.draft_edit_id=String::new();
        session.linked_context=None;
        session.permission_scope_expanded=session.native_session_id.is_some();
        session.continuation_linked.clear();
        session.continuation_outcome.clear();
    }
    let unknown=state.iter_sessions().filter(|s|s.native_session_id.is_some()&&s.provider!="codex").map(|s|s.provider.clone()).collect::<std::collections::HashSet<_>>();
    state.native_scope_restrictions.extend(unknown);
    validate(&state)?;
    Ok(state)
}

pub fn restore_draft(session: &mut crate::model::Session, attempt: &str, original: &str) -> bool {
    let owned=session.draft_restore_guard.as_ref().is_some_and(|g|
        g.attempt_id==attempt && g.cleared_revision==session.draft_revision
        && g.client_edit_id==session.draft_edit_id && session.draft.is_empty());
    if !owned { return false; }
    session.draft_restore_guard=None;
    if session.draft==original { return false; }
    session.draft=original.to_string();
    session.draft_revision=session.draft_revision.saturating_add(1);
    session.draft_edit_id=crate::model::new_id("restored-edit");
    true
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
    fn state2_copy_imports_without_rewriting_the_source_and_writer_refuses_it() {
        let dir = home("state2");
        let path = state_path(&dir);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let project = std::fs::canonicalize(&dir).unwrap();
        let original = format!(r#"{{"version":2,"host_epoch_last":1,"clean_shutdown":true,"projects":[{{"id":"p","name":"p","path":"{}","sessions":[],"active_session":null}}],"active_project":"p","active_session":null,"last_provider":"codex","works":[],"receipts":[]}}"#, project.display().to_string().replace('\\', "\\\\"));
        fs::write(&path, &original).unwrap();
        assert!(matches!(classify(&dir), StateClass::Legacy(2)));
        assert!(claim_home(&dir).is_err());
        assert_eq!(fs::read(&path).unwrap(), original.as_bytes());
        let imported = import_state2_copy(original.as_bytes()).unwrap();
        assert_eq!(imported.version, STATE_VERSION);
        assert_eq!(imported.projects[0].id, "p");
        assert!(imported.unbound_sessions.is_empty());
        assert_eq!(fs::read(&path).unwrap(), original.as_bytes());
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
        s.draft_revision=1;s.draft_edit_id="owned-edit".into();
        s.draft_restore_guard=Some(crate::model::DraftRestoreGuard{attempt_id:"attempt-1".into(),source_revision:0,cleared_revision:1,client_edit_id:"owned-edit".into()});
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

    #[test]
    fn addressed_pending_return_survives_restart_without_retrying_a_sent_one() {
        let dir = home("addressed-restart");
        fs::create_dir_all(&dir).unwrap();
        let mut state = AppState::default_for(&dir);
        state.new_session("codex");
        let sid = state.active_session().unwrap().id.clone();
        {
            let session = state.active_session_mut().unwrap();
            session.native_session_id = Some("thread-a".into());
            session.session_trust = true;
        }
        let pid = state.active_project.clone().unwrap();
        let row = |id: &str, delivery: &str, result: &str| crate::model::WorkRecord {
            work_id: id.into(),
            session_id: sid.clone(),
            project_id: pid.clone(),
            mode: crate::model::MODE_ADDRESSED_RETURN_V1.into(),
            primary_provider: "codex".into(),
            worker_provider: "dsh".into(),
            native_thread_id: "thread-a".into(),
            return_kind: "existing_thread".into(),
            delivery_state: delivery.into(),
            result_id: result.into(),
            ..crate::model::WorkRecord::default()
        };
        state.works.push(row("w-pending", "pending", "res-1"));
        state.works.push(row("w-sent", "sending", "res-2"));
        save(&dir, &state).unwrap();
        let changed = recover_interrupted(&mut state);
        assert!(changed >= 2);
        let pending = state.work("w-pending").unwrap();
        assert!(pending.terminal_at_ms.is_none());
        assert_eq!(pending.session_id, sid);
        assert_eq!(pending.stage, "return_deferred");
        assert_eq!(pending.primary_provider, "codex");
        let sent = state.work("w-sent").unwrap();
        assert!(sent.terminal_at_ms.is_some());
        assert_eq!(sent.terminal_status, "unknown_after_crash");
        assert_eq!(state.session(&sid).unwrap().provider, "codex");
        assert!(state.session(&sid).unwrap().session_trust);
        let _ = fs::remove_dir_all(&dir);
    }
}
