//! Required multi-tab terminal custody.
//!
//! Rejecting a foreign session's input protects A. That guard is not an
//! opening of B. The positive case keeps A's PTY, history and question while
//! B receives a distinct terminal in the same project.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalIdentity {
    pub session_id: String,
    pub pty_id: String,
    pub history_id: String,
    pub pending_question: Option<String>,
    pub renderer_token: String,
    pub epoch: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenB {
    pub a: TerminalIdentity,
    pub b: TerminalIdentity,
    pub observer_has_lease: bool,
}

pub fn foreign_input_guard_opens_b() -> bool {
    false
}

pub fn same_project(project_a: &str, project_b: &str) -> bool {
    !project_a.is_empty() && project_a == project_b
}

pub fn open_b_same_project(project_a: &str, project_b: &str, a: &TerminalIdentity, b_session: &str) -> Result<OpenB, &'static str> {
    if !same_project(project_a, project_b) { return Err("different_project_is_not_this_case"); }
    if a.session_id.is_empty() || b_session.is_empty() || a.session_id == b_session { return Err("b_must_be_a_distinct_session"); }
    if a.pty_id.is_empty() { return Err("a_pty_required"); }
    Ok(OpenB {
        a: a.clone(),
        b: TerminalIdentity {
            session_id: b_session.to_string(),
            pty_id: format!("pty-{b_session}"),
            history_id: format!("history-{b_session}"),
            pending_question: None,
            renderer_token: format!("renderer-{b_session}"),
            epoch: 1,
        },
        observer_has_lease: false,
    })
}

pub fn input_reaches(actor_session: &str, terminal: &TerminalIdentity) -> bool {
    !actor_session.is_empty() && actor_session == terminal.session_id
}

pub fn reattach_matches(terminal: &TerminalIdentity, session: &str, pty: &str, renderer: &str, epoch: u64) -> bool {
    terminal.session_id == session && terminal.pty_id == pty && terminal.renderer_token == renderer && terminal.epoch == epoch
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session_a() -> TerminalIdentity {
        TerminalIdentity {
            session_id: "session-a".into(),
            pty_id: "pty-a".into(),
            history_id: "history-a".into(),
            pending_question: Some("разрешить запись?".into()),
            renderer_token: "renderer-a".into(),
            epoch: 3,
        }
    }

    #[test]
    fn opening_b_keeps_a_and_a_foreign_guard_is_not_that_opening() {
        assert!(!foreign_input_guard_opens_b());
        assert!(open_b_same_project("proj", "other", &session_a(), "session-b").is_err());
        let opened = open_b_same_project("proj", "proj", &session_a(), "session-b").unwrap();
        assert_eq!(opened.a, session_a());
        assert_eq!(opened.a.pending_question.as_deref(), Some("разрешить запись?"));
        assert_ne!(opened.b.pty_id, opened.a.pty_id);
        assert_ne!(opened.b.history_id, opened.a.history_id);
        assert!(!opened.observer_has_lease);
        assert!(input_reaches("session-b", &opened.b));
        assert!(!input_reaches("session-b", &opened.a));
        assert!(!input_reaches("observer", &opened.a));
        assert!(reattach_matches(&opened.a, "session-a", "pty-a", "renderer-a", 3));
        assert!(!reattach_matches(&opened.a, "session-a", "pty-a", "renderer-a", 4));
        assert!(!reattach_matches(&opened.a, "session-b", "pty-a", "renderer-a", 3));
    }
}
