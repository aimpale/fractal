//! Classifies `item.moderation.display` from the native Codex item.
//!
//! Missing moderation, a missing `display`, and JSON null are the schema's
//! nullable absence: show, with no raw policy. A present but unknown or
//! malformed policy stays `Unknown` and keeps the original value.

use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Show,
    Hide,
    Block,
    Unknown,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DisplayPolicy {
    pub mode: Mode,
    pub raw: Option<Value>,
}

impl DisplayPolicy {
    pub fn allows_text(&self) -> bool {
        self.mode == Mode::Show
    }
}

pub fn parse_display(item: &Value) -> DisplayPolicy {
    let Some(display) = item.get("moderation").and_then(|moderation| moderation.get("display")) else {
        return absent();
    };
    if display.is_null() {
        return absent();
    }
    DisplayPolicy {
        mode: classify(display),
        raw: Some(display.clone()),
    }
}

fn absent() -> DisplayPolicy {
    DisplayPolicy { mode: Mode::Show, raw: None }
}

fn classify(display: &Value) -> Mode {
    let Some(object) = display.as_object() else {
        return Mode::Unknown;
    };
    if object.contains_key("version") || object.contains_key("mode") {
        return classify_v1(object);
    }
    if object.contains_key("action") {
        return classify_legacy(object);
    }
    Mode::Unknown
}

fn classify_legacy(object: &serde_json::Map<String, Value>) -> Mode {
    if !nullable_string(object, "blockType")
        || !nullable_bool(object, "checkTrustedContacts")
        || !nullable_bool(object, "cyberTrustedAccess")
    {
        return Mode::Unknown;
    }
    match object.get("action").and_then(Value::as_str) {
        Some("show") => Mode::Show,
        Some("hide") => Mode::Hide,
        Some("block") => Mode::Block,
        _ => Mode::Unknown,
    }
}

fn classify_v1(object: &serde_json::Map<String, Value>) -> Mode {
    if !is_version_one(object.get("version")) {
        return Mode::Unknown;
    }
    match object.get("mode").and_then(Value::as_str) {
        Some("show") if show_fields(object) => Mode::Show,
        Some("hide") if hide_fields(object) => Mode::Hide,
        Some("block") if block_fields(object) => Mode::Block,
        _ => Mode::Unknown,
    }
}

fn show_fields(object: &serde_json::Map<String, Value>) -> bool {
    let contacts = object.get("trustedContacts").and_then(Value::as_str);
    if !matches!(contacts, Some("check" | "skip")) {
        return false;
    }
    match object.get("annotation") {
        None | Some(Value::Null) => true,
        Some(annotation) => annotation_fields(annotation),
    }
}

fn annotation_fields(annotation: &Value) -> bool {
    let Some(object) = annotation.as_object() else {
        return false;
    };
    object.get("kind").and_then(Value::as_str) == Some("wellbeingHelpline")
        && matches!(object.get("subject").and_then(Value::as_str), Some("answer" | "prompt"))
}

fn hide_fields(object: &serde_json::Map<String, Value>) -> bool {
    let Some(replacement) = object.get("replacement").and_then(Value::as_object) else {
        return false;
    };
    replacement.get("kind").and_then(Value::as_str) == Some("wellbeingPromptHelpline")
}

fn block_fields(object: &serde_json::Map<String, Value>) -> bool {
    let Some(reason) = object.get("reason").and_then(Value::as_object) else {
        return false;
    };
    match reason.get("kind").and_then(Value::as_str) {
        Some("protection") => reason.get("protectionType").and_then(Value::as_str).is_some(),
        Some("cyber") => nullable_bool(reason, "trustedAccess"),
        _ => false,
    }
}

fn is_version_one(value: Option<&Value>) -> bool {
    value.and_then(Value::as_i64) == Some(1)
}

fn nullable_string(object: &serde_json::Map<String, Value>, key: &str) -> bool {
    match object.get(key) {
        None | Some(Value::Null) => true,
        Some(value) => value.as_str().is_some(),
    }
}

fn nullable_bool(object: &serde_json::Map<String, Value>, key: &str) -> bool {
    match object.get(key) {
        None | Some(Value::Null) => true,
        Some(value) => value.as_bool().is_some(),
    }
}
