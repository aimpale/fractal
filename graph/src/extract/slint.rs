//! Minimal Slint declaration scanner (properties, callbacks, public functions).
//!
//! Comments and string literal contents are erased while newlines are kept, so
//! declarations inside them are never reported and line numbers stay exact.
//! Expressions and function bodies are not evaluated or stored.

use crate::model::{FileFacts, FileKind, ParseState, SlintDeclFact};
use std::collections::HashSet;

const MAX_DECLS: usize = 4096;
const MAX_NAME_CHARS: usize = 80;

pub fn extract(rel: &str, bytes: &[u8]) -> FileFacts {
    let mut f = FileFacts::new(rel, FileKind::Slint);
    f.parse = ParseState::Ok;

    let text = String::from_utf8_lossy(bytes);
    let cleaned = strip_comments_and_strings(&text);

    let mut component: Option<String> = None;
    let mut function_depth: i32 = 0;
    let mut malformed = false;
    let mut seen: HashSet<(u32, String, String)> = HashSet::new();

    for (index, raw_line) in cleaned.split('\n').enumerate() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let line_no = (index + 1) as u32;

        if function_depth > 0 {
            function_depth += brace_delta(line);
            if function_depth < 0 {
                function_depth = 0;
            }
            continue;
        }

        if let Some(name) = parse_context(line) {
            component = Some(name);
        }

        let chars: Vec<char> = line.chars().collect();
        let mut i = 0usize;
        while i < chars.len() && f.slint_decls.len() < MAX_DECLS {
            if !is_ident_start(chars[i]) {
                i += 1;
                continue;
            }
            if i > 0 && is_ident_cont(chars[i - 1]) {
                i += 1;
                continue;
            }

            match try_declaration(&chars, i) {
                Attempt::None => i += 1,
                Attempt::Malformed(after) => {
                    malformed = true;
                    i = after.max(i + 1);
                }
                Attempt::Found(decl, after) => {
                    if seen.insert((line_no, decl.kind.to_string(), decl.name.clone())) {
                        f.slint_decls.push(SlintDeclFact {
                            line: line_no,
                            name: decl.name.clone(),
                            snake: decl.name.replace('-', "_"),
                            kind: decl.kind.to_string(),
                            direction: decl.direction.to_string(),
                            public: decl.public,
                            component: component.clone(),
                        });
                    }

                    if decl.kind == "function" {
                        let rest: String = chars[after.min(chars.len())..].iter().collect();
                        let delta = brace_delta(&rest);
                        if delta > 0 {
                            function_depth = delta;
                        }
                        break;
                    }

                    // Do not scan a property initializer or callback
                    // parameter list as if it contained declarations.
                    i = after.min(chars.len());
                    while i < chars.len() && chars[i] != ';' {
                        i += 1;
                    }
                    if i < chars.len() {
                        i += 1;
                    }
                }
            }
        }
    }

    if malformed {
        f.parse = ParseState::Partial;
        f.parse_note = Some("slint declaration syntax was not fully understood".to_string());
    }

    f
}

// ---------------------------------------------------------------------------
// Lightweight declaration grammar
// ---------------------------------------------------------------------------

struct ParsedDecl {
    kind: &'static str,
    direction: &'static str,
    name: String,
    public: bool,
}

enum Attempt {
    None,
    Malformed(usize),
    Found(ParsedDecl, usize),
}

fn try_declaration(chars: &[char], start: usize) -> Attempt {
    let mut j = start;
    let mut private = false;

    if let Some(end) = eat_word(chars, j, "private") {
        private = true;
        j = skip_ws(chars, end);
    }

    if let Some(end) = eat_word(chars, j, "in-out") {
        let next = skip_ws(chars, end);
        if let Some(property_end) = eat_word(chars, next, "property") {
            return parse_property(chars, property_end, "in_out", private);
        }
    }

    for (word, direction) in [("in", "in"), ("out", "out")] {
        if let Some(end) = eat_word(chars, j, word) {
            let next = skip_ws(chars, end);
            if let Some(property_end) = eat_word(chars, next, "property") {
                return parse_property(chars, property_end, direction, private);
            }
        }
    }

    if let Some(end) = eat_word(chars, j, "property") {
        return parse_property(chars, end, "", private);
    }
    if let Some(end) = eat_word(chars, j, "callback") {
        return parse_callback(chars, end);
    }
    if let Some(end) = eat_word(chars, j, "public") {
        let next = skip_ws(chars, end);
        if let Some(function_end) = eat_word(chars, next, "function") {
            return parse_function(chars, function_end, true);
        }
        return Attempt::None;
    }
    if let Some(end) = eat_word(chars, j, "function") {
        return parse_function(chars, end, false);
    }

    Attempt::None
}

