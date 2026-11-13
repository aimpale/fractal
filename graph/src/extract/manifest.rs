//! Cargo manifest subset: package identity and direct path dependencies.
//!
//! A small deterministic parser keeps the query read-only: no Cargo.lock
//! creation, no build scripts, no network. Only a bounded TOML subset is
//! understood; unsupported sections are ignored rather than guessed.

use crate::model::{DependencyFact, FileFacts, FileKind, PackageFact, ParseState};

const MAX_DEPS: usize = 2048;
const MAX_MEMBERS: usize = 512;

pub fn extract_file(rel: &str, bytes: &[u8]) -> FileFacts {
    let mut f = FileFacts::new(rel, FileKind::Toml);
    f.parse = ParseState::Ok;
    let text = String::from_utf8_lossy(bytes);
    let cargo = parse_package(rel, &text).is_some() || looks_like_cargo_manifest(&text);
    f.parse_note = Some(
        if cargo {
            "cargo manifest"
        } else {
            "not a cargo manifest"
        }
        .to_string(),
    );
    f
}

/// Parse the Cargo manifest subset needed by the index.
///
/// Paths are made project-relative and normalized lexically (`.`/`..`) without
/// touching the filesystem. Returns `None` when `[package]` has no `name`.
pub fn parse_package(rel: &str, text: &str) -> Option<PackageFact> {
    let manifest = rel.replace('\\', "/");
    let manifest_dir = manifest_dir(&manifest);
    let text = text.trim_start_matches('\u{feff}');
    let lines = logical_lines(text);

    let mut name: Option<String> = None;
    let mut version: Option<String> = None;
    let mut edition: Option<String> = None;
    let mut build_value: Option<String> = None;
    let mut lib_name: Option<String> = None;
    let mut bin_name: Option<String> = None;
    let mut bin_sections = 0usize;
    let mut workspace_members: Vec<String> = Vec::new();
    let mut deps: Vec<DependencyFact> = Vec::new();
    let mut section = Section::Other;

    for line in &lines {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            if is_bin_array_header(line) {
                bin_sections += 1;
            }
            section = parse_section(line);
            if let Section::DepTable { kind, name } = &section {
                ensure_dep(&mut deps, *kind, name);
            }
            continue;
        }

        let Some((key_raw, value_raw)) = split_key_value(line) else {
            continue;
        };
        let key_raw = key_raw.trim();
        let key = unquote(key_raw);
        let value = value_raw.trim();

        match &section {
            Section::Package => match key.as_str() {
                "name" => name = Some(unquote(value)),
                "version" => version = Some(unquote(value)),
                "edition" => edition = Some(unquote(value)),
                "build" => build_value = Some(value.to_string()),
                _ => {}
            },
            Section::Lib => {
                if key == "name" {
                    lib_name = Some(unquote(value));
                }
            }
            Section::Bin => {
                if bin_sections == 1 && key == "name" {
                    bin_name = Some(unquote(value));
                }
            }
            Section::Workspace => {
                if key == "members" {
                    for member in parse_array_strings(value) {
                        if workspace_members.len() >= MAX_MEMBERS {
                            break;
                        }
                        let normalized = normalize_relative_path("", &member);
                        if !normalized.is_empty() {
                            workspace_members.push(normalized);
                        }
                    }
                }
            }
            Section::Deps { kind } => {
                add_dependency_entry(*kind, key_raw, value, &mut deps);
            }
            Section::DepTable {
                kind,
                name: dep_name,
            } => {
                update_dependency_table(*kind, dep_name, &key, value, &mut deps);
            }
            Section::Other => {}
        }
    }

    let name = name?;
    if name.is_empty() {
        return None;
    }

    let build_rs = match build_value.as_deref() {
        Some(raw) if parse_bool(raw) == Some(false) => None,
        Some(raw) => {
            let cleaned = unquote(raw);
            if cleaned.is_empty() {
                None
            } else if cleaned.eq_ignore_ascii_case("true") {
                Some(join_path(&manifest_dir, "build.rs"))
            } else {
                Some(normalize_relative_path(&manifest_dir, &cleaned))
            }
        }
        None => Some(join_path(&manifest_dir, "build.rs")),
    };

    Some(PackageFact {
        manifest,
        name,
        version,
        lib_name,
        bin_name,
        edition,
        root_dir: Some(manifest_dir),
        deps,
        build_rs,
        workspace_members,
    })
}

