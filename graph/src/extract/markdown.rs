//! Markdown links, inline path/symbol mentions, commands and registry rows.
//!
//! The extractor is intentionally conservative: it records only short,
//! recognizable tokens and commands. It never resolves a link or reads another
//! file, and every vector is bounded.

use crate::model::{
    DocCommandFact, DocLinkFact, DocMentionFact, FileFacts, FileKind, ParseState, RegistryRowFact,
};
use std::collections::HashSet;

const MAX_LINKS: usize = 512;
const MAX_MENTIONS: usize = 1024;
const MAX_MENTIONS_PER_LINE: usize = 16;
const MAX_COMMANDS: usize = 256;
const MAX_REGISTRY_ROWS: usize = 256;
const MAX_ROW_TOKENS: usize = 80;
const MAX_ROW_LINKS: usize = 32;
const MAX_LONG_TEXT: usize = 200;
const MAX_COMMAND_TEXT: usize = 300;
const MAX_CELL_TEXT: usize = 500;

/// Extract links, inline mention hints, commands and registry rows from one
/// Markdown file. Input is decoded lossily; invalid UTF-8 never fails the file.
pub fn extract(rel: &str, bytes: &[u8]) -> FileFacts {
    let mut f = FileFacts::new(rel, FileKind::Markdown);
    f.parse = ParseState::Ok;

    let text = String::from_utf8_lossy(bytes);
    // `split('\n')` plus a CR strip keeps physical line numbers stable for
    // LF, CRLF and mixed endings.
    let lines: Vec<&str> = text
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect();

    let mut fence: Option<(u8, usize)> = None;
    let mut heading: Option<String> = None;
    let mut seen_rows: HashSet<String> = HashSet::new();
    let mut i = 0usize;

    while i < lines.len() {
        let line = lines[i];
        let line_no = (i + 1) as u32;

        if let Some((fence_ch, fence_len)) = fence {
            if is_fence_close(line, fence_ch, fence_len) {
                fence = None;
            } else if let Some(command) = command_from_text(line) {
                push_command(&mut f, line_no, command, heading.as_deref());
            }
            i += 1;
            continue;
        }

        if let Some((fence_ch, fence_len)) = fence_open(line) {
            fence = Some((fence_ch, fence_len));
            i += 1;
            continue;
        }

        if let Some(found) = parse_heading(line) {
            heading = Some(found);
        }

        collect_inline(&mut f, line, line_no, heading.as_deref());

        if table_header_at(&lines, i) {
            let header_cells = split_table_cells(line);
            if header_cells.len() >= 2 && is_separator_line(lines[i + 1]) {
                let mut j = i + 2;
                while j < lines.len() && is_table_row(lines[j]) && !is_separator_line(lines[j]) {
                    let row_line = lines[j];
                    let row_no = (j + 1) as u32;
                    // A table row is still Markdown text; keep its links and
                    // inline code visible to the document-level facts too.
                    collect_inline(&mut f, row_line, row_no, heading.as_deref());

                    if f.registry.len() < MAX_REGISTRY_ROWS {
                        if let Some(row) = registry_row(row_line, row_no) {
                            if seen_rows.insert(registry_key(&row)) {
                                f.registry.push(row);
                            }
                        }
                    }
                    j += 1;
                }
                i = j;
                continue;
            }
        }

        i += 1;
    }

    f
}

fn collect_inline(f: &mut FileFacts, line: &str, line_no: u32, heading: Option<&str>) {
    for (text, target) in parse_links(line) {
        if f.doc_links.len() >= MAX_LINKS {
            break;
        }
        if is_ignored_link_target(&target) {
            continue;
        }
        f.doc_links.push(DocLinkFact {
            line: line_no,
            text: truncate_chars(text.trim(), MAX_LONG_TEXT),
            target: truncate_chars(target.trim(), MAX_LONG_TEXT),
        });
    }

    let mut line_mentions: HashSet<String> = HashSet::new();
    let mut line_commands: HashSet<String> = HashSet::new();
    let mut mentions_on_line = 0usize;

    for content in inline_code_spans(line) {
        let content = content.trim();
        if content.is_empty() {
            continue;
        }

        if let Some(command) = command_from_text(content) {
            if line_commands.insert(command.clone()) {
                push_command(f, line_no, command, heading);
            }
        }

        if f.doc_mentions.len() >= MAX_MENTIONS || mentions_on_line >= MAX_MENTIONS_PER_LINE {
            continue;
        }
        let Some(kind) = classify_mention(content) else {
            continue;
        };
        if line_mentions.insert(content.to_string()) {
            f.doc_mentions.push(DocMentionFact {
                line: line_no,
                text: truncate_chars(content, MAX_LONG_TEXT),
                kind: kind.to_string(),
            });
            mentions_on_line += 1;
        }
    }
}