fn parse_property(
    chars: &[char],
    property_end: usize,
    direction: &'static str,
    private: bool,
) -> Attempt {
    let mut k = skip_ws(chars, property_end);
    if chars.get(k).copied() != Some('<') {
        return Attempt::Malformed(property_end);
    }
    k += 1;
    let mut depth = 1i32;
    while k < chars.len() {
        match chars[k] {
            '<' => depth += 1,
            '>' => {
                depth -= 1;
                if depth == 0 {
                    k += 1;
                    break;
                }
            }
            _ => {}
        }
        k += 1;
    }
    if depth != 0 {
        return Attempt::Malformed(property_end);
    }

    k = skip_ws(chars, k);
    let Some((name, end)) = read_ident(chars, k) else {
        return Attempt::Malformed(k);
    };
    Attempt::Found(
        ParsedDecl {
            kind: "property",
            direction,
            name,
            public: !private,
        },
        end,
    )
}

fn parse_callback(chars: &[char], callback_end: usize) -> Attempt {
    let k = skip_ws(chars, callback_end);
    let Some((name, end)) = read_ident(chars, k) else {
        return Attempt::Malformed(k);
    };
    Attempt::Found(
        ParsedDecl {
            kind: "callback",
            direction: "",
            name,
            public: true,
        },
        end,
    )
}

fn parse_function(chars: &[char], function_end: usize, public: bool) -> Attempt {
    let k = skip_ws(chars, function_end);
    let Some((name, name_end)) = read_ident(chars, k) else {
        return Attempt::Malformed(k);
    };
    let params_start = skip_ws(chars, name_end);
    if chars.get(params_start).copied() != Some('(') {
        return Attempt::Malformed(name_end);
    }

    let mut depth = 0i32;
    let mut p = params_start;
    while p < chars.len() {
        match chars[p] {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    p += 1;
                    break;
                }
            }
            _ => {}
        }
        p += 1;
    }

    Attempt::Found(
        ParsedDecl {
            kind: "function",
            direction: "",
            name,
            public,
        },
        p,
    )
}

// ---------------------------------------------------------------------------
// Components, comments and small lexical helpers
// ---------------------------------------------------------------------------

fn parse_context(line: &str) -> Option<String> {
    let chars: Vec<char> = line.chars().collect();
    let mut i = skip_ws(&chars, 0);
    if let Some(end) = eat_word(&chars, i, "export") {
        i = skip_ws(&chars, end);
    }
    let end = if let Some(end) = eat_word(&chars, i, "component") {
        end
    } else if let Some(end) = eat_word(&chars, i, "global") {
        end
    } else {
        return None;
    };
    let name_start = skip_ws(&chars, end);
    let (name, _) = read_ident(&chars, name_start)?;
    Some(name)
}

/// Replace comments and string literal contents with spaces, preserving every
/// newline. The returned text has the same line structure as the input.
fn strip_comments_and_strings(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;

    while i < chars.len() {
        let c = chars[i];

        if c == '/' && chars.get(i + 1).copied() == Some('/') {
            out.push(' ');
            out.push(' ');
            i += 2;
            while i < chars.len() && chars[i] != '\n' {
                out.push(' ');
                i += 1;
            }
            continue;
        }

        if c == '/' && chars.get(i + 1).copied() == Some('*') {
            out.push(' ');
            out.push(' ');
            i += 2;
            while i < chars.len() {
                if chars[i] == '*' && chars.get(i + 1).copied() == Some('/') {
                    out.push(' ');
                    out.push(' ');
                    i += 2;
                    break;
                }
                if chars[i] == '\n' {
                    out.push('\n');
                } else {
                    out.push(' ');
                }
                i += 1;
            }
            continue;
        }

        if c == '"' {
            out.push(' ');
            i += 1;
            while i < chars.len() {
                let d = chars[i];
                if d == '\\' {
                    out.push(' ');
                    i += 1;
                    if i < chars.len() {
                        if chars[i] == '\n' {
                            out.push('\n');
                        } else {
                            out.push(' ');
                        }
                        i += 1;
                    }
                    continue;
                }
                if d == '"' {
                    out.push(' ');
                    i += 1;
                    break;
                }
                if d == '\n' {
                    out.push('\n');
                    i += 1;
                    break;
                }
                out.push(' ');
                i += 1;
            }
            continue;
        }

        out.push(c);
        i += 1;
    }

    out
}

fn brace_delta(text: &str) -> i32 {
    let mut depth = 0i32;
    for c in text.chars() {
        if c == '{' {
            depth += 1;
        } else if c == '}' {
            depth -= 1;
        }
    }
    depth
}

fn eat_word(chars: &[char], start: usize, word: &str) -> Option<usize> {
    let mut i = start;
    for expected in word.chars() {
        if chars.get(i).copied() != Some(expected) {
            return None;
        }
        i += 1;
    }
    if chars.get(i).copied().is_some_and(is_ident_cont) {
        return None;
    }
    Some(i)
}

fn read_ident(chars: &[char], start: usize) -> Option<(String, usize)> {
    if !chars.get(start).copied().is_some_and(is_ident_start) {
        return None;
    }
    let mut end = start + 1;
    while end < chars.len() && is_ident_cont(chars[end]) {
        end += 1;
    }
    let mut name: String = chars[start..end].iter().collect();
    if name.chars().count() > MAX_NAME_CHARS {
        name = name.chars().take(MAX_NAME_CHARS).collect();
    }
    Some((name, end))
}