// ---------------------------------------------------------------------------
// Sections and dependencies
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum DepKind {
    Normal,
    Dev,
    Build,
}

impl DepKind {
    fn word(self) -> &'static str {
        match self {
            DepKind::Normal => "normal",
            DepKind::Dev => "dev",
            DepKind::Build => "build",
        }
    }
}

enum Section {
    Other,
    Package,
    Lib,
    Bin,
    Workspace,
    Deps { kind: DepKind },
    DepTable { kind: DepKind, name: String },
}

fn parse_section(line: &str) -> Section {
    let t = line.trim();

    if t.starts_with("[[") && t.ends_with("]]") && t.len() >= 4 {
        let inner = t[2..t.len() - 2].trim();
        return if inner == "bin" {
            Section::Bin
        } else {
            Section::Other
        };
    }

    if !(t.starts_with('[') && t.ends_with(']')) || t.len() < 2 {
        return Section::Other;
    }
    let inner = t[1..t.len() - 1].trim();
    match inner {
        "package" => return Section::Package,
        "lib" => return Section::Lib,
        "workspace" => return Section::Workspace,
        _ => {}
    }

    let segments: Vec<String> = split_top_level(inner, '.')
        .into_iter()
        .map(|part| unquote(part.trim()))
        .collect();

    if segments.is_empty() || segments[0] == "workspace" {
        return Section::Other;
    }

    if segments.len() == 1 {
        if let Some(kind) = dep_kind(&segments[0]) {
            return Section::Deps { kind };
        }
        return Section::Other;
    }

    if segments.len() == 2 {
        if let Some(kind) = dep_kind(&segments[0]) {
            if !segments[1].is_empty() {
                return Section::DepTable {
                    kind,
                    name: segments[1].clone(),
                };
            }
        }
    }

    if segments.len() >= 3 && segments[0] == "target" {
        let last = segments.len() - 1;
        if let Some(kind) = dep_kind(&segments[last]) {
            return Section::Deps { kind };
        }
        if let Some(kind) = dep_kind(&segments[last - 1]) {
            if !segments[last].is_empty() {
                return Section::DepTable {
                    kind,
                    name: segments[last].clone(),
                };
            }
        }
    }

    Section::Other
}

fn dep_kind(word: &str) -> Option<DepKind> {
    match word {
        "dependencies" => Some(DepKind::Normal),
        "dev-dependencies" => Some(DepKind::Dev),
        "build-dependencies" => Some(DepKind::Build),
        _ => None,
    }
}

fn is_bin_array_header(line: &str) -> bool {
    let t = line.trim();
    t.len() >= 4
        && t.starts_with("[[")
        && t.ends_with("]]")
        && t[2..t.len() - 2].trim() == "bin"
}

fn add_dependency_entry(
    kind: DepKind,
    key: &str,
    value: &str,
    deps: &mut Vec<DependencyFact>,
) {
    let (name_raw, suffix) = split_dependency_key(key);
    let name = unquote(name_raw.trim());
    if name.is_empty() {
        return;
    }

    if let Some(suffix) = suffix {
        if suffix.trim() == "workspace" && parse_bool(value) == Some(true) {
            let dep = DependencyFact {
                name,
                path: None,
                resolved_manifest: None,
                kind: "workspace".to_string(),
                optional: false,
                workspace: true,
            };
            upsert_dep(deps, dep, kind);
        }
        return;
    }

    let mut dep = DependencyFact {
        name,
        path: None,
        resolved_manifest: None,
        kind: kind.word().to_string(),
        optional: false,
        workspace: false,
    };

    let value = value.trim();
    if value.starts_with('{') {
        for (field, field_value) in parse_inline_table(value) {
            match field.as_str() {
                "path" => {
                    let path = unquote(&field_value);
                    if !path.is_empty() {
                        dep.path = Some(normalize_dependency_path(&path));
                    }
                }
                "optional" => dep.optional = parse_bool(&field_value) == Some(true),
                "workspace" => dep.workspace = parse_bool(&field_value) == Some(true),
                _ => {}
            }
        }
    }

    if dep.workspace {
        dep.kind = "workspace".to_string();
    }
    upsert_dep(deps, dep, kind);
}

