//! Project-local conditional command recovery.
//!
//! This is one observed Python-script route, not a shell runtime. A procedure
//! is stored only when a real failure and a later success differ by exactly one
//! option. Recall still has to see the program, the script token, and the exact
//! error line. Nested tool outcomes are judged only from the observation's own
//! exit and output.
//!
//! Limits, deliberately:
//! - Program identity is `py` or `python` with an optional numeric version and
//!   an optional `w` suffix. A bare name and `name.exe` match. A path is a
//!   different identity from a bare name. `python` and `python3` do not match.
//! - The script token must end in `.py` and be identical on both commands.
//!   `-c` and `-m` are rejected. Interpreter flags must be unchanged. Known
//!   flags are `-B -E -I -O -OO -P -q -s -S -u -v -x -b -d` and valued `-W`/`-X`.
//!   An unknown interpreter flag rejects the pair. `py` may keep one `-3`/`-2`
//!   version flag.
//! - Script flags use `--name`, `--name=value`, `--name value`, `-x`, and
//!   `-x value`. A following token that does not start with `-` is the value.
//!   Clustered shorts and attached `-xvalue` are rejected. Path-like flag
//!   values are rejected so a filename is not stored as a stable option.
//! - Positional paths are slots. Identical non-path words stay required, so a
//!   subcommand is not dropped. More than one option change, a removed flag,
//!   or shell metacharacters reject the pair.
//! - An optional `cmd /c` prefix is stripped and is not itself a procedure.
//!   Pipes, chaining, redirection, substitution, and `%` expansion reject it.
//! - The explicit error must be one full output line of 24..=180 characters
//!   containing `Error:` or `Exception:`. A longer line is treated as truncated
//!   and is not stored. The next prompt must contain that line, not a paraphrase.
//! - Nested outcome objects use only `rc`, `returncode`, `exitCode`,
//!   `exit_code`, `isError`, `is_error`, and `status`. Data JSON without those
//!   keys is ignored. A nonzero wrapper exit cannot be promoted by nested JSON.
//!   Missing exit code is unknown. No other provider field is read.

use crate::{MemoryItem, ToolObservation};

const NO_VALUE_FLAGS: &[&str] = &[
    "-B", "-E", "-I", "-O", "-OO", "-P", "-b", "-d", "-q", "-s", "-S", "-u", "-v", "-x",
];
const VALUED_FLAGS: &[&str] = &["-W", "-X"];
const MAX_ARGV: usize = 64;
const MAX_COMMAND_CHARS: usize = 2_000;
const MIN_ERROR_CHARS: usize = 24;
const MAX_ERROR_CHARS: usize = 180;
const MAX_CONDITIONS_CHARS: usize = 600;

const NOT_CAUSAL: &str = "This is an observed conditional recovery for this project only. It is not a causal or universal law and it is not permission to act.";
const NOT_PROOF: &str = "A later successful command does not by itself prove this remedy.";
const CONTRAINDICATIONS: &str = "Contraindications: different program or operation; different or missing explicit error; removed or changed interpreter or security flags; extra unknown arguments; shell redirection, chaining, or substitution; partial, nested, or unknown results; revoked, corrected, superseded, or restored-without-basis source.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObservedTerminal {
    Success,
    Failure,
    Partial,
    Unknown,
}

