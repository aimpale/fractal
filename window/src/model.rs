use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const PROVIDERS: [&str; 3] = ["codex", "grok", "dsh"];

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn new_id(prefix: &str) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{}-{n}", now_ms())
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AppState {
    pub version: u32,
    pub projects: Vec<Project>,
    pub active_project: Option<String>,
    pub active_session: Option<String>,
    pub last_provider: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub path: String,
    pub sessions: Vec<Session>,
    pub active_session: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Session {
    pub id: String,
    pub title: String,
    pub provider: String,
    pub native_session_id: Option<String>,
    pub model: String,
    pub effort: String,
    pub messages: Vec<ChatMessage>,
    pub draft: String,
    pub updated_at: u64,
    pub in_flight: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ChatMessage {
    pub id: String,
    pub role: String,
    pub author: String,
    pub body: String,
    pub status: String,
    pub meta: String,
    pub updated_at: u64,
}

#[derive(Clone, Debug)]
pub struct Choice {
    pub id: String,
    pub label: String,
    pub detail: String,
}

#[derive(Clone, Debug)]
pub struct ModelChoice {
    pub id: String,
    pub label: String,
    pub detail: String,
    pub efforts: Vec<Choice>,
    pub default_effort: String,
}

impl AppState {
    pub fn default_for(cwd: &Path) -> Self {
        let project = Project::new(cwd);
        Self {
            version: 1,
            active_project: Some(project.id.clone()),
            active_session: None,
            projects: vec![project],
            last_provider: "codex".into(),
        }
    }

    pub fn active_project(&self) -> Option<&Project> {
        let id = self.active_project.as_deref()?;
        self.projects.iter().find(|p| p.id == id)
    }

    pub fn active_project_mut(&mut self) -> Option<&mut Project> {
        let id = self.active_project.clone()?;
        self.projects.iter_mut().find(|p| p.id == id)
    }

    pub fn active_session(&self) -> Option<&Session> {
        let id = self.active_session.as_deref()?;
        self.projects
            .iter()
            .flat_map(|p| p.sessions.iter())
            .find(|s| s.id == id)
    }

    pub fn active_session_mut(&mut self) -> Option<&mut Session> {
        let id = self.active_session.clone()?;
        self.projects
            .iter_mut()
            .flat_map(|p| p.sessions.iter_mut())
            .find(|s| s.id == id)
    }

    pub fn ensure_project(&mut self, path: &Path) -> String {
        let text = path.to_string_lossy().to_string();
        if let Some(p) = self
            .projects
            .iter()
            .find(|p| p.path.eq_ignore_ascii_case(&text))
        {
            let belongs = self.active_session.as_ref().map(|id| p.sessions.iter().any(|s| &s.id == id)).unwrap_or(false);
            if !belongs {
                self.active_session = p.active_session.as_ref()
                    .filter(|id| p.sessions.iter().any(|s| &s.id == *id)).cloned()
                    .or_else(|| p.sessions.iter().max_by_key(|s| s.updated_at).map(|s| s.id.clone()));
            }
            self.active_project = Some(p.id.clone());
            return p.id.clone();
        }
        let p = Project::new(path);
        let id = p.id.clone();
        self.active_project = Some(id.clone());
        self.active_session = None;
        self.projects.push(p);
        id
    }

    pub fn new_session(&mut self, provider: &str) -> Option<String> {
        let project = self.active_project_mut()?;
        let session = Session::new(provider, "Новая сессия");
        let id = session.id.clone();
        project.sessions.insert(0, session);
        project.active_session = Some(id.clone());
        self.active_session = Some(id.clone());
        self.last_provider = provider.to_string();
        Some(id)
    }

    pub fn select_session(&mut self, id: &str) -> bool {
        let owner = self
            .projects
            .iter()
            .find(|p| p.sessions.iter().any(|s| s.id == id))
            .map(|p| p.id.clone());
        if let Some(project) = owner {
            self.active_project = Some(project.clone());
            self.active_session = Some(id.to_string());
            if let Some(project) = self.projects.iter_mut().find(|p| p.id == project) {
                project.active_session = Some(id.to_string());
            }
            if let Some(session) = self.active_session_mut() {
                session.updated_at = now_ms();
            }
            true
        } else {
            false
        }
    }
}

impl Project {
    pub fn new(path: &Path) -> Self {
        let name = path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| path.to_string_lossy().to_string());
        Self {
            id: new_id("project"),
            name,
            path: path.to_string_lossy().to_string(),
            sessions: Vec::new(),
            active_session: None,
        }
    }
}

impl Session {
    pub fn new(provider: &str, title: &str) -> Self {
        let (model, effort) = defaults_for(provider);
        Self {
            id: new_id("session"),
            title: title.to_string(),
            provider: provider.to_string(),
            native_session_id: None,
            model,
            effort,
            messages: Vec::new(),
            draft: String::new(),
            updated_at: now_ms(),
            in_flight: None,
        }
    }

    pub fn display_title(&self) -> String {
        if self.title.trim().is_empty() || self.title == "Новая сессия" {
            let first = self
                .messages
                .iter()
                .find(|m| m.role == "you")
                .map(|m| m.body.lines().next().unwrap_or("").trim())
                .filter(|s| !s.is_empty());
            match first {
                Some(text) => {
                    let mut t: String = text.chars().take(48).collect();
                    if text.chars().count() > 48 {
                        t.push('…');
                    }
                    t
                }
                None => format!("{} · новая", self.provider),
            }
        } else {
            self.title.clone()
        }
    }
}

impl ChatMessage {
    pub fn new(role: &str, author: &str, body: &str) -> Self {
        Self {
            id: new_id("msg"),
            role: role.to_string(),
            author: author.to_string(),
            body: body.to_string(),
            status: "done".into(),
            meta: String::new(),
            updated_at: now_ms(),
        }
    }
}

pub fn defaults_for(_provider: &str) -> (String, String) {
    // The window never invents a model or effort. Both are filled from the
    // provider's live catalog before the first prompt is admitted.
    (String::new(), String::new())
}

pub fn choose_effort(efforts: &[Choice], wanted: &str) -> String {
    if efforts.iter().any(|e| e.id == wanted) {
        return wanted.to_string();
    }
    efforts
        .iter()
        .find(|e| e.id == "high")
        .or_else(|| efforts.first())
        .map(|e| e.id.clone())
        .unwrap_or_default()
}

pub fn default_home() -> PathBuf {
    if let Some(v) = std::env::var_os("FRACTAL_WINDOW_HOME") {
        return PathBuf::from(v);
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.join("state")))
        .unwrap_or_else(|| PathBuf::from("state"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changing_project_cannot_keep_another_projects_active_session() {
        let mut state = AppState::default_for(Path::new(r"C:\tmp\owner-one"));
        let first = state.new_session("codex").unwrap();
        state.ensure_project(Path::new(r"C:\tmp\owner-two"));
        assert!(state.active_session().is_none());
        let second = state.new_session("grok").unwrap();
        state.ensure_project(Path::new(r"C:\tmp\owner-one"));
        assert_eq!(state.active_session.as_deref(), Some(first.as_str()));
        assert!(state.select_session(&second));
        assert!(state.active_project().unwrap().sessions.iter().any(|s| s.id == second));
    }

    #[test]
    fn sessions_are_isolated_by_project_and_provider() {
        let mut state = AppState::default_for(Path::new(r"C:\tmp\one"));
        let a = state.new_session("codex").unwrap();
        state.active_session_mut().unwrap().messages.push(ChatMessage::new(
            "you",
            "вы",
            "hello",
        ));
        let b = state.new_session("grok").unwrap();
        assert_ne!(a, b);
        assert_eq!(state.active_session().unwrap().provider, "grok");
        assert!(state.active_session().unwrap().messages.is_empty());
        state.ensure_project(Path::new(r"C:\tmp\two"));
        let c = state.new_session("dsh").unwrap();
        assert_ne!(b, c);
        assert_eq!(state.projects.len(), 2);
    }

    #[test]
    fn effort_is_never_invented() {
        let efforts = vec![
            Choice { id: "low".into(), label: "Low".into(), detail: String::new() },
            Choice { id: "high".into(), label: "High".into(), detail: String::new() },
        ];
        assert_eq!(choose_effort(&efforts, "max"), "high");
        assert_eq!(choose_effort(&efforts, "low"), "low");
        assert_eq!(choose_effort(&[], "high"), "");
    }

    #[test]
    fn empty_or_title_less_session_gets_a_stable_label() {
        let mut s = Session::new("codex", "Новая сессия");
        assert_eq!(s.display_title(), "codex · новая");
        s.messages.push(ChatMessage::new("you", "вы", "first line\nsecond"));
        assert_eq!(s.display_title(), "first line");
    }
}
