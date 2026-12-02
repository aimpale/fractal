//! Conditional hot hint for one registered command failure.
//!
//! The hint is a projection of an existing tool event. `HotHint.event_id` is
//! that event's `source_event_id`, the same id `after_turn` already stores.
//! It is not a second event and not a model report.
//!
//! D4 renders `HotHint` (`FR-G2-HOT-HINT-20261119-r1`). The delivery caller is
//! `fractal_execution::memory::AutomaticMemory::hot_hint_before_action`, which
//! must run before the next matching command. `before_send` uses the same
//! selection only when the next user text already contains the exact command
//! line and the exact cause line. The scoped Codex PostToolUse consumer reads
//! the active basis again inside the current native turn.

use crate::{ObservedTerminal, ToolObservation, observed_terminal};
use serde::{Deserialize, Serialize};

pub const HOT_SCHEMA: &str = "FR-G2-HOT-HINT-20261119-r1";
pub const CONDITION: &str = "same command, same cwd, same cause, active basis";
pub const EXCEPTION: &str =
    "another cwd, another cause, withdrawn or stale basis, unknown outcome";

const MAX_COMMAND_CHARS: usize = 240;
const MAX_CWD_CHARS: usize = 240;
const MAX_CAUSE_CHARS: usize = 180;
const MIN_CAUSE_CHARS: usize = 12;
const MAX_CONDITIONS_CHARS: usize = 600;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotHint {
    pub schema: String,
    pub event_id: String,
    pub revision: i64,
    pub command: String,
    pub cwd: String,
    pub cause: String,
    pub condition: String,
    pub exception: String,
    pub outcome: String,
    pub why_selected: String,
    pub text: String,
}

