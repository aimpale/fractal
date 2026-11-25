//! UI-data distinctions for D4. The composer is not an input to history or
//! to the terminal caption: a later selection cannot relabel either.

#[derive(Clone, Debug, PartialEq)]
pub enum ContextView {
    Unknown,
    Percent(f64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WaitKind {
    AddressedQuestion {
        work_id: String,
        session_id: String,
        attempt_id: String,
        request_id: String,
        owner_id: String,
        operation: String,
    },
    WorkerBusy,
    OtherAgentWaiting,
    MissingContinuation,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Addressed {
    pub work_id: String,
    pub session_id: String,
    pub attempt_id: String,
    pub request_id: String,
    pub owner_id: String,
    pub operation: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalCaption {
    pub text: String,
    pub cli_name: String,
    pub available: bool,
}

pub fn context_view(known: Option<f64>) -> ContextView {
    match known {
        None => ContextView::Unknown,
        Some(value) => ContextView::Percent(value),
    }
}

/// History uses only the answer receipt. A missing side is `unknown`; both
/// missing sides are omitted. The current composer is not consulted.
pub fn head_meta(receipt_model: Option<&str>, receipt_effort: Option<&str>) -> Option<String> {
    match (blank(receipt_model), blank(receipt_effort)) {
        (None, None) => None,
        (Some(model), None) => Some(format!("{model} · unknown")),
        (None, Some(effort)) => Some(format!("unknown · {effort}")),
        (Some(model), Some(effort)) => Some(format!("{model} · {effort}")),
    }
}

fn blank(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|text| !text.is_empty())
}

pub fn waiting_user_decision(kind: &WaitKind, viewer_id: &str) -> Option<Addressed> {
    let WaitKind::AddressedQuestion { work_id, session_id, attempt_id, request_id, owner_id, operation } = kind else {
        return None;
    };
    if owner_id != viewer_id || operation.trim().is_empty() || work_id.is_empty() || session_id.is_empty() || attempt_id.is_empty() || request_id.is_empty() {
        return None;
    }
    Some(Addressed {
        work_id: work_id.clone(),
        session_id: session_id.clone(),
        attempt_id: attempt_id.clone(),
        request_id: request_id.clone(),
        owner_id: owner_id.clone(),
        operation: operation.clone(),
    })
}

pub fn terminal_caption(attached_cli: Option<&str>, carrier_available: bool) -> TerminalCaption {
    match (blank(attached_cli), carrier_available) {
        (Some(name), true) => TerminalCaption {
            text: format!("Команды, клавиши и диалоги {name} доступны в этой вкладке. «Вернуть управление» возвращает ввод в чат."),
            cli_name: name.to_string(),
            available: true,
        },
        _ => TerminalCaption {
            text: "Этот носитель сейчас недоступен. Команды родного CLI в этой вкладке не предлагаются.".into(),
            cli_name: String::new(),
            available: false,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_context_is_not_zero_and_known_zero_may_show_zero() {
        assert_eq!(context_view(None), ContextView::Unknown);
        assert_ne!(context_view(None), ContextView::Percent(0.0));
        assert_eq!(context_view(Some(0.0)), ContextView::Percent(0.0));
        assert_eq!(context_view(Some(38.0)), ContextView::Percent(38.0));
    }

    #[test]
    fn history_keeps_receipt_a_after_the_composer_moves_to_b() {
        let composer_b = ("composer-b", "high");
        let answer_a = head_meta(Some("receipt-a"), Some("low")).unwrap();
        assert_eq!(answer_a, "receipt-a · low");
        assert!(!answer_a.contains(composer_b.0));
        assert!(!answer_a.contains(composer_b.1));
        assert_eq!(head_meta(None, None), None);
        assert_eq!(head_meta(Some(""), Some("")), None);
        assert_eq!(head_meta(Some("receipt-a"), None).as_deref(), Some("receipt-a · unknown"));
        assert_eq!(head_meta(None, Some("low")).as_deref(), Some("unknown · low"));
        let new_reply = head_meta(Some("composer-b"), Some("high")).unwrap();
        assert_eq!(new_reply, "composer-b · high");
        assert_ne!(new_reply, answer_a);
    }

    #[test]
    fn journal_requires_an_addressed_question_for_the_viewer() {
        let asked = WaitKind::AddressedQuestion {
            work_id: "work-1".into(),
            session_id: "session-1".into(),
            attempt_id: "attempt-1".into(),
            request_id: "request-1".into(),
            owner_id: "user-sol".into(),
            operation: "разрешить запись".into(),
        };
        let shown = waiting_user_decision(&asked, "user-sol").unwrap();
        assert_eq!(shown.owner_id, "user-sol");
        assert_eq!(shown.operation, "разрешить запись");
        assert!(waiting_user_decision(&asked, "other-user").is_none());
        assert!(waiting_user_decision(&WaitKind::WorkerBusy, "user-sol").is_none());
        assert!(waiting_user_decision(&WaitKind::OtherAgentWaiting, "user-sol").is_none());
        assert!(waiting_user_decision(&WaitKind::MissingContinuation, "user-sol").is_none());
        assert!(waiting_user_decision(&WaitKind::Unknown, "user-sol").is_none());
    }

    #[test]
    fn terminal_caption_follows_the_attached_cli_and_not_a_slash_template() {
        let codex = terminal_caption(Some("Codex"), true);
        let grok = terminal_caption(Some("Grok"), true);
        assert_eq!(codex.cli_name, "Codex");
        assert_eq!(grok.cli_name, "Grok");
        assert_ne!(codex.text, grok.text);
        assert!(!codex.text.contains("/clear"));
        assert!(codex.text.contains("Команды, клавиши и диалоги"));
        assert!(codex.text.contains("«Вернуть управление»"));
        let unavailable = terminal_caption(Some("Codex"), false);
        assert!(!unavailable.available);
        assert!(!unavailable.text.contains("доступны в этой вкладке"));
        assert_eq!(terminal_caption(None, true).available, false);
    }
}
