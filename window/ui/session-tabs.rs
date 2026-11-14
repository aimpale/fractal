//! Ephemeral tab presentation. Session storage and native lifecycles stay with Ui.
use crate::ChoiceEntry;

pub enum CloseAction {
    Hide,
    Select(String),
    /// The last open tab closes onto an empty focus. History stays and no session is created.
    Empty,
}

pub struct ClosePlan {
    pub closed: Vec<ChoiceEntry>,
    pub action: CloseAction,
}

pub fn visible_tabs(
    available: &[ChoiceEntry], closed: &[ChoiceEntry], project: &str, active: &str,
) -> (Vec<ChoiceEntry>, Vec<ChoiceEntry>) {
    let closed: Vec<_> = closed.iter().filter(|tab| {
        !(tab.title.as_str() == project && tab.id.as_str() == active)
    }).cloned().collect();
    let visible = available.iter().filter(|session| !closed.iter().any(|tab| {
        tab.title.as_str() == project && tab.id == session.id
    })).map(|session| {
        let mut tab = session.clone();
        // The empty title is supplied by Session::display_title, never invented.
        if tab.title.as_str() == format!("{} · новая", session.detail) { tab.title = "новая".into(); }
        tab
    }).collect();
    (visible, closed)
}

pub fn plan_close(
    open: &[ChoiceEntry], closed: &[ChoiceEntry], project: &str, active: &str,
    id: &str, busy: bool, permission_pending: bool,
) -> Option<ClosePlan> {
    let _ = (busy, permission_pending); // Closing a view does not cancel its host-owned work.
    if !open.iter().any(|tab| tab.id.as_str() == id) { return None; }
    if id == active && !open.iter().any(|tab| tab.id.as_str() != id) {
        return Some(ClosePlan { closed: closed.to_vec(), action: CloseAction::Empty });
    }
    let mut closed = closed.to_vec();
    if !closed.iter().any(|tab| tab.id.as_str() == id && tab.title.as_str() == project) {
        closed.push(ChoiceEntry { id: id.into(), title: project.into(), detail: "".into() });
    }
    let action = if id != active { CloseAction::Hide }
        else if let Some(next) = open.iter().find(|tab| tab.id.as_str() != id) {
            CloseAction::Select(next.id.to_string())
        } else { CloseAction::Empty };
    Some(ClosePlan { closed, action })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sessions() -> Vec<ChoiceEntry> {
        vec![
            ChoiceEntry { id: "opaque/A:1".into(), title: "codex · новая".into(), detail: "codex".into() },
            ChoiceEntry { id: "opaque/B:2".into(), title: "Работа".into(), detail: "grok".into() },
        ]
    }
    #[test]
    fn closing_selects_another_real_id_without_deleting_history() {
        let all = sessions();
        let plan = plan_close(&all, &[], "C:/project-one", "opaque/A:1", "opaque/A:1", false, false).unwrap();
        assert!(matches!(plan.action, CloseAction::Select(ref id) if id == "opaque/B:2"));
        let (open, closed) = visible_tabs(&all, &plan.closed, "C:/project-one", "opaque/B:2");
        assert_eq!(open.len(), 1);
        assert_eq!(all.len(), 2);
        let (restored, closed) = visible_tabs(&all, &closed, "C:/project-one", "opaque/A:1");
        assert_eq!(restored.len(), 2);
        assert!(closed.is_empty());
    }
    #[test]
    fn hidden_tabs_are_scoped_to_exact_project_and_session_ids() {
        let all = sessions();
        let plan = plan_close(&all, &[], "C:/project-one", "opaque/B:2", "opaque/A:1", false, false).unwrap();
        let (open, _) = visible_tabs(&all, &plan.closed, "C:/project-two", "opaque/B:2");
        assert_eq!(open.len(), 2);
        assert_eq!(open[0].id.as_str(), "opaque/A:1");
        assert_eq!(open[0].title.as_str(), "новая");
    }
    #[test]
    fn active_turn_and_permission_do_not_turn_view_close_into_stop() {
        let all = sessions();
        assert!(matches!(plan_close(&all, &[], "p", "opaque/A:1", "opaque/A:1", true, false).unwrap().action, CloseAction::Select(_)));
        assert!(matches!(plan_close(&all, &[], "p", "opaque/A:1", "opaque/A:1", false, true).unwrap().action, CloseAction::Select(_)));
        let plan = plan_close(&all, &[], "p", "opaque/A:1", "opaque/B:2", true, true).unwrap();
        assert!(matches!(plan.action, CloseAction::Hide));
    }
    #[test]
    fn last_tab_closes_to_empty_focus_without_a_new_session() {
        let all = sessions();
        let plan = plan_close(&all[..1], &[], "p", "opaque/A:1", "opaque/A:1", false, false).unwrap();
        assert!(matches!(plan.action, CloseAction::Empty));
        assert!(plan.closed.is_empty());
        assert_eq!(all.len(), 2);
        assert!(plan_close(&all, &[], "p", "opaque/A:1", "missing", false, false).is_none());
    }
}