fn ensure_dep(deps: &mut Vec<DependencyFact>, kind: DepKind, name: &str) {
    if name.is_empty() {
        return;
    }
    if deps
        .iter()
        .any(|d| d.name == name && (d.kind == kind.word() || d.kind == "workspace"))
    {
        return;
    }
    if deps.len() >= MAX_DEPS {
        return;
    }
    deps.push(DependencyFact {
        name: name.to_string(),
        path: None,
        resolved_manifest: None,
        kind: kind.word().to_string(),
        optional: false,
        workspace: false,
    });
}

fn update_dependency_table(
    kind: DepKind,
    name: &str,
    key: &str,
    value: &str,
    deps: &mut Vec<DependencyFact>,
) {
    let Some(dep) = deps
        .iter_mut()
        .find(|d| d.name == name && (d.kind == kind.word() || d.kind == "workspace"))
    else {
        return;
    };

    match key {
        "path" => {
            let path = unquote(value);
            if !path.is_empty() {
                dep.path = Some(normalize_dependency_path(&path));
            }
        }
        "optional" => dep.optional = parse_bool(value) == Some(true),
        "workspace" => {
            dep.workspace = parse_bool(value) == Some(true);
            if dep.workspace {
                dep.kind = "workspace".to_string();
            }
        }
        _ => {}
    }
}

fn upsert_dep(deps: &mut Vec<DependencyFact>, dep: DependencyFact, base: DepKind) {
    let base_word = base.word();
    if let Some(existing) = deps.iter_mut().find(|d| {
        d.name == dep.name
            && (d.kind == base_word || d.kind == "workspace" || d.kind == dep.kind)
    }) {
        if dep.path.is_some() {
            existing.path = dep.path;
        }
        existing.optional |= dep.optional;
        existing.workspace |= dep.workspace;
        if existing.workspace {
            existing.kind = "workspace".to_string();
        }
        return;
    }
    if deps.len() < MAX_DEPS {
        deps.push(dep);
    }
}

/// Split a dependency key such as `foo`, `"foo.bar"` or `foo.workspace`.
fn split_dependency_key(key: &str) -> (&str, Option<String>) {
    let key = key.trim();
    if key.starts_with('"') || key.starts_with('\'') {
        let Some(quote) = key.chars().next() else {
            return (key, None);
        };
        let mut escaped = false;
        let mut end = None;
        for (index, c) in key.char_indices().skip(1) {
            if escaped {
                escaped = false;
                continue;
            }
            if c == '\\' && quote == '"' {
                escaped = true;
                continue;
            }
            if c == quote {
                end = Some(index);
                break;
            }
        }
        if let Some(end) = end {
            let base = &key[..=end];
            let rest = key[end + 1..].trim();
            let suffix = rest.trim_start_matches('.').trim();
            return (
                base,
                if suffix.is_empty() {
                    None
                } else {
                    Some(suffix.to_string())
                },
            );
        }
        return (key, None);
    }

    if let Some(position) = key.rfind('.') {
        let base = key[..position].trim();
        let suffix = key[position + 1..].trim();
        if !base.is_empty() && !suffix.is_empty() {
            return (base, Some(suffix.to_string()));
        }
    }
    (key, None)
}

fn parse_inline_table(value: &str) -> Vec<(String, String)> {
    let mut t = value.trim();
    if let Some(rest) = t.strip_prefix('{') {
        t = rest;
    }
    if let Some(rest) = t.strip_suffix('}') {
        t = rest;
    }

    let mut out = Vec::new();
    for part in split_top_level(t, ',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if let Some((key, value)) = split_key_value(part) {
            out.push((unquote(key.trim()), value.trim().to_string()));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Small TOML subset helpers
// ---------------------------------------------------------------------------

/// Physical lines merged while an array/inline table is still open. Comments
/// are removed outside strings and CRLF is tolerated.
fn logical_lines(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut acc: Option<String> = None;
    let mut depth = 0i32;

    for raw in text.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let stripped = strip_comment(raw);
        let line = stripped.trim();
        let delta = bracket_depth(line);

        match acc.as_mut() {
            Some(buffer) => {
                if !line.is_empty() {
                    buffer.push(' ');
                    buffer.push_str(line);
                }
                depth += delta;
                if depth <= 0 {
                    depth = 0;
                    out.push(buffer.trim().to_string());
                    acc = None;
                }
            }
            None => {
                if line.is_empty() {
                    continue;
                }
                if delta > 0 {
                    depth = delta;
                    acc = Some(line.to_string());
                } else {
                    out.push(line.to_string());
                }
            }
        }
    }

    if let Some(buffer) = acc {
        if !buffer.trim().is_empty() {
            out.push(buffer.trim().to_string());
        }
    }
    out
}

fn strip_comment(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut quote: Option<char> = None;
    let mut escaped = false;

    for c in line.chars() {
        if let Some(q) = quote {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' && q == '"' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        if c == '#' {
            break;
        }
        if c == '"' || c == '\'' {
            quote = Some(c);
        }
        out.push(c);
    }
    out
}

fn bracket_depth(line: &str) -> i32 {
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;

    for c in line.chars() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' && q == '"' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '[' | '{' => depth += 1,
            ']' | '}' => depth -= 1,
            _ => {}
        }
    }
    depth
}