fn push_command(f: &mut FileFacts, line: u32, command: String, heading: Option<&str>) {
    if f.doc_commands.len() >= MAX_COMMANDS {
        return;
    }
    f.doc_commands.push(DocCommandFact {
        line,
        command,
        heading: heading.map(|h| truncate_chars(h, MAX_LONG_TEXT)),
    });
}

// ---------------------------------------------------------------------------
// Fenced code blocks and headings
// ---------------------------------------------------------------------------

fn fence_open(line: &str) -> Option<(u8, usize)> {
    let without_indent = line.trim_start_matches(' ');
    if line.len() - without_indent.len() > 3 {
        return None;
    }
    let first = *without_indent.as_bytes().first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let run = without_indent
        .as_bytes()
        .iter()
        .take_while(|b| **b == first)
        .count();
    if run < 3 {
        return None;
    }
    Some((first, run))
}

fn is_fence_close(line: &str, fence_ch: u8, fence_len: usize) -> bool {
    let trimmed = line.trim();
    let bytes = trimmed.as_bytes();
    if bytes.first().copied() != Some(fence_ch) {
        return false;
    }
    let run = bytes.iter().take_while(|b| **b == fence_ch).count();
    run >= fence_len && trimmed[run..].trim().is_empty()
}

fn parse_heading(line: &str) -> Option<String> {
    let without_indent = line.trim_start_matches(' ');
    let hashes = without_indent.chars().take_while(|c| *c == '#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = &without_indent[hashes..];
    if !rest.is_empty() && !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    let mut text = rest.trim();
    let trimmed = text.trim_end_matches('#');
    if trimmed.len() != text.len()
        && (trimmed.is_empty() || trimmed.ends_with(' ') || trimmed.ends_with('\t'))
    {
        text = trimmed.trim_end();
    }
    if text.is_empty() {
        None
    } else {
        Some(truncate_chars(text, MAX_LONG_TEXT))
    }
}

// ---------------------------------------------------------------------------
// Inline links and code spans
// ---------------------------------------------------------------------------

/// Return `(link_text, target)` pairs in source order. Images and brackets
/// inside inline code spans are ignored.
fn parse_links(line: &str) -> Vec<(&str, &str)> {
    let bytes = line.as_bytes();
    let spans = code_spans(line);
    let mut span_index = 0usize;
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        while span_index < spans.len() && i >= spans[span_index].end {
            span_index += 1;
        }
        if span_index < spans.len() && i >= spans[span_index].start {
            i = spans[span_index].end;
            continue;
        }
        if bytes[i] == b'[' {
            let escaped = i > 0 && bytes[i - 1] == b'\\';
            let image = i > 0 && bytes[i - 1] == b'!';
            if !escaped && !image {
                if let Some((text, target, end)) = parse_link_at(line, i) {
                    out.push((text, target));
                    i = end;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

fn parse_link_at(line: &str, open: usize) -> Option<(&str, &str, usize)> {
    let bytes = line.as_bytes();
    let mut i = open + 1;
    let mut depth = 1usize;
    let mut close = None;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i = i.saturating_add(2),
            b'[' => {
                depth += 1;
                i += 1;
            }
            b']' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(i);
                    break;
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    let close = close?;
    if bytes.get(close + 1).copied() != Some(b'(') {
        return None;
    }

    let mut p = close + 2;
    while p < bytes.len() && bytes[p].is_ascii_whitespace() {
        p += 1;
    }

    let target;
    if bytes.get(p).copied() == Some(b'<') {
        let start = p + 1;
        let mut q = start;
        while q < bytes.len() && bytes[q] != b'>' {
            if bytes[q] == b'\\' {
                q += 2;
            } else {
                q += 1;
            }
        }
        if q >= bytes.len() {
            return None;
        }
        target = &line[start..q];
        p = q + 1;
    } else {
        let start = p;
        let mut parens = 0usize;
        while p < bytes.len() {
            match bytes[p] {
                b'\\' => p = p.saturating_add(2).min(bytes.len()),
                b'(' => {
                    parens += 1;
                    p += 1;
                }
                b')' => {
                    if parens == 0 {
                        break;
                    }
                    parens -= 1;
                    p += 1;
                }
                c if c.is_ascii_whitespace() && parens == 0 => break,
                _ => p += 1,
            }
        }
        target = &line[start..p];
    }

    while p < bytes.len() && bytes[p].is_ascii_whitespace() {
        p += 1;
    }

    // Optional title: "title", 'title' or (title).
    if let Some(&quote) = bytes.get(p) {
        if quote == b'"' || quote == b'\'' || quote == b'(' {
            let end_quote = if quote == b'(' { b')' } else { quote };
            let mut q = p + 1;
            let mut found = None;
            while q < bytes.len() {
                if bytes[q] == b'\\' {
                    q = q.saturating_add(2);
                    continue;
                }
                if bytes[q] == end_quote {
                    found = Some(q);
                    break;
                }
                q += 1;
            }
            let q = found?;
            p = q + 1;
            while p < bytes.len() && bytes[p].is_ascii_whitespace() {
                p += 1;
            }
        }
    }

    if bytes.get(p).copied() == Some(b')') {
        Some((&line[open + 1..close], target, p + 1))
    } else {
        None
    }
}

fn is_ignored_link_target(target: &str) -> bool {
    let t = target.trim();
    if t.is_empty() || t.starts_with('#') {
        return true;
    }
    let lower = t.to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("mailto:")
        || lower.starts_with("ftp://")
}

struct CodeSpan {
    start: usize,
    content_start: usize,
    content_end: usize,
    end: usize,
}

/// Contents of single- and double-backtick code spans, in source order.
fn inline_code_spans(line: &str) -> Vec<&str> {
    code_spans(line)
        .into_iter()
        .map(|span| &line[span.content_start..span.content_end])
        .collect()
}

fn code_spans(line: &str) -> Vec<CodeSpan> {
    let bytes = line.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'`' {
            i += 1;
            continue;
        }
        let start = i;
        let mut run = 0usize;
        while i < bytes.len() && bytes[i] == b'`' {
            run += 1;
            i += 1;
        }
        let content_start = i;
        if run > 2 {
            continue;
        }
        let mut j = i;
        let mut close = None;
        while j < bytes.len() {
            if bytes[j] == b'`' {
                let closing_start = j;
                let mut closing_run = 0usize;
                while j < bytes.len() && bytes[j] == b'`' {
                    closing_run += 1;
                    j += 1;
                }
                if closing_run == run {
                    close = Some((closing_start, j));
                    break;
                }
            } else {
                j += 1;
            }
        }
        if let Some((content_end, end)) = close {
            out.push(CodeSpan {
                start,
                content_start,
                content_end,
                end,
            });
            i = end;
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Commands and mentions
// ---------------------------------------------------------------------------

fn command_from_text(text: &str) -> Option<String> {
    let mut t = text.trim();
    if let Some(rest) = t.strip_prefix("PS>") {
        t = rest.trim_start();
    } else if let Some(rest) = t.strip_prefix('$') {
        t = rest.trim_start();
    }
    if t.is_empty() || t.chars().count() > MAX_COMMAND_TEXT {
        return None;
    }
    let word = t.split_whitespace().next()?;
    const COMMANDS: [&str; 6] = ["cargo", "pwsh", "powershell", "rustc", "cmake", "ctest"];
    if !COMMANDS.contains(&word) {
        return None;
    }
    Some(t.trim().to_string())
}

fn classify_mention(text: &str) -> Option<&'static str> {
    let t = text.trim();
    if t.chars().count() < 3 || t.chars().count() > MAX_LONG_TEXT {
        return None;
    }
    if t.chars().any(|c| c.is_whitespace()) {
        return None;
    }
    if t.starts_with('-') || t.starts_with('$') || t.starts_with('>') {
        return None;
    }
    if is_url(t) || command_from_text(t).is_some() {
        return None;
    }
    if is_path_like(t) {
        return Some("path");
    }
    if is_symbol_like(t) {
        return Some("symbol");
    }
    None
}

fn is_url(t: &str) -> bool {
    let lower = t.to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("mailto:")
        || lower.starts_with("ftp://")
        || lower.starts_with("www.")
}

fn is_path_like(t: &str) -> bool {
    if t.contains('/') || t.contains('\\') {
        return true;
    }
    let lower = t.to_ascii_lowercase();
    const EXTENSIONS: [&str; 8] = [
        ".rs",
        ".md",
        ".markdown",
        ".slint",
        ".toml",
        ".json",
        ".sql",
        ".db",
    ];
    if EXTENSIONS.iter().any(|ext| lower.ends_with(ext)) {
        return true;
    }
    const DIRS: [&str; 6] = ["src/", "tests/", "docs/", "mem/", "window/", "graph/"];
    DIRS.iter().any(|dir| t.starts_with(dir))
}

fn is_symbol_like(t: &str) -> bool {
    if t.contains("::") {
        if t.starts_with(':') || t.ends_with(':') {
            return false;
        }
        return t.split("::").all(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(c) if c.is_ascii_alphabetic() || c == '_' => true,
                _ => false,
            }
        });
    }
    is_camel_case_token(t) || is_snake_case_token(t)
}

fn is_camel_case_token(t: &str) -> bool {
    let mut chars = t.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_uppercase() {
        return false;
    }
    let mut has_lower = false;
    for c in chars {
        if !(c.is_ascii_alphanumeric() || c == '_') {
            return false;
        }
        if c.is_ascii_lowercase() {
            has_lower = true;
        }
    }
    // All-caps words (TODO, HTTP) are obvious noise, not Rust type names.
    has_lower
}

fn is_snake_case_token(t: &str) -> bool {
    if !t.contains('_') {
        return false;
    }
    let mut chars = t.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_lowercase() || first == '_') {
        return false;
    }
    let mut has_lower = false;
    for c in chars {
        if !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') {
            return false;
        }
        if c.is_ascii_lowercase() {
            has_lower = true;
        }
    }
    has_lower
}

// ---------------------------------------------------------------------------
// Registry tables
// ---------------------------------------------------------------------------

fn table_header_at(lines: &[&str], i: usize) -> bool {
    let Some(next) = lines.get(i + 1) else {
        return false;
    };
    lines[i].trim_start().starts_with('|') && is_separator_line(next)
}

fn is_table_row(line: &str) -> bool {
    line.trim_start().starts_with('|')
}

fn is_separator_line(line: &str) -> bool {
    if !line.trim_start().starts_with('|') {
        return false;
    }
    let cells = split_table_cells(line);
    !cells.is_empty() && cells.iter().all(|cell| is_separator_cell(cell))
}

fn is_separator_cell(cell: &str) -> bool {
    let mut chars = cell.trim().chars().peekable();
    if chars.peek() == Some(&':') {
        chars.next();
    }
    let mut dashes = 0usize;
    while chars.peek() == Some(&'-') {
        chars.next();
        dashes += 1;
    }
    if dashes == 0 {
        return false;
    }
    if chars.peek() == Some(&':') {
        chars.next();
    }
    chars.next().is_none()
}

fn split_table_cells(line: &str) -> Vec<String> {
    let mut t = line.trim();
    if let Some(rest) = t.strip_prefix('|') {
        t = rest;
    }
    if let Some(rest) = t.strip_suffix('|') {
        t = rest;
    }
    if t.is_empty() {
        return Vec::new();
    }
    t.split('|').map(|cell| cell.trim().to_string()).collect()
}

fn registry_row(line: &str, line_no: u32) -> Option<RegistryRowFact> {
    let cells = split_table_cells(line);
    let columns = cells.len();
    if columns < 3 {
        return None;
    }

    let (id, id_at_start) = id_from_cell(&cells[0])?;
    if columns == 3 && !id_at_start {
        return None;
    }

    let check = if columns >= 4 {
        if columns == 4 {
            cells[3].clone()
        } else {
            cells[columns - 1].clone()
        }
    } else {
        String::new()
    };

    let mut tokens: Vec<String> = Vec::new();
    let mut token_set: HashSet<String> = HashSet::new();
    let mut links: Vec<String> = Vec::new();
    let mut link_set: HashSet<String> = HashSet::new();

    for cell in &cells {
        for (_, target) in parse_links(cell) {
            let target = target.trim();
            if !target.is_empty()
                && links.len() < MAX_ROW_LINKS
                && link_set.insert(target.to_string())
            {
                links.push(truncate_chars(target, MAX_LONG_TEXT));
            }
        }

        for content in inline_code_spans(cell) {
            add_row_token(content.trim(), &mut tokens, &mut token_set);
        }

        // Bare strings can still name paths/symbols; punctuation around links
        // and code spans is a separator, so no extra unwrapping is required.
        for raw in cell.split(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    ',' | ';'
                        | '('
                        | ')'
                        | '['
                        | ']'
                        | '{'
                        | '}'
                        | '<'
                        | '>'
                        | '"'
                        | '\''
                        | '`'
                        | '|'
                )
        }) {
            add_row_token(raw, &mut tokens, &mut token_set);
        }
    }

    Some(RegistryRowFact {
        line: line_no,
        id,
        source: truncate_chars(&cells[0], MAX_CELL_TEXT),
        surfaces: truncate_chars(&cells[1], MAX_CELL_TEXT),
        owner_trigger: truncate_chars(&cells[2], MAX_CELL_TEXT),
        check: truncate_chars(&check, MAX_CELL_TEXT),
        tokens,
        links,
    })
}

