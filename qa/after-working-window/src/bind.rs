//! Classify pinned production text. A match names a divergence for the
//! source owner. It is not a patch and it is not proof that the owner has
//! applied one.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct R4Binding {
    pub unknown_context_becomes_zero: bool,
    pub head_meta_from_composer_labels: bool,
    pub terminal_status_names_slash_and_clear: bool,
    pub journal_busy_without_addressed_question: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MainBinding {
    pub open_terminal_returns_while_one_terminal_exists: bool,
    pub foreign_session_input_rejected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlintBinding {
    pub menu_describes_slash_and_clear: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Divergence {
    pub owner: &'static str,
    pub item: &'static str,
    pub path: &'static str,
    pub production: &'static str,
    pub required: &'static str,
}

pub fn bind_r4(source: &str) -> R4Binding {
    R4Binding {
        unknown_context_becomes_zero: source.contains("set_context(if ui.get_context_known() { ui.get_context() } else { 0.0 })"),
        head_meta_from_composer_labels: source.contains("let head_meta = format!(\"{} · {}\", cs.get_model_label(), cs.get_effort_label())"),
        terminal_status_names_slash_and_clear: source.contains("родной TUI {plabel} работает в этой вкладке: / и /clear вводятся в нём."),
        journal_busy_without_addressed_question: source.contains("else if e.busy { \"running\"") && !source.contains("waiting-user-decision"),
    }
}

pub fn bind_main(source: &str) -> MainBinding {
    let open = function_body(source, "open_terminal_with_input");
    let send = function_body(source, "terminal_send_input");
    MainBinding {
        open_terminal_returns_while_one_terminal_exists: open.is_some_and(|body| body.contains("if self.terminal.is_some()") && body.contains("return;")),
        foreign_session_input_rejected: send.is_some_and(|body| body.contains("active_session.as_deref() != Some(terminal.session_id.as_str())")),
    }
}

pub fn bind_slint(source: &str) -> SlintBinding {
    SlintBinding { menu_describes_slash_and_clear: source.contains("его меню / и /clear") }
}

pub fn divergences(r4: &R4Binding, main: &MainBinding, slint: &SlintBinding) -> Vec<Divergence> {
    let mut found = Vec::new();
    if r4.unknown_context_becomes_zero {
        found.push(Divergence { owner: "d4-observation", item: "context-none", path: "window/src/r4.rs", production: "unknown context is written as 0.0", required: "None stays unknown; Some(0) may show 0" });
    }
    if r4.head_meta_from_composer_labels {
        found.push(Divergence { owner: "d4-observation", item: "head-meta", path: "window/src/r4.rs", production: "turn head uses the current composer model and effort", required: "history uses only that answer's receipt; a missing side is unknown or omitted" });
    }
    if r4.terminal_status_names_slash_and_clear || slint.menu_describes_slash_and_clear {
        found.push(Divergence { owner: "d4-observation", item: "terminal-wording", path: "window/src/r4.rs and window/r4/ui/app.slint", production: "user text presents the terminal as slash and /clear", required: "commands, keys and dialogs of the attached CLI, plus return to chat; an unavailable carrier stays unavailable" });
    }
    if r4.journal_busy_without_addressed_question {
        found.push(Divergence { owner: "d4-observation", item: "journal-waiting", path: "window/src/r4.rs", production: "journal state follows busy or terminal liveness", required: "waiting-user-decision requires an addressed question and the rightful owner" });
    }
    if main.open_terminal_returns_while_one_terminal_exists {
        found.push(Divergence { owner: "d4-observation", item: "open-b-while-a", path: "window/src/main.rs", production: "open_terminal_with_input returns when one terminal already exists", required: "B opens its own TUI in the same project while A keeps PTY, history and question; a foreign input guard is not that opening" });
    }
    found
}

fn function_body<'a>(source: &'a str, name: &str) -> Option<&'a str> {
    let marker = format!("fn {name}");
    let start = source.find(&marker)?;
    let rest = &source[start..];
    let after_signature = rest.find('\n')? + 1;
    let tail = &rest[after_signature..];
    let end = tail.find("\n    fn ").unwrap_or(tail.len());
    Some(&rest[..after_signature + end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binder_accepts_the_required_shape_and_names_the_old_shape() {
        let fixed = "fn draw() {\n    cs.set_context_known(false);\n}\n";
        let broken = "fn draw() {\n    cs.set_context(if ui.get_context_known() { ui.get_context() } else { 0.0 });\n    let head_meta = format!(\"{} · {}\", cs.get_model_label(), cs.get_effort_label());\n    let status = format!(\"родной TUI {plabel} работает в этой вкладке: / и /clear вводятся в нём.\");\n    let state = if e.terminal_background { \"background\" } else if e.busy { \"running\" } else { \"open\" };\n}\n";
        assert!(!bind_r4(fixed).unknown_context_becomes_zero);
        let bound = bind_r4(broken);
        assert!(bound.unknown_context_becomes_zero);
        assert!(bound.head_meta_from_composer_labels);
        assert!(bound.terminal_status_names_slash_and_clear);
        assert!(bound.journal_busy_without_addressed_question);
        let slint = "detail: \"его меню / и /clear\"";
        assert!(bind_slint(slint).menu_describes_slash_and_clear);
        assert!(!bind_slint("Команды, клавиши и диалоги Codex доступны в этой вкладке.").menu_describes_slash_and_clear);
    }

    #[test]
    fn binder_separates_the_foreign_input_guard_from_opening_b() {
        let source = "\
    fn open_terminal_with_input(&mut self, initial_input: Option<String>) {
        if self.terminal.is_some() {
            self.terminal_open = true;
            return;
        }
    }
    fn terminal_send_input(&mut self, text: &str) -> bool {
        if self.state.active_session.as_deref() != Some(terminal.session_id.as_str()) {
            return false;
        }
        true
    }
    fn unrelated(&self) {}
";
        let bound = bind_main(source);
        assert!(bound.open_terminal_returns_while_one_terminal_exists);
        assert!(bound.foreign_session_input_rejected);
        let kept = "\
    fn open_terminal_with_input(&mut self, initial_input: Option<String>) {
        self.open_distinct_session_terminal(initial_input);
    }
    fn terminal_send_input(&mut self, text: &str) -> bool {
        if self.state.active_session.as_deref() != Some(terminal.session_id.as_str()) {
            return false;
        }
        true
    }
    fn unrelated(&self) {}
";
        let bound = bind_main(kept);
        assert!(!bound.open_terminal_returns_while_one_terminal_exists);
        assert!(bound.foreign_session_input_rejected);
        assert!(divergences(&bind_r4(""), &bound, &bind_slint("")).is_empty());
    }
}