fn skip_ws(chars: &[char], mut i: usize) -> usize {
    while i < chars.len() && chars[i].is_whitespace() {
        i += 1;
    }
    i
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn is_ident_cont(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decl<'a>(f: &'a FileFacts, kind: &str, name: &str) -> &'a SlintDeclFact {
        f.slint_decls
            .iter()
            .find(|d| d.kind == kind && d.name == name)
            .unwrap_or_else(|| panic!("missing {kind} {name}; got {:?}", f.slint_decls))
    }

    #[test]
    fn app_like_snippet_records_declarations_with_lines_and_snake_names() {
        let src = "import \"ink.slint\";\r\n\
                   \r\n\
                   export component AppWindow inherits Window {\r\n\
                   \x20   in-out property <bool> event-demo: true;\r\n\
                   \x20   in property <string> selected-model: \"\";\r\n\
                   \x20   out property <float> demo-feed-width: 1;\r\n\
                   \x20   private property <bool> hidden: false;\r\n\
                   \x20   callback demo-action(string);\r\n\
                   \x20   // callback commented(string);\r\n\
                   \x20   /* in property <bool> blocked; */\r\n\
                   \x20   public function scroll-bottom() { root.compact(); }\r\n\
                   \x20   function plain() { }\r\n\
                   \x20   property <length> left-col: 236px;\r\n\
                   \x20   property <string> note: \"callback fake(); in property <bool> nope;\";\r\n\
                   \x20   in property <image> a; in property <image> b;\r\n\
                   \x20   callback submit(string);\r\n\
                   }\r\n";

        let f = extract("window/ui/app.slint", src.as_bytes());
        assert_eq!(f.kind, FileKind::Slint);
        assert_eq!(f.parse, ParseState::Ok);

        let event = decl(&f, "property", "event-demo");
        assert_eq!(event.line, 4);
        assert_eq!(event.snake, "event_demo");
        assert_eq!(event.direction, "in_out");
        assert!(event.public);
        assert_eq!(event.component.as_deref(), Some("AppWindow"));

        let selected = decl(&f, "property", "selected-model");
        assert_eq!(selected.line, 5);
        assert_eq!(selected.direction, "in");
        assert_eq!(selected.snake, "selected_model");

        let width = decl(&f, "property", "demo-feed-width");
        assert_eq!(width.line, 6);
        assert_eq!(width.direction, "out");

        let hidden = decl(&f, "property", "hidden");
        assert!(!hidden.public);

        let action = decl(&f, "callback", "demo-action");
        assert_eq!(action.line, 8);
        assert_eq!(action.snake, "demo_action");
        assert!(action.public);
        assert_eq!(action.direction, "");

        let scroll = decl(&f, "function", "scroll-bottom");
        assert_eq!(scroll.line, 11);
        assert_eq!(scroll.snake, "scroll_bottom");
        assert!(scroll.public);

        let plain = decl(&f, "function", "plain");
        assert!(!plain.public);

        let left = decl(&f, "property", "left-col");
        assert_eq!(left.line, 13);
        assert_eq!(left.direction, "");

        // Both same-line declarations and commented-out declarations behave.
        assert_eq!(decl(&f, "property", "a").line, 15);
        assert_eq!(decl(&f, "property", "b").line, 15);
        assert!(decl(&f, "callback", "submit").line == 16);
        assert!(!f.slint_decls.iter().any(|d| d.name == "commented"));
        assert!(!f.slint_decls.iter().any(|d| d.name == "blocked"));
        assert!(!f.slint_decls.iter().any(|d| d.name == "fake"));
        assert!(!f.slint_decls.iter().any(|d| d.name == "nope"));
    }

    #[test]
    fn global_context_and_block_comment_line_counting() {
        let src = "/* a comment\r\n   spanning lines */\r\nexport global Theme {\r\n    in property <color> accent: #fff;\r\n}\r\n";
        let f = extract("window/ui/ink.slint", src.as_bytes());
        assert_eq!(f.parse, ParseState::Ok);
        let accent = decl(&f, "property", "accent");
        assert_eq!(accent.line, 4);
        assert_eq!(accent.component.as_deref(), Some("Theme"));
        assert_eq!(accent.direction, "in");
        assert!(accent.public);
    }

    #[test]
    fn malformed_property_is_partial_not_a_panic() {
        let src = "export component X {\n    property <bool>;\n}\n";
        let f = extract("x.slint", src.as_bytes());
        assert_eq!(f.parse, ParseState::Partial);
        assert!(f.slint_decls.is_empty());
    }

    #[test]
    fn strings_do_not_create_declarations() {
        let src = "export component X {\n    in property <string> label: \"callback fake(string);\";\n    function f() { debug(\"property <bool> nope\"); }\n}\n";
        let f = extract("x.slint", src.as_bytes());
        assert_eq!(f.parse, ParseState::Ok);
        assert!(f.slint_decls.iter().any(|d| d.name == "label"));
        assert!(!f.slint_decls.iter().any(|d| d.name == "fake"));
        assert!(!f.slint_decls.iter().any(|d| d.name == "nope"));
    }
}