fn split_key_value(text: &str) -> Option<(&str, &str)> {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut depth = 0i32;

    for (index, c) in text.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' && q == '"' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '[' | '{' | '(' => depth += 1,
            ']' | '}' | ')' => depth -= 1,
            '=' if depth == 0 => return Some((&text[..index], &text[index + 1..])),
            _ => {}
        }
    }
    None
}

fn split_top_level(text: &str, separator: char) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut depth = 0i32;

    for (index, c) in text.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' && q == '"' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '[' | '{' | '(' => depth += 1,
            ']' | '}' | ')' => depth -= 1,
            _ => {}
        }
        if c == separator && depth == 0 {
            out.push(&text[start..index]);
            start = index + c.len_utf8();
        }
    }
    out.push(&text[start..]);
    out
}

fn parse_array_strings(value: &str) -> Vec<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;

    while i < bytes.len() {
        let quote = bytes[i];
        if quote != b'"' && quote != b'\'' {
            i += 1;
            continue;
        }
        let start = i;
        let mut j = i + 1;
        while j < bytes.len() {
            if quote == b'"' && bytes[j] == b'\\' {
                j = j.saturating_add(2);
                continue;
            }
            if bytes[j] == quote {
                j += 1;
                break;
            }
            j += 1;
        }
        if start < bytes.len() && j <= bytes.len() {
            let parsed = unquote(&value[start..j]);
            if !parsed.is_empty() {
                out.push(parsed);
            }
        }
        i = j.max(i + 1);
    }
    out
}