/// The next supported action the caller is about to run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NextAction {
    pub command: String,
    pub cwd: String,
    pub cause: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HotFacts {
    pub command: String,
    pub cwd: String,
    pub cause: String,
    pub condition: String,
    pub exception: String,
    pub outcome: String,
    pub remedy: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HotDraft {
    pub command: String,
    pub cause: String,
    pub source_event_id: String,
    pub remedy: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct HotPlan {
    pub drafts: Vec<HotDraft>,
    pub retire: Vec<String>,
}

pub fn normalize_cwd(path: &str) -> String {
    let mut text = path.trim().replace('/', "\\");
    if let Some(rest) = text.strip_prefix("\\\\?\\") {
        text = rest.to_string();
    }
    if text.len() > 3 {
        text = text.trim_end_matches('\\').to_string();
    }
    text.to_lowercase()
}

pub(crate) fn plan(tools: &[ToolObservation]) -> HotPlan {
    let mut latest: Vec<(String, usize)> = Vec::new();
    for (index, tool) in tools.iter().enumerate() {
        let command = tool.command.trim();
        if command.is_empty() || command.chars().count() > MAX_COMMAND_CHARS {
            continue;
        }
        let terminal = observed_terminal(tool);
        if terminal != ObservedTerminal::Success && terminal != ObservedTerminal::Failure {
            continue;
        }
        if let Some(slot) = latest.iter_mut().find(|(name, _)| name == command) {
            slot.1 = index;
        } else {
            latest.push((command.to_string(), index));
        }
    }
    let mut plan = HotPlan::default();
    for (command, index) in latest {
        match observed_terminal(&tools[index]) {
            ObservedTerminal::Success => plan.retire.push(command),
            ObservedTerminal::Failure => {
                if let Some(draft) = draft_from(tools, index, command) {
                    plan.drafts.push(draft);
                }
            }
            _ => {}
        }
    }
    plan
}

fn draft_from(tools: &[ToolObservation], index: usize, command: String) -> Option<HotDraft> {
    let tool = &tools[index];
    let cause = distinct_cause(tool)?;
    let source = tool.source_event_id.trim();
    if source.is_empty() || source.chars().count() > 300 {
        return None;
    }
    let remedy = tools.iter().skip(index + 1).find_map(|later| {
        let later_command = later.command.trim();
        if later_command.is_empty()
            || later_command == command
            || later_command.chars().count() > MAX_COMMAND_CHARS
        {
            return None;
        }
        (observed_terminal(later) == ObservedTerminal::Success).then(|| later_command.to_string())
    });
    Some(HotDraft {
        command,
        cause,
        source_event_id: source.to_string(),
        remedy,
    })
}

pub(crate) fn distinct_cause(tool: &ToolObservation) -> Option<String> {
    if let Some(signature) = one_line(tool.error_signature.trim()) {
        if is_distinct(&signature) {
            return Some(signature);
        }
    }
    hot_cause_from_output(&tool.output)
}

/// The same distinctive terminal error used when storing a technical case.
pub fn hot_cause_from_output(output: &str) -> Option<String> {
    output.lines().map(str::trim).find_map(|line| {
        let line = one_line(line)?;
        let lower = line.to_lowercase();
        if is_distinct(&line) && (lower.contains("error:") || lower.contains("exception:")) {
            Some(line)
        } else {
            None
        }
    })
}

fn one_line(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() || text.chars().any(|ch| ch == '\n' || ch == '\r') {
        None
    } else {
        Some(text.to_string())
    }
}

fn is_distinct(text: &str) -> bool {
    let count = text.chars().count();
    if !(MIN_CAUSE_CHARS..=MAX_CAUSE_CHARS).contains(&count) || text.chars().any(char::is_control) {
        return false;
    }
    let lower = text.to_lowercase();
    !matches!(
        lower.as_str(),
        "nonzero-exit" | "nonzero exit" | "process failed" | "command failed" | "tool failed"
    )
}

pub(crate) fn encode(command: &str, cwd: &str, cause: &str, remedy: Option<&str>) -> Option<String> {
    let cwd = cwd.trim();
    if normalize_cwd(cwd).is_empty() || cwd.chars().count() > MAX_CWD_CHARS {
        return None;
    }
    let with_remedy = encode_fields(command, cwd, cause, remedy.unwrap_or(""));
    if encoded_ok(&with_remedy) {
        return Some(with_remedy);
    }
    let bare = encode_fields(command, cwd, cause, "");
    encoded_ok(&bare).then_some(bare)
}

fn encode_fields(command: &str, cwd: &str, cause: &str, remedy: &str) -> String {
    format!(
        "hot:v1|c={}|w={}|k={}|n={}|x={}|o=failure|r={}",
        enc(command),
        enc(cwd),
        enc(cause),
        enc(CONDITION),
        enc(EXCEPTION),
        enc(remedy)
    )
}

fn encoded_ok(text: &str) -> bool {
    text.chars().count() <= MAX_CONDITIONS_CHARS && parse_hot(text).is_some()
}

pub(crate) fn parse_hot(text: &str) -> Option<HotFacts> {
    let mut parts = text.split('|');
    if parts.next()? != "hot:v1" {
        return None;
    }
    let command = field(parts.next()?, "c")?;
    let cwd = field(parts.next()?, "w")?;
    let cause = field(parts.next()?, "k")?;
    let condition = field(parts.next()?, "n")?;
    let exception = field(parts.next()?, "x")?;
    let outcome = field(parts.next()?, "o")?;
    let remedy = field(parts.next()?, "r")?;
    if parts.next().is_some()
        || command.is_empty()
        || command.chars().count() > MAX_COMMAND_CHARS
        || cwd.chars().count() > MAX_CWD_CHARS
        || normalize_cwd(&cwd).is_empty()
        || !is_distinct(&cause)
        || condition != CONDITION
        || exception != EXCEPTION
        || outcome != "failure"
    {
        return None;
    }
    let remedy = if remedy.is_empty() { None } else { Some(remedy) };
    Some(HotFacts {
        command,
        cwd,
        cause,
        condition,
        exception,
        outcome,
        remedy,
    })
}

pub(crate) fn dedup_key(facts: &HotFacts) -> String {
    format!(
        "hot\u{1f}{}\u{1f}{}\u{1f}{}",
        facts.command,
        normalize_cwd(&facts.cwd),
        facts.cause
    )
}

pub(crate) fn select(facts: &HotFacts, event_id: &str, revision: i64, action: &NextAction) -> Option<HotHint> {
    let command = action.command.trim();
    let cause = action.cause.trim();
    if event_id.trim().is_empty()
        || revision < 1
        || command.is_empty()
        || cause.is_empty()
        || facts.command != command
        || facts.cause != cause
        || facts.outcome != "failure"
        || normalize_cwd(&facts.cwd).is_empty()
        || normalize_cwd(&facts.cwd) != normalize_cwd(&action.cwd)
    {
        return None;
    }
    Some(render(facts, event_id, revision))
}

pub(crate) fn exact_lines(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    for line in text.lines().take(48) {
        let line = line.trim();
        if line.is_empty() || line.chars().count() > MAX_COMMAND_CHARS.max(MAX_CAUSE_CHARS) {
            continue;
        }
        lines.push(line.to_string());
    }
    lines
}

fn render(facts: &HotFacts, event_id: &str, revision: i64) -> HotHint {
    let mut text = format!(
        "In {}, `{}` failed ({}). Only this command, cwd, and cause. Event {}.",
        facts.cwd, facts.command, facts.cause, event_id
    );
    if let Some(remedy) = &facts.remedy {
        text.push_str(&format!(" Later `{remedy}` exited 0 in this cwd."));
    }
    HotHint {
        schema: HOT_SCHEMA.to_string(),
        event_id: event_id.to_string(),
        revision,
        command: facts.command.clone(),
        cwd: facts.cwd.clone(),
        cause: facts.cause.clone(),
        condition: facts.condition.clone(),
        exception: facts.exception.clone(),
        outcome: facts.outcome.clone(),
        why_selected: format!(
            "command, cwd, and cause match registered failure {event_id} revision {revision}; basis is active"
        ),
        text,
    }
}

fn field(part: &str, key: &str) -> Option<String> {
    let rest = part.strip_prefix(&format!("{key}="))?;
    dec(rest)
}

fn enc(value: &str) -> String {
    let mut out = String::new();
    for &byte in value.as_bytes() {
        if matches!(byte, b'%' | b'|' | b'\n' | b'\r') || !(0x20..=0x7e).contains(&byte) {
            out.push_str(&format!("%{byte:02X}"));
        } else {
            out.push(byte as char);
        }
    }
    out
}

fn dec(value: &str) -> Option<String> {
    let chars: Vec<char> = value.chars().collect();
    let mut bytes = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '%' {
            if index + 2 >= chars.len() {
                return None;
            }
            let hex: String = chars[index + 1..index + 3].iter().collect();
            bytes.push(u8::from_str_radix(&hex, 16).ok()?);
            index += 3;
        } else {
            let mut buf = [0u8; 4];
            let encoded = chars[index].encode_utf8(&mut buf);
            if encoded.len() != 1 {
                return None;
            }
            bytes.push(encoded.as_bytes()[0]);
            index += 1;
        }
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(command: &str, success: bool, exit_code: Option<i32>, output: &str, event: &str) -> ToolObservation {
        ToolObservation {
            id: event.into(),
            tool: "shell".into(),
            command: command.into(),
            success,
            exit_code,
            output: output.into(),
            source_event_id: event.into(),
            ..Default::default()
        }
    }

    #[test]
    fn pytest_line_is_a_distinct_cause_and_other_cwd_does_not_match() {
        let cause = "ModuleNotFoundError: No module named 'pytest'";
        let failed = tool("python -m pytest tests/test_app.py", false, Some(1), cause, "attempt/tool/call-1");
        assert_eq!(distinct_cause(&failed).as_deref(), Some(cause));
        let fixed = tool("py -3 -m pytest tests/test_app.py", true, Some(0), "", "attempt/tool/call-2");
        let plan = plan(&[failed, fixed]);
        assert_eq!(plan.drafts.len(), 1);
        assert_eq!(plan.drafts[0].source_event_id, "attempt/tool/call-1");
        assert_eq!(plan.drafts[0].remedy.as_deref(), Some("py -3 -m pytest tests/test_app.py"));
        assert_eq!(plan.retire, vec!["py -3 -m pytest tests/test_app.py".to_string()]);
        let encoded = encode(
            &plan.drafts[0].command,
            "C:\\work\\checkout-a\\",
            &plan.drafts[0].cause,
            plan.drafts[0].remedy.as_deref(),
        )
        .unwrap();
        let facts = parse_hot(&encoded).unwrap();
        let action = NextAction {
            command: "python -m pytest tests/test_app.py".into(),
            cwd: "c:/work/checkout-a".into(),
            cause: cause.into(),
        };
        let hint = select(&facts, "attempt/tool/call-1", 1, &action).unwrap();
        assert_eq!(hint.event_id, "attempt/tool/call-1");
        assert_eq!(hint.schema, HOT_SCHEMA);
        assert!(hint.text.contains(cause));
        let other = NextAction {
            cwd: "C:\\work\\checkout-b".into(),
            ..action.clone()
        };
        assert!(select(&facts, "attempt/tool/call-1", 1, &other).is_none());
        let other_cause = NextAction {
            cause: "ModuleNotFoundError: No module named 'pytest_cov'".into(),
            ..action
        };
        assert!(select(&facts, "attempt/tool/call-1", 1, &other_cause).is_none());
    }

    #[test]
    fn unknown_and_same_command_success_do_not_become_a_hint() {
        let unknown = tool("python -m pytest tests/test_app.py", false, None, "ModuleNotFoundError: No module named 'pytest'", "e1");
        assert!(plan(&[unknown]).drafts.is_empty());
        let failed = tool("python -m pytest tests/test_app.py", false, Some(1), "ModuleNotFoundError: No module named 'pytest'", "e1");
        let succeeded = tool("python -m pytest tests/test_app.py", true, Some(0), "", "e2");
        let plan = plan(&[failed, succeeded]);
        assert!(plan.drafts.is_empty());
        assert_eq!(plan.retire, vec!["python -m pytest tests/test_app.py".to_string()]);
    }
}