impl ObservedTerminal {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failure => "failure",
            Self::Partial => "partial",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Arg {
    Flag { name: String, value: Option<String> },
    Positional(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Atom {
    Remedy { name: String, value: Option<String>, before: Option<Option<String>> },
    Fixed { name: String, value: Option<String> },
    Word(String),
    Slot,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Invocation {
    identity: String,
    interpreter: Vec<String>,
    script: String,
    args: Vec<Arg>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Procedure {
    program: String,
    operation: String,
    error: String,
    interpreter: Vec<String>,
    atoms: Vec<Atom>,
    examples: Vec<String>,
}

pub(crate) struct ProcedureLesson {
    pub title: String,
    pub body: String,
    pub conditions: String,
    pub tags: String,
}

pub(crate) enum PairCapture {
    Procedure(ProcedureLesson),
    Loose,
    Reject,
}

pub fn observed_terminal(obs: &ToolObservation) -> ObservedTerminal {
    let nested = nested_outcome(&obs.output);
    if obs.exit_code.is_some_and(|code| code != 0) {
        return ObservedTerminal::Failure;
    }
    if obs.exit_code == Some(0) && !obs.success {
        return ObservedTerminal::Unknown;
    }
    if obs.exit_code != Some(0) || !obs.success {
        return if nested == Some(Nested::Failure) {
            ObservedTerminal::Failure
        } else {
            ObservedTerminal::Unknown
        };
    }
    match nested {
        None | Some(Nested::Success) => ObservedTerminal::Success,
        Some(Nested::Failure) => ObservedTerminal::Failure,
        Some(Nested::Partial) => ObservedTerminal::Partial,
        Some(Nested::Unknown) => ObservedTerminal::Unknown,
    }
}

pub(crate) fn pair_capture(failure: &ToolObservation, remedy: &ToolObservation) -> PairCapture {
    if !route_is_python(&failure.command) && !route_is_python(&remedy.command) {
        return PairCapture::Loose;
    }
    let Some(error) = explicit_error_line(&failure.output) else {
        return PairCapture::Reject;
    };
    let (Some(left), Some(right)) = (parse_invocation(&failure.command), parse_invocation(&remedy.command)) else {
        return PairCapture::Reject;
    };
    if left.identity != right.identity || left.script != right.script || left.interpreter != right.interpreter {
        return PairCapture::Reject;
    }
    let Some(atoms) = diff_args(&left.args, &right.args) else {
        return PairCapture::Reject;
    };
    let examples = left
        .args
        .iter()
        .filter_map(|arg| match arg {
            Arg::Positional(value) if path_like(value) => Some(value.clone()),
            _ => None,
        })
        .collect();
    let procedure = Procedure {
        program: left.identity,
        operation: left.script,
        error,
        interpreter: left.interpreter,
        atoms,
        examples,
    };
    let Some(conditions) = encode_procedure(&procedure) else {
        return PairCapture::Reject;
    };
    let Some(parsed) = parse_procedure(&conditions) else {
        return PairCapture::Reject;
    };
    let body = procedure_text(&parsed);
    let title = format!("Conditional recovery: {} {}", parsed.program, parsed.operation);
    if title.chars().count() > super::MAX_TITLE_CHARS
        || body.chars().count() > super::MAX_BODY_CHARS
        || super::clean_text(&body, super::MAX_BODY_CHARS) != body
        || super::clean_text(&title, super::MAX_TITLE_CHARS) != title
    {
        return PairCapture::Reject;
    }
    PairCapture::Procedure(ProcedureLesson {
        title,
        body,
        conditions,
        tags: "tool,recovery,procedure".into(),
    })
}

pub(crate) fn deliver_item(item: &MemoryItem, query: &str) -> bool {
    if !item.conditions.starts_with("proc:v1|") {
        return true;
    }
    let Some(procedure) = parse_procedure(&item.conditions) else {
        return false;
    };
    if item.evidence != "verified_tool" || item.source_kind != "tool_result" || item.scope != "project" {
        return false;
    }
    applicable(&procedure, query)
}


pub(crate) fn render_procedure(item: &MemoryItem) -> Option<String> {
    if item.evidence != "verified_tool" || item.source_kind != "tool_result" || item.scope != "project" {
        return None;
    }
    let procedure = parse_procedure(&item.conditions)?;
    Some(format!(
        "\n[{} v{} | {} | {} | evidence={}]\n{}",
        item.id, item.revision, item.scope, item.kind, item.evidence, procedure_text(&procedure)
    ))
}

pub(crate) fn command_applies(conditions: &str, command: &str) -> bool {
    let Some(procedure) = parse_procedure(conditions) else {
        return false;
    };
    let Some(invocation) = parse_invocation(command) else {
        return false;
    };
    invocation.identity == procedure.program
        && invocation.script == procedure.operation
        && invocation.interpreter == procedure.interpreter
        && args_match(&procedure.atoms, &invocation.args)
}


pub(crate) fn application_evidence(tool: &ToolObservation, memory: &str, revision: i64) -> Option<String> {
    let event = tool.source_event_id.trim();
    if event.is_empty() || event.chars().count() > 200 {
        return None;
    }
    // The action payload lives in lifecycle-controlled events. No duplicate
    // command or content-derived digest survives forgetting that action.
    let evidence = serde_json::json!({
        "v": 1, "memory": memory, "revision": revision, "event": event,
        "exit": tool.exit_code, "terminal": "success", "useful": null,
    }).to_string();
    (evidence.chars().count() <= 400 && super::safe_text(&evidence, 400) == evidence).then_some(evidence)
}

fn applicable(procedure: &Procedure, query: &str) -> bool {
    has_exact_phrase(query, &procedure.error) && query.lines().any(|line| {
        let Some(invocation) = parse_invocation(line.trim().trim_matches('`')) else { return false; };
        invocation.identity == procedure.program && invocation.script == procedure.operation
            && invocation.interpreter == procedure.interpreter
            && baseline_matches(&procedure.atoms, &invocation.args)
    })
}

fn baseline_matches(atoms: &[Atom], args: &[Arg]) -> bool {
    args_match(&baseline_atoms(atoms), args)
}

fn baseline_atoms(atoms: &[Atom]) -> Vec<Atom> {
    atoms.iter().filter_map(|atom| match atom {
        Atom::Remedy { name, before: Some(value), .. } => Some(Atom::Fixed { name: name.clone(), value: value.clone() }),
        Atom::Remedy { before: None, .. } => None,
        other => Some(other.clone()),
    }).collect()
}


fn has_exact_phrase(query: &str, phrase: &str) -> bool {
    !phrase.is_empty() && !phrase.chars().any(char::is_control)
        && query.lines().any(|line| line.trim() == phrase)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Nested {
    Success,
    Failure,
    Partial,
    Unknown,
}


fn nested_outcome(output: &str) -> Option<Nested> {
    let text = output.trim();
    let mut found = Vec::new();
    let mut budget = 256usize;
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(text) {
        push_outcome(&value, &mut found, 0, &mut budget);
    } else {
        for line in text.lines().map(str::trim) {
            match serde_json::from_str::<serde_json::Value>(line) {
                Ok(value) => push_outcome(&value, &mut found, 0, &mut budget),
                Err(_) if line.starts_with('{') || line.starts_with('[') => found.push(Nested::Unknown),
                Err(_) => {},
            }
        }
    }
    let first = *found.first()?;
    Some(if found.iter().all(|item| *item == first) { first } else { Nested::Unknown })
}

fn push_outcome(value: &serde_json::Value, found: &mut Vec<Nested>, depth: usize, budget: &mut usize) {
    if depth > 16 || *budget == 0 {
        found.push(Nested::Unknown);
        return;
    }
    *budget -= 1;
    match value {
        serde_json::Value::Array(items) => {
            for item in items { push_outcome(item, found, depth + 1, budget); }
        }
        serde_json::Value::Object(object) => {
            if let Some(outcome) = classify_object(object) { found.push(outcome); }
            for child in object.values() { push_outcome(child, found, depth + 1, budget); }
        }
        _ => {},
    }
}

fn classify_object(object: &serde_json::Map<String, serde_json::Value>) -> Option<Nested> {
    let keys = ["rc", "returncode", "exitCode", "exit_code", "isError", "is_error", "status"];
    if !keys.iter().any(|key| object.contains_key(*key)) {
        return None;
    }
    let mut rc = None;
    for key in ["rc", "returncode", "exitCode", "exit_code"] {
        if let Some(value) = object.get(key) {
            let Some(code) = value.as_i64() else {
                return Some(Nested::Unknown);
            };
            if rc.is_some_and(|previous| previous != code) {
                return Some(Nested::Unknown);
            }
            rc = Some(code);
        }
    }
    let mut is_error = None;
    for key in ["isError", "is_error"] {
        if let Some(value) = object.get(key) {
            let Some(flag) = value.as_bool() else {
                return Some(Nested::Unknown);
            };
            if is_error.is_some_and(|previous| previous != flag) {
                return Some(Nested::Unknown);
            }
            is_error = Some(flag);
        }
    }
    let status = if let Some(value) = object.get("status") {
        let Some(status) = value.as_str() else { return Some(Nested::Unknown); };
        Some(status.to_ascii_lowercase())
    } else {
        None
    };
    if is_error == Some(true) || rc.is_some_and(|code| code != 0) || status.as_deref().is_some_and(failed_status) {
        return Some(Nested::Failure);
    }
    if status.as_deref().is_some_and(partial_status) {
        return Some(Nested::Partial);
    }
    if status.as_deref().is_some_and(unknown_status) {
        return Some(Nested::Unknown);
    }
    if let Some(status) = status.as_deref() {
        if !success_status(status) {
            return Some(Nested::Unknown);
        }
    }
    if rc == Some(0) && is_error != Some(true) {
        return Some(Nested::Success);
    }
    if status.as_deref().is_some_and(success_status) && is_error != Some(true) {
        return Some(Nested::Success);
    }
    Some(Nested::Unknown)
}

fn failed_status(status: &str) -> bool {
    matches!(status, "failed" | "failure" | "error")
}
fn partial_status(status: &str) -> bool {
    matches!(status, "partial" | "incomplete")
}
fn unknown_status(status: &str) -> bool {
    matches!(status, "unknown" | "ambiguous")
}
fn success_status(status: &str) -> bool {
    matches!(status, "completed" | "complete" | "success" | "ok" | "succeeded")
}

fn explicit_error_line(output: &str) -> Option<String> {
    let mut found = None;
    for line in output.lines() {
        let line = line.trim();
        if is_explicit_error(line) {
            found = Some(line.to_string());
        }
    }
    let line = found?;
    let count = line.chars().count();
    if !(MIN_ERROR_CHARS..=MAX_ERROR_CHARS).contains(&count) || line.chars().any(|ch| ch.is_control()) {
        return None;
    }
    Some(line)
}

fn is_explicit_error(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    if !(line.contains("Error:") || line.contains("Exception:") || lower.contains("error:")) {
        return false;
    }
    let Some((_, detail)) = line.split_once(':') else {
        return false;
    };
    detail.trim().chars().count() >= 8
        && !matches!(lower.as_str(), "error:" | "error" | "failed" | "failure" | "exception:" | "ошибка" | "ошибка:")
}


fn route_is_python(command: &str) -> bool {
    command_argv(command).and_then(|argv| argv.first().and_then(|token| program_identity(token))).is_some()
        || command.split_whitespace().any(|token| program_identity(token.trim_matches(['\'', '"'])).is_some())
}

// Codex commandExecution can report the native PowerShell launch envelope.
// Only one literal -Command body with known non-semantic startup flags is
// unwrapped; its contents still pass the same strict invocation parser.
fn shell_body(command: &str) -> Option<&str> {
    let command = command.trim();
    let (program, mut rest) = if command.starts_with(['\'', '"']) {
        let quote = command.chars().next()?;
        let end = command[1..].find(quote)? + 1;
        (&command[1..end], command[end + 1..].trim_start())
    } else {
        let end = command.find(char::is_whitespace).unwrap_or(command.len());
        (&command[..end], command[end..].trim_start())
    };
    if !matches!(basename(program).to_ascii_lowercase().as_str(), "powershell" | "powershell.exe" | "pwsh" | "pwsh.exe") {
        return Some(command);
    }
    loop {
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let flag = &rest[..end];
        rest = rest[end..].trim_start();
        if flag.eq_ignore_ascii_case("-Command") || flag.eq_ignore_ascii_case("-c") {
            if rest.is_empty() { return None; }
            if rest.starts_with(['\'', '"']) {
                let quote = rest.chars().next()?;
                if !rest.ends_with(quote) || rest.len() < 2 { return None; }
                let body = &rest[1..rest.len()-1];
                // Embedded matching shell quote would require interpreting a
                // second layer of escaping/concatenation, outside this route.
                if body.contains(quote) { return None; }
                return Some(body);
            }
            return Some(rest);
        }
        if !["-NoLogo", "-NoProfile", "-NonInteractive"].iter().any(|known| flag.eq_ignore_ascii_case(known)) {
            return None;
        }
    }
}

fn command_argv(command: &str) -> Option<Vec<String>> {
    let tokens = tokenize(shell_body(command)?)?;
    if tokens.len() >= 3 && is_cmd(&tokens[0]) && tokens[1].eq_ignore_ascii_case("/c") {
        if tokens.len() == 3 && tokens[2].contains(char::is_whitespace) { return tokenize(&tokens[2]); }
        return Some(tokens.into_iter().skip(2).collect());
    }
    Some(tokens)
}

fn tokenize(input: &str) -> Option<Vec<String>> {
    if input.chars().count() > MAX_COMMAND_CHARS {
        return None;
    }
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quoted = None;
    let mut in_token = false;
    for ch in input.chars() {
        if let Some(quote) = quoted {
            if ch == quote {
                quoted = None;
                continue;
            }
            if ch == '\\' || ch.is_control() || "&|;<>`$*?(){}!^%".contains(ch) {
                return None;
            }
            current.push(ch);
            continue;
        }
        match ch {
            '"' | '\'' => {
                quoted = Some(ch);
                in_token = true;
            }
            ch if ch.is_whitespace() => {
                if in_token {
                    if current.is_empty() {
                        return None;
                    }
                    out.push(std::mem::take(&mut current));
                    in_token = false;
                }
            }
            '&' | '|' | ';' | '<' | '>' | '`' | '$' | '*' | '?' | '(' | ')' | '{' | '}' | '!' | '^' | '%' => {
                return None;
            }
            _ => {
                in_token = true;
                current.push(ch);
            }
        }
    }
    if quoted.is_some() {
        return None;
    }
    if in_token {
        if current.is_empty() {
            return None;
        }
        out.push(current);
    }
    if out.is_empty() || out.len() > MAX_ARGV {
        return None;
    }
    Some(out)
}

fn parse_invocation(command: &str) -> Option<Invocation> {
    let argv = command_argv(command)?;
    let identity = program_identity(argv.first()?)?;
    let base = python_base(&identity);
    let mut index = 1;
    let mut interpreter = Vec::new();
    if base == "py" {
        if let Some(flag) = argv.get(index) {
            if is_py_version(flag) {
                interpreter.push(flag.clone());
                index += 1;
            }
        }
    }
    while index < argv.len() && argv[index].starts_with('-') {
        let flag = &argv[index];
        if NO_VALUE_FLAGS.contains(&flag.as_str()) {
            interpreter.push(flag.clone());
            index += 1;
            continue;
        }
        if VALUED_FLAGS.contains(&flag.as_str()) {
            let value = argv.get(index + 1)?;
            if value.starts_with('-') {
                return None;
            }
            interpreter.push(flag.clone());
            interpreter.push(value.clone());
            index += 2;
            continue;
        }
        return None;
    }
    if interpreter.len() > 16 {
        return None;
    }
    let script = argv.get(index)?.clone();
    if !script.to_ascii_lowercase().ends_with(".py") || script.chars().any(char::is_whitespace) {
        return None;
    }
    let args = parse_script_args(&argv[index + 1..])?;
    Some(Invocation { identity, interpreter, script, args })
}

fn parse_script_args(argv: &[String]) -> Option<Vec<Arg>> {
    let mut out = Vec::new();
    let mut index = 0;
    while index < argv.len() {
        let token = &argv[index];
        if token == "--" || token == "-" {
            return None;
        }
        if let Some(name) = token.strip_prefix("--") {
            if name.is_empty() {
                return None;
            }
            if let Some((name, value)) = name.split_once('=') {
                if name.is_empty() || value.is_empty() {
                    return None;
                }
                out.push(Arg::Flag { name: format!("--{name}"), value: Some(value.to_string()) });
                index += 1;
                continue;
            }
            if let Some(next) = argv.get(index + 1) {
                if !next.starts_with('-') {
                    out.push(Arg::Flag { name: format!("--{name}"), value: Some(next.clone()) });
                    index += 2;
                    continue;
                }
            }
            out.push(Arg::Flag { name: format!("--{name}"), value: None });
            index += 1;
            continue;
        }
        if let Some(rest) = token.strip_prefix('-') {
            if rest.len() != 1 || !rest.chars().next()?.is_ascii_alphanumeric() {
                return None;
            }
            let name = format!("-{rest}");
            if let Some(next) = argv.get(index + 1) {
                if !next.starts_with('-') {
                    out.push(Arg::Flag { name, value: Some(next.clone()) });
                    index += 2;
                    continue;
                }
            }
            out.push(Arg::Flag { name, value: None });
            index += 1;
            continue;
        }
        out.push(Arg::Positional(token.clone()));
        index += 1;
    }
    Some(out)
}

fn diff_args(failure: &[Arg], remedy: &[Arg]) -> Option<Vec<Atom>> {
    let mut failure_index = 0;
    let mut remedy_index = 0;
    let mut changes = 0;
    let mut atoms = Vec::new();
    while failure_index < failure.len() || remedy_index < remedy.len() {
        if failure_index < failure.len() && remedy_index < remedy.len() {
            match (&failure[failure_index], &remedy[remedy_index]) {
                (Arg::Positional(before), Arg::Positional(after)) => {
                    if before == after && path_like(before) {
                        atoms.push(Atom::Slot);
                        failure_index += 1;
                        remedy_index += 1;
                        continue;
                    }
                    if !path_like(before) && !path_like(after) && before == after {
                        atoms.push(Atom::Word(before.clone()));
                        failure_index += 1;
                        remedy_index += 1;
                        continue;
                    }
                    return None;
                }
                (Arg::Flag { name: before, value: before_value }, Arg::Flag { name: after, value: after_value })
                    if before == after && before_value == after_value =>
                {
                    if path_like_opt(before_value) {
                        return None;
                    }
                    atoms.push(Atom::Fixed { name: after.clone(), value: after_value.clone() });
                    failure_index += 1;
                    remedy_index += 1;
                    continue;
                }
                (Arg::Flag { name: before, value: before_value }, Arg::Flag { name: after, value: after_value })
                    if before == after && before_value != after_value =>
                {
                    if path_like_opt(before_value) || path_like_opt(after_value) {
                        return None;
                    }
                    changes += 1;
                    if changes > 1 {
                        return None;
                    }
                    atoms.push(Atom::Remedy { name: after.clone(), value: after_value.clone(), before: Some(before_value.clone()) });
                    failure_index += 1;
                    remedy_index += 1;
                    continue;
                }
                _ => {}
            }
        }
        if let Some(Arg::Flag { name, value }) = remedy.get(remedy_index) {
            if path_like_opt(value) {
                return None;
            }
            changes += 1;
            if changes > 1 {
                return None;
            }
            atoms.push(Atom::Remedy { name: name.clone(), value: value.clone(), before: None });
            remedy_index += 1;
            continue;
        }
        return None;
    }
    if changes != 1 || atoms.iter().filter(|atom| matches!(atom, Atom::Remedy { .. })).count() != 1 {
        return None;
    }
    Some(atoms)
}


fn args_match(atoms: &[Atom], args: &[Arg]) -> bool {
    atoms.len() == args.len() && atoms.iter().zip(args).all(|(atom, arg)| match (atom, arg) {
        (Atom::Slot, Arg::Positional(value)) => path_like(value),
        (Atom::Word(word), Arg::Positional(value)) => word == value,
        (Atom::Fixed { name, value }, Arg::Flag { name: actual, value: actual_value })
        | (Atom::Remedy { name, value, .. }, Arg::Flag { name: actual, value: actual_value }) => name == actual && value == actual_value,
        _ => false,
    })
}

// An unknown dotted word may be a version/mode, never assume it is a file.
// Only explicit relative path syntax is abstracted, with no parent traversal.
fn path_like(value: &str) -> bool {
    (value.contains('/') || value.contains('\\')) && !value.starts_with(['/', '\\'])
        && !value.contains(':') && value.split(['/', '\\']).enumerate().all(|(index, part)|
            !part.is_empty() && part != ".." && (part != "." || index == 0))
}

fn path_like_opt(value: &Option<String>) -> bool {
    value.as_deref().is_some_and(path_like)
}

fn program_identity(argv0: &str) -> Option<String> {
    if argv0.contains('/') || argv0.contains('\\') {
        let lower = argv0.to_ascii_lowercase();
        let base = python_base(&lower);
        return valid_python_identity(&base).then_some(lower);
    }
    let lower = argv0.to_ascii_lowercase();
    let identity = lower.strip_suffix(".exe").unwrap_or(&lower).to_string();
    valid_python_identity(&identity).then_some(identity)
}

fn python_base(identity: &str) -> String {
    let base = basename(identity).to_ascii_lowercase();
    base.strip_suffix(".exe").unwrap_or(&base).to_string()
}

fn valid_python_identity(identity: &str) -> bool {
    if identity == "py" {
        return true;
    }
    let Some(rest) = identity.strip_prefix("python") else {
        return false;
    };
    if rest.is_empty() || rest == "w" {
        return true;
    }
    let rest = rest.strip_suffix('w').unwrap_or(rest);
    if rest.is_empty() {
        return false;
    }
    let mut parts = rest.split('.');
    let Some(first) = parts.next() else {
        return false;
    };
    !first.is_empty()
        && first.chars().all(|ch| ch.is_ascii_digit())
        && parts.all(|part| !part.is_empty() && part.chars().all(|ch| ch.is_ascii_digit()))
}

fn is_py_version(token: &str) -> bool {
    let Some(rest) = token.strip_prefix('-') else {
        return false;
    };
    let mut parts = rest.split('.');
    let Some(major) = parts.next() else {
        return false;
    };
    (major == "2" || major == "3")
        && parts.all(|part| !part.is_empty() && part.chars().all(|ch| ch.is_ascii_digit()))
}

fn is_cmd(token: &str) -> bool {
    let base = basename(token).to_ascii_lowercase();
    base == "cmd" || base == "cmd.exe"
}

fn basename(token: &str) -> &str {
    token.rsplit(['/', '\\']).next().unwrap_or(token)
}

fn encode_procedure(procedure: &Procedure) -> Option<String> {
    let with_examples = encode_fields(procedure, true)?;
    if encoded_ok(&with_examples) {
        return Some(with_examples);
    }
    let without = encode_fields(procedure, false)?;
    encoded_ok(&without).then_some(without)
}

fn encode_fields(procedure: &Procedure, include_examples: bool) -> Option<String> {
    let examples = if include_examples { procedure.examples.join("\n") } else { String::new() };
    Some(format!(
        "proc:v1|p={}|o={}|e={}|i={}|a={}|x={}",
        enc(&procedure.program),
        enc(&procedure.operation),
        enc(&procedure.error),
        enc(&procedure.interpreter.join("\n")),
        enc(&encode_atoms(&procedure.atoms)),
        enc(&examples)
    ))
}

fn encoded_ok(text: &str) -> bool {
    text.chars().count() <= MAX_CONDITIONS_CHARS
        && super::safe_text(text, MAX_CONDITIONS_CHARS) == text
        && parse_procedure(text).is_some()
}

fn encode_atoms(atoms: &[Atom]) -> String {
    atoms
        .iter()
        .map(|atom| match atom {
            Atom::Remedy { name, value, before } => {
                let previous = match before { None => "-".to_string(), Some(None) => "+".to_string(), Some(Some(value)) => format!("={value}") };
                format!("R\t{name}\t{}\t{previous}", value.as_deref().unwrap_or(""))
            },
            Atom::Fixed { name, value } => format!("F\t{name}\t{}", value.as_deref().unwrap_or("")),
            Atom::Word(word) => format!("W\t{word}"),
            Atom::Slot => "S".into(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn parse_procedure(text: &str) -> Option<Procedure> {
    let mut parts = text.split('|');
    if parts.next()? != "proc:v1" {
        return None;
    }
    let program = field(parts.next()?, "p")?;
    let operation = field(parts.next()?, "o")?;
    let error = field(parts.next()?, "e")?;
    let interpreter = field(parts.next()?, "i")?;
    let atoms = field(parts.next()?, "a")?;
    let examples = field(parts.next()?, "x")?;
    if parts.next().is_some() || !valid_python_identity(&python_base(&program)) || operation.contains(char::is_whitespace) {
        return None;
    }
    if !operation.to_ascii_lowercase().ends_with(".py") || !is_explicit_error(&error) {
        return None;
    }
    if !(MIN_ERROR_CHARS..=MAX_ERROR_CHARS).contains(&error.chars().count()) {
        return None;
    }
    let interpreter: Vec<String> = if interpreter.is_empty() {
        Vec::new()
    } else {
        interpreter.split('\n').map(str::to_string).collect()
    };
    let atoms = decode_atoms(&atoms)?;
    let examples = if examples.is_empty() {
        Vec::new()
    } else {
        examples.split('\n').map(str::to_string).collect()
    };
    Some(Procedure { program, operation, error, interpreter, atoms, examples })
}

/// Examples describe a source occurrence, not another knowledge identity.
/// Keep critical values/case/order byte-exact; the FTS normalizer is not a
/// semantic equality operation for argv or explicit error conditions.
pub(crate) fn identity(conditions: &str) -> Option<String> {
    encode_fields(&parse_procedure(conditions)?, false)
}

fn field(part: &str, name: &str) -> Option<String> {
    dec(part.strip_prefix(&format!("{name}="))?)
}


fn decode_atoms(text: &str) -> Option<Vec<Atom>> {
    if text.is_empty() { return None; }
    let mut atoms = Vec::new();
    for line in text.split('\n') {
        let parts: Vec<_> = line.split('\t').collect();
        match parts.as_slice() {
            ["S"] => atoms.push(Atom::Slot),
            ["W", word] if !word.is_empty() => atoms.push(Atom::Word((*word).to_string())),
            [kind @ ("R" | "F"), name, value, rest @ ..] => {
                if !name.starts_with('-') || name.contains(char::is_whitespace) { return None; }
                let value = (!value.is_empty()).then(|| (*value).to_string());
                if path_like_opt(&value) { return None; }
                if *kind == "F" && rest.is_empty() {
                    atoms.push(Atom::Fixed { name: (*name).to_string(), value });
                } else if *kind == "R" && rest.len() == 1 {
                    let before = match rest[0] {
                        "-" => None, "+" => Some(None),
                        encoded if encoded.starts_with('=') && encoded.len() > 1 => Some(Some(encoded[1..].to_string())),
                        _ => return None,
                    };
                    if before.as_ref().is_some_and(path_like_opt) { return None; }
                    atoms.push(Atom::Remedy { name: (*name).to_string(), value, before });
                } else { return None; }
            }
            _ => return None,
        }
    }
    (atoms.len() <= 24 && atoms.iter().filter(|atom| matches!(atom, Atom::Remedy { .. })).count() == 1).then_some(atoms)
}

fn enc(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => out.push(byte as char),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn dec(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return None;
            }
            let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok()?;
            let value = u8::from_str_radix(hex, 16).ok()?;
            if value == 0 {
                return None;
            }
            out.push(value);
            index += 3;
        } else if matches!(bytes[index], b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~') {
            out.push(bytes[index]);
            index += 1;
        } else {
            return None;
        }
    }
    String::from_utf8(out).ok()
}

fn procedure_text(procedure: &Procedure) -> String {
    let mut fixed = Vec::new();
    let mut slots = 0usize;
    let mut remedy = String::new();
    for atom in &procedure.atoms {
        match atom {
            Atom::Fixed { name, value } => fixed.push(flag_text(name, value)),
            Atom::Word(word) => fixed.push(word.clone()),
            Atom::Slot => slots += 1,
            Atom::Remedy { name, value, .. } => remedy = flag_text(name, value),
        }
    }
    let interpreter = if procedure.interpreter.is_empty() {
        "none".to_string()
    } else {
        procedure.interpreter.join(" ")
    };
    let fixed_text = if fixed.is_empty() { "none".to_string() } else { fixed.join(" ") };
    let ordered = procedure.atoms.iter().map(|atom| match atom {
        Atom::Slot => "<current-relative-path>".to_string(), Atom::Word(word) => word.clone(),
        Atom::Fixed { name, value } | Atom::Remedy { name, value, .. } => flag_text(name, value),
    }).collect::<Vec<_>>().join(" ");
    let command_interpreter = procedure.interpreter.join(" ");
    let baseline_order = baseline_atoms(&procedure.atoms).iter().map(|atom| match atom {
        Atom::Slot => "<current-relative-path>".to_string(), Atom::Word(word) => word.clone(),
        Atom::Fixed { name, value } | Atom::Remedy { name, value, .. } => flag_text(name, value),
    }).collect::<Vec<_>>().join(" ");
    let examples = if procedure.examples.is_empty() {
        "none".to_string()
    } else {
        procedure.examples.join(", ")
    };
    format!(
        "Conditional recovery: {program} {operation}\n\
         {NOT_CAUSAL}\n\
         Program: {program}\n\
         Operation: {operation}\n\
         Explicit error required:\n\
         {error}\n\
         Unchanged interpreter arguments: {interpreter}\n\
         Unchanged command words: {fixed_text}\n\
         Operand slots: {slots}. Supply the current task operands as single arguments. Observed paths are examples, not required values.\n\
         Observed operand examples: {examples}\n\
         Remedy option: {remedy}\n\
         Required baseline argv: {program} {command_interpreter} {operation} {baseline_order}\n\
         Observed argv order: {program} {command_interpreter} {operation} {ordered}\n\
         Limitations: deliver this only when the complete baseline invocation, interpreter arguments, fixed argv order, operand count, and explicit error all match. Exactly one observed option change is included.\n\
         {NOT_PROOF}\n\
         {CONTRAINDICATIONS}",
        program = procedure.program,
        operation = procedure.operation,
        error = procedure.error,
    )
}

fn flag_text(name: &str, value: &Option<String>) -> String {
    match value {
        Some(value) => format!("{name}={value}"),
        None => name.to_string(),
    }
}

#[cfg(test)]
mod acceptance_guards {
    use super::*;
    const ERROR: &str = "Error: this explicit operation cannot decode the supplied header";
    fn pair(left: &str, right: &str) -> PairCapture {
        pair_capture(&ToolObservation {command:left.into(),exit_code:Some(1),success:false,output:ERROR.into(),..Default::default()},
            &ToolObservation {command:right.into(),exit_code:Some(0),success:true,..Default::default()})
    }
    fn procedure(left: &str, right: &str) -> Procedure {
        let PairCapture::Procedure(record) = pair(left,right) else { panic!("expected supported recovery"); };
        parse_procedure(&record.conditions).unwrap()
    }
    #[test]
    fn recall_requires_complete_baseline_and_prior_option_value() {
        let p = procedure("python -I s.py convert ./a.csv ./b.json --mode=exact --encoding=utf-8",
            "python -I s.py convert ./a.csv ./b.json --mode=exact --encoding=sig");
        assert!(applicable(&p,&format!("python -I s.py convert ./new.csv ./new.json --mode=exact --encoding=utf-8\n{ERROR}")));
        for command in ["python s.py convert ./new.csv ./new.json --mode=exact --encoding=utf-8",
            "python -I s.py convert ./new.csv ./new.json --mode=other --encoding=utf-8",
            "python -I s.py convert ./new.csv ./new.json --mode=exact --encoding=latin1",
            "python -I s.py convert ./new.csv --mode=exact --encoding=utf-8",
            "python -I s.py"] {
            assert!(!applicable(&p,&format!("{command}\n{ERROR}")),"{command}");
        }
    }
    #[test]
    fn operand_identity_and_argv_order_are_not_guessed() {
        assert!(matches!(pair("python s.py ./a.csv ./a.json", "python s.py --encoding=sig ./b.csv ./b.json"), PairCapture::Reject));
        let p = procedure("python s.py version1.2 ./a.csv ./b.json --mode=a --mode=b",
            "python s.py version1.2 ./a.csv ./b.json --mode=a --mode=b --encoding=sig");
        assert!(!args_match(&p.atoms,&parse_invocation("python s.py version2.0 ./x.csv ./y.json --mode=a --mode=b --encoding=sig").unwrap().args));
        assert!(!args_match(&p.atoms,&parse_invocation("python s.py version1.2 ./x.csv ./y.json --mode=b --mode=a --encoding=sig").unwrap().args));
        assert!(!path_like("version1.2"));
        assert!(!path_like("../outside.csv"));
        assert!(path_like("data/current.csv"));
    }
    #[test]
    fn nested_objects_malformed_and_truncated_results_cannot_promote_success() {
        for output in [r#"{"result":{"rc":1}}"#,r#"{"result":{"isError":true}}"#,
            r#"{"status":false}"#,r#"{"status":"completed","result":{"rc":2}}"#,r#"{"rc":0"#] {
            assert_ne!(observed_terminal(&ToolObservation {success:true,exit_code:Some(0),output:output.into(),..Default::default()}),ObservedTerminal::Success,"{output}");
        }
        let deep = format!("{}{{\"rc\":0}}{}", "[".repeat(25), "]".repeat(25));
        assert_eq!(nested_outcome(&deep),Some(Nested::Unknown));
    }
    #[test]
    fn literal_powershell_envelope_is_supported_but_substitution_is_not() {
        let left = r#""C:\WINDOWS\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -Command "python s.py ./a.csv ./b.json""#;
        let right = r#""C:\WINDOWS\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -Command "python s.py --encoding=sig ./a.csv ./b.json""#;
        assert!(matches!(pair(left,right),PairCapture::Procedure(_)));
        for command in [r#"python s.py "$(outside)" ./b.json"#,r#"python s.py "`outside`" ./b.json"#,
            r#"python s.py "%OUTSIDE%" ./b.json"#,r#"python s.py "./a.csv;outside" ./b.json"#] {
            assert!(parse_invocation(command).is_none(),"{command}");
        }
    }

    #[test]
    fn procedure_identity_ignores_examples_and_preserves_critical_case() {
        let p=procedure("python s.py ./a.csv ./b.json","python s.py ./a.csv ./b.json --mode=Upper");
        let first=identity(&encode_procedure(&p).unwrap()).unwrap();
        let mut next=p.clone(); next.examples=vec!["./different.csv".into(),"./different.json".into()];
        assert_eq!(identity(&encode_procedure(&next).unwrap()).unwrap(),first);
        for atom in &mut next.atoms {if let Atom::Remedy {value,..}=atom {*value=Some("upper".into());}}
        assert_ne!(identity(&encode_procedure(&next).unwrap()).unwrap(),first);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observation(command: &str, success: bool, exit_code: Option<i32>, output: &str) -> ToolObservation {
        ToolObservation {
            id: "tool".into(),
            tool: "shell".into(),
            command: command.into(),
            success,
            exit_code,
            output: output.into(),
            source_event_id: "event".into(),
            ..Default::default()
        }
    }

    const ERROR: &str = "Error: text starts with an undecoded byte-order mark and cannot be read as plain utf-8";

    fn pair(failure: &str, remedy: &str) -> PairCapture {
        pair_capture(
            &observation(failure, false, Some(1), ERROR),
            &observation(remedy, true, Some(0), ""),
        )
    }

    fn conditions_of(capture: PairCapture) -> String {
        match capture {
            PairCapture::Procedure(lesson) => lesson.conditions,
            PairCapture::Loose => panic!("expected a procedure, got a loose lesson"),
            PairCapture::Reject => panic!("expected a procedure, got a rejection"),
        }
    }

    #[test]
    fn nested_partial_and_unknown_do_not_count_as_success() {
        assert_eq!(observed_terminal(&observation("python s.py ./a.csv", true, Some(0), "")), ObservedTerminal::Success);
        assert_eq!(
            observed_terminal(&observation("python s.py ./a.csv", true, Some(0), "{\"rc\":1,\"isError\":true}")),
            ObservedTerminal::Failure
        );
        assert_eq!(
            observed_terminal(&observation("python s.py ./a.csv", true, Some(0), "{\"status\":\"partial\"}")),
            ObservedTerminal::Partial
        );
        assert_eq!(
            observed_terminal(&observation("python s.py ./a.csv", true, Some(0), "{\"status\":\"unknown\"}")),
            ObservedTerminal::Unknown
        );
        assert_eq!(observed_terminal(&observation("python s.py ./a.csv", true, None, "")), ObservedTerminal::Unknown);
        assert_eq!(
            observed_terminal(&observation("python s.py ./a.csv", true, Some(7), "{\"rc\":0,\"status\":\"completed\"}")),
            ObservedTerminal::Failure
        );
        assert_eq!(
            observed_terminal(&observation("python s.py ./a.csv", true, Some(0), "[{\"name\":\"A\"}]")),
            ObservedTerminal::Success
        );
    }

    #[test]
    fn one_option_change_keeps_flags_and_rejects_shell_syntax() {
        let conditions = conditions_of(pair(
            "python -I convert_rows.py convert ./in.csv ./out.json --safe",
            "python -I convert_rows.py convert --encoding=utf-8-sig ./in.csv ./out.json --safe",
        ));
        assert!(command_applies(&conditions, "python -I convert_rows.py convert --encoding utf-8-sig ./other.csv ./other.json --safe"));
        assert!(!command_applies(&conditions, "python -I convert_rows.py convert ./other.csv ./other.json --encoding=utf-8-sig --safe"));
        assert!(!command_applies(&conditions, "python convert_rows.py convert --encoding=utf-8-sig ./other.csv ./other.json --safe"));
        assert!(!command_applies(&conditions, "python -I convert_rows.py convert --encoding=utf-8-sig ./other.csv ./other.json"));
        assert!(!command_applies(&conditions, "python -I convert_rows.py export --encoding=utf-8-sig ./other.csv ./other.json --safe"));
        assert!(matches!(pair("python convert_rows.py ./in.csv ./out.json | more", "python convert_rows.py --encoding=utf-8-sig ./in.csv ./out.json"), PairCapture::Reject));
        assert!(matches!(pair("python -I convert_rows.py ./in.csv ./out.json", "python convert_rows.py --encoding=utf-8-sig ./in.csv ./out.json"), PairCapture::Reject));
        assert!(matches!(pair("python convert_rows.py ./in.csv ./out.json --safe", "python convert_rows.py --encoding=utf-8-sig ./in.csv ./out.json"), PairCapture::Reject));
        assert!(matches!(pair("cmd /c type marker.txt", "cmd /c echo ok>marker.txt"), PairCapture::Loose));
    }

    #[test]
    fn malformed_procedure_text_is_not_applicable() {
        assert!(parse_procedure("proc:v1|bogus").is_none());
        assert!(!deliver_item(
            &MemoryItem { conditions: "proc:v1|p=python".into(), evidence: "verified_tool".into(), source_kind: "tool_result".into(), scope: "project".into(), ..Default::default() },
            "python convert_rows.py",
        ));
    }
}