fn add_row_token(raw: &str, tokens: &mut Vec<String>, seen: &mut HashSet<String>) {
    if tokens.len() >= MAX_ROW_TOKENS {
        return;
    }
    let token = raw.trim_matches(|c: char| {
        !(c.is_ascii_alphanumeric() || matches!(c, '_' | '/' | '\\' | ':' | '.' | '-'))
    });
    if token.chars().count() < 3 || token.chars().count() > MAX_LONG_TEXT {
        return;
    }
    if is_url(token) {
        return;
    }
    // A fragment suffix is not part of the lexical token; classify the path
    // before `#anchor` while keeping ordinary tokens untouched.
    let core = token.split('#').next().unwrap_or(token);
    if !(is_path_like(core) || is_symbol_like(core)) {
        return;
    }
    if seen.insert(core.to_string()) {
        tokens.push(core.to_string());
    }
}

fn id_from_cell(cell: &str) -> Option<(String, bool)> {
    for (index, token) in cell.split_whitespace().enumerate() {
        let cleaned = token.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        if cleaned.is_empty() {
            continue;
        }
        let Some(id) = id_token(cleaned) else {
            continue;
        };
        let prefixed = id.as_bytes().first().is_some_and(|b| b.is_ascii_uppercase());
        if index == 0 || prefixed {
            return Some((id, index == 0));
        }
    }
    None
}

