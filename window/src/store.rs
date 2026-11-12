use crate::model::AppState;
use std::fs;
use std::path::{Path, PathBuf};

/// One cooperating window writer per data home; the OS releases the lease on
/// process exit. Memory/CLI transactions remain independently serialized by SQL.
pub fn claim_home(home: &Path) -> std::io::Result<fs::File> {
    let path = state_path(home);
    if path.exists() {
        let bytes = fs::read(&path)?;
        if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) {
            if value.get("version").and_then(|v| v.as_u64()).unwrap_or(0) > 1 {
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidData,
                    "window state was written by a newer version; it was left unchanged"));
            }
        }
    }
    fs::create_dir_all(home)?;
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(windows)] {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0);
    }
    options.open(home.join("window.instance.lock"))
}

pub fn state_path(home: &Path) -> PathBuf {
    home.join("state").join("state.json")
}

pub fn load_or_default(home: &Path, default_cwd: &Path) -> (AppState, Option<String>) {
    let path = state_path(home);
    if !path.exists() {
        return (AppState::default_for(default_cwd), None);
    }
    match fs::read_to_string(&path) {
        Ok(text) => match serde_json::from_str::<AppState>(&text) {
            Ok(state) => (state, None),
            Err(err) => {
                let backup = path.with_file_name(format!(
                    "state.unreadable-{}.json",
                    crate::model::now_ms()
                ));
                let _ = fs::copy(&path, &backup);
                (
                    AppState::default_for(default_cwd),
                    Some(format!(
                        "state.json не прочитан ({err}); прежний файл сохранён как {}",
                        backup.display()
                    )),
                )
            }
        },
        Err(err) => (
            AppState::default_for(default_cwd),
            Some(format!("state.json не открыт: {err}")),
        ),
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
    // rename replaces an existing file on Windows too. Never unlink the last
    // usable state before the replacement has succeeded.
    fs::rename(&tmp, &path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ChatMessage;

    #[test]
    #[cfg(windows)]
    fn one_window_owns_a_home_and_release_allows_reopen() {
        let dir = std::env::temp_dir().join(crate::model::new_id("fractal-home-owner"));
        let lease = claim_home(&dir).unwrap();
        assert!(claim_home(&dir).is_err());
        drop(lease);
        drop(claim_home(&dir).unwrap());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn future_window_state_is_not_overwritten_or_locked() {
        let dir = std::env::temp_dir().join(crate::model::new_id("fractal-future-home"));
        let path = state_path(&dir);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let original = br#"{"version":999,"unknown":"preserve"}"#;
        fs::write(&path, original).unwrap();
        assert!(claim_home(&dir).is_err());
        assert_eq!(fs::read(&path).unwrap(), original);
        assert!(!dir.join("window.instance.lock").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn round_trip_keeps_draft_native_id_and_messages() {
        let dir = std::env::temp_dir().join(format!("fractal-window-store-{}", crate::model::now_ms()));
        let _ = fs::create_dir_all(&dir);
        let mut state = AppState::default_for(&dir);
        state.new_session("codex");
        let s = state.active_session_mut().unwrap();
        s.native_session_id = Some("native-1".into());
        s.draft = "draft text".into();
        s.messages.push(ChatMessage::new("you", "вы", "hi"));
        save(&dir, &state).unwrap();
        let (loaded, note) = load_or_default(&dir, &dir);
        assert!(note.is_none());
        let s = loaded.active_session().unwrap();
        assert_eq!(s.native_session_id.as_deref(), Some("native-1"));
        assert_eq!(s.draft, "draft text");
        assert_eq!(s.messages.len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unreadable_state_is_backed_up_and_replaced() {
        let dir = std::env::temp_dir().join(format!("fractal-window-corrupt-{}", crate::model::now_ms()));
        let path = state_path(&dir);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "{not json").unwrap();
        let (state, note) = load_or_default(&dir, &dir);
        assert!(note.is_some());
        assert!(state.active_project().is_some());
        assert!(path.with_file_name(
            fs::read_dir(path.parent().unwrap())
                .unwrap()
                .filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().to_string())
                .find(|n| n.starts_with("state.unreadable-"))
                .unwrap_or_default()
        ).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_state_without_new_fields_is_accepted() {
        let dir = std::env::temp_dir().join(format!("fractal-window-legacy-{}", crate::model::now_ms()));
        fs::create_dir_all(&dir).unwrap();
        let path = state_path(&dir);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            r#"{"projects":[{"id":"p","name":"p","path":".","sessions":[{"id":"s","provider":"codex","model":"m","effort":"low","messages":[]}]}],"active_project":"p","active_session":"s"}"#,
        )
        .unwrap();
        let (state, note) = load_or_default(&dir, &dir);
        assert!(note.is_none());
        assert_eq!(state.active_session().unwrap().id, "s");
        let _ = fs::remove_dir_all(&dir);
    }
}