fn unquote(raw: &str) -> String {
    let t = raw.trim();
    let Some(first) = t.chars().next() else {
        return String::new();
    };
    if first != '"' && first != '\'' {
        return t.to_string();
    }

    let mut body = &t[first.len_utf8()..];
    if let Some(stripped) = body.strip_suffix(first) {
        body = stripped;
    }
    if first == '\'' {
        return body.to_string();
    }

    let mut out = String::with_capacity(body.len());
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn parse_bool(value: &str) -> Option<bool> {
    match value.trim() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn manifest_dir(manifest: &str) -> String {
    match manifest.rfind('/') {
        Some(position) => manifest[..position].trim_end_matches('/').to_string(),
        None => String::new(),
    }
}

fn join_path(dir: &str, file: &str) -> String {
    if dir.is_empty() {
        file.to_string()
    } else {
        format!("{dir}/{file}")
    }
}

/// Normalize a dependency's literal path (relative to its manifest) without
/// resolving it against the filesystem. `resolved_manifest` is the index's job.
fn normalize_dependency_path(raw: &str) -> String {
    let normalized = normalize_relative_path("", raw);
    if normalized.is_empty() && !raw.trim().is_empty() {
        ".".to_string()
    } else {
        normalized
    }
}

/// Lexically normalize a path relative to `base_dir` (project-relative).
/// `.` and `..` are resolved without consulting the filesystem.
fn normalize_relative_path(base_dir: &str, raw: &str) -> String {
    let raw = raw.trim().replace('\\', "/");
    if raw.is_empty() {
        return String::new();
    }

    let absolute = raw.starts_with('/')
        || (raw.len() >= 3
            && raw.as_bytes()[0].is_ascii_alphabetic()
            && raw.as_bytes()[1] == b':');

    let base = base_dir.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    if !absolute {
        for part in base.split('/') {
            if part.is_empty() || part == "." {
                continue;
            }
            parts.push(part);
        }
    }

    for part in raw.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if let Some(last) = parts.last() {
                    if *last != ".." && !(last.len() == 2 && last.as_bytes()[1] == b':') {
                        parts.pop();
                        continue;
                    }
                }
                if !absolute {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }

    let joined = parts.join("/");
    if absolute && raw.starts_with('/') {
        if joined.is_empty() {
            "/".to_string()
        } else {
            format!("/{joined}")
        }
    } else {
        joined
    }
}

fn looks_like_cargo_manifest(text: &str) -> bool {
    let text = text.trim_start_matches('\u{feff}');
    for raw in text.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let line = strip_comment(raw);
        let line = line.trim();
        if line.is_empty() || !line.starts_with('[') {
            continue;
        }
        if is_bin_array_header(line) {
            return true;
        }
        if !matches!(parse_section(line), Section::Other) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_window_manifest() {
        let text = include_str!("../../../window/Cargo.toml");
        let package = parse_package("window/Cargo.toml", text).expect("window package");
        assert_eq!(package.manifest, "window/Cargo.toml");
        assert_eq!(package.name, "fractal-window");
        assert_eq!(package.version.as_deref(), Some("0.1.0"));
        assert_eq!(package.edition.as_deref(), Some("2024"));
        assert_eq!(package.root_dir.as_deref(), Some("window"));
        assert_eq!(package.build_rs.as_deref(), Some("window/build.rs"));

        let execution = package
            .deps
            .iter()
            .find(|d| d.name == "fractal-execution")
            .expect("fractal-execution dependency");
        assert_eq!(execution.path.as_deref(), Some("../execution"));
        assert_eq!(execution.kind, "normal");
        assert!(!execution.workspace);

        assert!(package
            .deps
            .iter()
            .any(|d| d.name == "slint-build" && d.kind == "build"));
        assert!(package
            .deps
            .iter()
            .any(|d| d.name == "i-slint-common" && d.kind == "normal"));
    }

    #[test]
    fn parses_real_mem_manifest_lib_bin_and_production_staging_dep() {
        let text = include_str!("../../../mem/Cargo.toml");
        let package = parse_package("mem/Cargo.toml", text).expect("mem package");
        assert_eq!(package.name, "fractal-mem");
        assert_eq!(package.lib_name.as_deref(), Some("fractal_mem"));
        assert_eq!(package.bin_name.as_deref(), Some("fractal-mem"));
        assert_eq!(package.root_dir.as_deref(), Some("mem"));
        assert_eq!(package.build_rs.as_deref(), Some("mem/build.rs"));
        let tempfile = package
            .deps
            .iter()
            .find(|d| d.name == "tempfile")
            .expect("tempfile production staging dependency");
        assert_eq!(tempfile.kind, "normal");
    }

    #[test]
    fn inline_path_dependency_stays_manifest_relative() {
        let text = "[package]\r\n\
                    name = \"consumer\" # inline comment\r\n\
                    version = \"0.1.0\"\r\n\
                    \r\n\
                    [dependencies]\r\n\
                    mem = { path = \"../mem\", version = \"0.1\", optional = true } # dep\r\n";
        let package = parse_package("window/Cargo.toml", text).expect("package");
        let dep = package
            .deps
            .iter()
            .find(|d| d.name == "mem")
            .expect("mem dependency");
        assert_eq!(dep.path.as_deref(), Some("../mem"));
        assert!(dep.optional);
        assert_eq!(dep.kind, "normal");
        assert!(!dep.workspace);
    }

    #[test]
    fn dependency_table_sections_are_supported() {
        let text = "[package]\n\
                    name = \"app\"\n\
                    \n\
                    [dependencies.foo]\n\
                    path = \"../foo\"\n\
                    optional = true\n\
                    \n\
                    [dev-dependencies.bar]\n\
                    path = \"./bar\"\n";
        let package = parse_package("crates/app/Cargo.toml", text).expect("package");
        let foo = package
            .deps
            .iter()
            .find(|d| d.name == "foo")
            .expect("foo dependency");
        assert_eq!(foo.path.as_deref(), Some("../foo"));
        assert!(foo.optional);
        assert_eq!(foo.kind, "normal");
        let bar = package
            .deps
            .iter()
            .find(|d| d.name == "bar")
            .expect("bar dependency");
        assert_eq!(bar.path.as_deref(), Some("bar"));
        assert_eq!(bar.kind, "dev");
    }

    #[test]
    fn workspace_members_multiline_and_root_dir() {
        let text = "[package]\n\
                    name = \"root\"\n\
                    \n\
                    [workspace]\n\
                    members = [\n\
                    \x20   \"mem\", # memory\n\
                    \x20   \"window\",\n\
                    ]\n";
        let package = parse_package("Cargo.toml", text).expect("package");
        assert_eq!(package.root_dir.as_deref(), Some(""));
        assert_eq!(package.build_rs.as_deref(), Some("build.rs"));
        assert_eq!(package.workspace_members, vec!["mem", "window"]);
    }

    #[test]
    fn non_cargo_toml_returns_none_and_is_noted() {
        let text = "[tool.foo]\nname = \"x\"\nversion = \"1\"\n";
        assert!(parse_package("config.toml", text).is_none());
        let facts = extract_file("config.toml", text.as_bytes());
        assert_eq!(facts.kind, FileKind::Toml);
        assert_eq!(facts.parse, ParseState::Ok);
        assert_eq!(facts.parse_note.as_deref(), Some("not a cargo manifest"));
        assert!(facts.symbols.is_empty());
    }

    #[test]
    fn build_false_workspace_dependency_and_first_bin() {
        let text = "[package]\n\
                    name = \"no-build\"\n\
                    build = false\n\
                    \n\
                    [[bin]]\n\
                    name = \"one\"\n\
                    path = \"src/one.rs\"\n\
                    \n\
                    [[bin]]\n\
                    name = \"two\"\n\
                    path = \"src/two.rs\"\n\
                    \n\
                    [dependencies]\n\
                    serde.workspace = true\n\
                    serde_json = { workspace = true }\n";
        let package = parse_package("Cargo.toml", text).expect("package");
        assert_eq!(package.bin_name.as_deref(), Some("one"));
        assert_eq!(package.build_rs, None);
        let serde = package
            .deps
            .iter()
            .find(|d| d.name == "serde")
            .expect("serde");
        assert!(serde.workspace);
        assert_eq!(serde.kind, "workspace");
        let serde_json = package
            .deps
            .iter()
            .find(|d| d.name == "serde_json")
            .expect("serde_json");
        assert!(serde_json.workspace);
    }

    #[test]
    fn comments_inside_strings_and_crlf_are_handled() {
        let text = "[package]\r\n\
                    name = \"x#y\" # trailing comment\r\n\
                    \r\n\
                    [dependencies]\r\n\
                    foo = { path = \"../foo#bar\" } # another\r\n";
        let package = parse_package("crates/app/Cargo.toml", text).expect("package");
        assert_eq!(package.name, "x#y");
        let foo = package.deps.iter().find(|d| d.name == "foo").expect("foo");
        assert_eq!(foo.path.as_deref(), Some("../foo#bar"));
    }

    #[test]
    fn cargo_workspace_without_package_is_still_a_cargo_manifest() {
        let text = "[workspace]\nmembers = [\"mem\"]\n";
        assert!(parse_package("Cargo.toml", text).is_none());
        let facts = extract_file("Cargo.toml", text.as_bytes());
        assert_eq!(facts.parse_note.as_deref(), Some("cargo manifest"));
    }

    #[test]
    fn windows_manifest_rel_and_windows_path_are_normalized() {
        let text = "[package]\nname = \"x\"\n[dependencies]\nmem = { path = \"..\\\\mem\" }\n";
        let package = parse_package("window\\Cargo.toml", text).expect("package");
        assert_eq!(package.manifest, "window/Cargo.toml");
        assert_eq!(package.root_dir.as_deref(), Some("window"));
        let dep = package.deps.iter().find(|d| d.name == "mem").expect("mem");
        assert_eq!(dep.path.as_deref(), Some("../mem"));
    }

    #[test]
    fn malformed_inputs_do_not_panic() {
        let cases = [
            "[[\n",
            "[package]\n",
            "[package]\nname = \n",
            "[package]\nname = \"x\"\n[dependencies]\nfoo = { path = \"../foo\"\n",
            "[package]\nname = \"x\"\n[dependencies]\nfoo = \"1\n",
        ];
        for text in cases {
            let _ = extract_file("x/Cargo.toml", text.as_bytes());
            let _ = parse_package("x/Cargo.toml", text);
        }
        let _ = extract_file("bad/Cargo.toml", &[0xff, 0xfe, b'[', b'p']);
    }
}