fn id_token(token: &str) -> Option<String> {
    let bytes = token.as_bytes();
    if bytes.is_empty() || bytes.len() > 8 {
        return None;
    }
    let mut i = 0usize;
    if bytes[0].is_ascii_uppercase() {
        i = 1;
    }
    let digits_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i - digits_start < 2 || i != bytes.len() {
        return None;
    }
    Some(token.to_string())
}

fn registry_key(row: &RegistryRowFact) -> String {
    let mut key = String::with_capacity(64);
    for part in [
        row.id.as_str(),
        row.source.as_str(),
        row.surfaces.as_str(),
        row.owner_trigger.as_str(),
        row.check.as_str(),
    ] {
        key.push_str(part);
        key.push('\u{1f}');
    }
    key
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for c in text.chars().take(max_chars) {
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_skip_anchors_urls_and_mail() {
        let src = "# Docs\r\n\
                   See [good](mem/README.md \"title\") and [anchor](#section).\r\n\
                   [web](https://example.com/a) [mail](mailto:a@b.c) [empty]()\r\n";
        let f = extract("docs/guide.md", src.as_bytes());
        assert_eq!(f.kind, FileKind::Markdown);
        assert_eq!(f.parse, ParseState::Ok);
        assert_eq!(f.doc_links.len(), 1, "{:?}", f.doc_links);
        let link = &f.doc_links[0];
        assert_eq!(link.line, 2);
        assert_eq!(link.text, "good");
        assert_eq!(link.target, "mem/README.md");
    }

    #[test]
    fn fenced_cargo_command_keeps_heading_and_line() {
        let src = "# Check\n\n```powershell\nPS> cargo test --manifest-path mem/Cargo.toml\n```\n";
        let f = extract("README.md", src.as_bytes());
        assert_eq!(f.doc_commands.len(), 1, "{:?}", f.doc_commands);
        let cmd = &f.doc_commands[0];
        assert_eq!(cmd.line, 4);
        assert_eq!(cmd.command, "cargo test --manifest-path mem/Cargo.toml");
        assert_eq!(cmd.heading.as_deref(), Some("Check"));
    }

    #[test]
    fn inline_path_and_symbol_mentions_are_classified() {
        let src = "Run `src/host.rs` and `HostSession`; see `cargo test --lib` too.\n";
        let f = extract("mem/README.md", src.as_bytes());
        let path = f
            .doc_mentions
            .iter()
            .find(|m| m.text == "src/host.rs")
            .expect("path mention");
        assert_eq!(path.kind, "path");
        assert_eq!(path.line, 1);
        let symbol = f
            .doc_mentions
            .iter()
            .find(|m| m.text == "HostSession")
            .expect("symbol mention");
        assert_eq!(symbol.kind, "symbol");
        assert!(!f
            .doc_mentions
            .iter()
            .any(|m| m.text.starts_with("cargo ")));
        assert_eq!(f.doc_commands.len(), 1);
        assert_eq!(f.doc_commands[0].command, "cargo test --lib");
    }

    #[test]
    fn registry_row_is_recognized_with_tokens_links_and_check() {
        let src = "| ID / источник | Зависимые поверхности | Ответственный / триггер | Проверка |\n\
                   |---|---|---|---|\n\
                   | D12 — [x](MEMORY.md) | mem/src и tests, [consumer](window/src/memory.rs) | Sol | cargo test --manifest-path mem/Cargo.toml |\n";
        let f = extract("DEPENDENCIES.md", src.as_bytes());
        assert_eq!(f.registry.len(), 1, "{:?}", f.registry);
        let row = &f.registry[0];
        assert_eq!(row.line, 3);
        assert_eq!(row.id, "D12");
        assert!(row.source.contains("D12"));
        assert!(row.tokens.iter().any(|t| t == "mem/src"), "{:?}", row.tokens);
        assert!(
            row.links.iter().any(|l| l == "window/src/memory.rs"),
            "{:?}",
            row.links
        );
        assert_eq!(row.check, "cargo test --manifest-path mem/Cargo.toml");
    }

    #[test]
    fn crlf_line_numbers_and_cyrillic_text_are_preserved() {
        let src = "# Реестр\r\n\r\n\
                   Текст с `mem/src/store.rs` и `HostSession`.\r\n\
                   \r\n```\r\n$ cargo check --manifest-path graph/Cargo.toml\r\n```\r\n";
        let f = extract("DEPENDENCIES.md", src.as_bytes());
        assert_eq!(f.doc_mentions.len(), 2, "{:?}", f.doc_mentions);
        assert_eq!(f.doc_mentions[0].line, 3);
        assert_eq!(f.doc_mentions[1].line, 3);
        assert_eq!(f.doc_commands.len(), 1);
        assert_eq!(f.doc_commands[0].line, 6);
        assert_eq!(
            f.doc_commands[0].command,
            "cargo check --manifest-path graph/Cargo.toml"
        );
        assert_eq!(f.doc_commands[0].heading.as_deref(), Some("Реестр"));
    }

    #[test]
    fn three_column_table_needs_an_id_and_leaves_check_empty() {
        let src = "| a | b | c |\n|---|---|---|\n| D90 — x | y | z |\n| Moon Silver | home | effect |\n";
        let f = extract("DEPENDENCIES.md", src.as_bytes());
        assert_eq!(f.registry.len(), 1, "{:?}", f.registry);
        assert_eq!(f.registry[0].id, "D90");
        assert_eq!(f.registry[0].check, "");
    }

    #[test]
    fn links_inside_code_and_truncated_links_are_safe() {
        let src = "Example `[fake](fake.md)` and [real](doc.md).\n[broken](path\\)\n";
        let f = extract("x.md", src.as_bytes());
        assert_eq!(f.doc_links.len(), 1, "{:?}", f.doc_links);
        assert_eq!(f.doc_links[0].target, "doc.md");
        // Double-backtick spans still produce mentions.
        let f2 = extract("x.md", b"Use ``src/host.rs`` here.\n");
        assert!(f2.doc_mentions.iter().any(|m| m.text == "src/host.rs"));
    }
}
