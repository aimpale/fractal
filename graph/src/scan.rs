//! Bounded, read-only project scan.
//!
//! The scanner walks actual directory entries, never follows symlinks,
//! junctions or reparse points, applies the built-in deny boundary and the
//! project's `.gitignore`, and hashes the exact bytes it read. It does not use
//! Git commands, mtimes, HEAD, filters or the object store.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use crate::model::{
    sha256_hex, count_lines, Coverage, ExtCount, FileDigest, FileKind, ParseState, SnapshotManifest,
    EXTRACTOR_ID, INDEX_SCHEMA, SNAPSHOT_SCHEMA,
};
use crate::policy::{denied_component, glob_match, Policy};

#[cfg(windows)]
mod windows;

pub const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_DEPTH: usize = 64;
const SUPPORTED_EXT: &[&str] = &["rs", "slint", "md", "markdown", "toml"];
const UNSUPPORTED_EXT: &[&str] = &[
    "py", "pyi", "js", "mjs", "cjs", "jsx", "ts", "tsx", "go", "c", "cc", "cpp", "cxx", "h",
    "hpp", "hh", "java", "kt", "kts", "cs", "rb", "php", "swift", "scala", "lua", "sh", "ps1",
    "bat", "cmd", "html", "css", "scss", "vue", "svelte", "json", "yaml", "yml",
];

#[derive(Clone, Debug)]
pub struct ScannedFile {
    pub rel: String,
    pub abs: PathBuf,
    pub kind: FileKind,
    pub bytes: u64,
    pub sha256: String,
    pub line_count: u32,
    pub parse: ParseState,
    /// Only present when the caller asked to keep bytes for parsing.
    pub content: Option<Vec<u8>>,
}

#[derive(Clone, Debug, Default)]
pub struct ScanOutcome {
    pub files: Vec<ScannedFile>,
    /// `.gitignore` and other scope-defining files that are hashed but not parsed.
    pub extra_inputs: Vec<ScannedFile>,
    pub unsupported: Vec<ExtCount>,
    pub denied: usize,
    pub skipped_symlinks: usize,
    pub skipped_ignored: usize,
    pub oversize: usize,
    pub unreadable: usize,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct ScanOptions {
    pub keep_bytes: bool,
    pub exclude_abs: Option<PathBuf>,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            keep_bytes: false,
            exclude_abs: None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ChangeSet {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub modified: Vec<String>,
}

impl ChangeSet {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.modified.is_empty()
    }

    pub fn paths(&self) -> Vec<String> {
        let mut out = Vec::new();
        out.extend(self.added.iter().cloned());
        out.extend(self.removed.iter().cloned());
        out.extend(self.modified.iter().cloned());
        out.sort();
        out.dedup();
        out
    }
}

#[derive(Clone, Debug)]
struct IgnoreRule {
    base: String,
    pattern: String,
    negated: bool,
    dir_only: bool,
    anchored: bool,
}

#[derive(Default)]
struct WalkState {
    out: ScanOutcome,
    unsupported: BTreeMap<String, usize>,
    exclude_key: Option<String>,
}

/// Canonicalize a path and remove the Windows verbatim prefix for display and
/// deterministic comparisons. This does not follow symlinks inside the project;
/// callers use the result only for the explicitly selected root/policy.
pub fn canonical_plain(path: &Path) -> io::Result<PathBuf> {
    let canonical = fs::canonicalize(path)?;
    Ok(strip_verbatim(canonical))
}

pub fn strip_verbatim(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let text = path.to_string_lossy();
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            return PathBuf::from(rest.to_string());
        }
    }
    path
}

/// Resolve the nearest existing ancestor (including junction/symlink
/// components) and append the not-yet-created suffix. Used before accepting a
/// data directory outside the project root.
pub fn canonicalize_nearest(path: &Path) -> io::Result<PathBuf> {
    let absolute = absolute_lexical(path);
    let mut existing = absolute.as_path();
    let mut suffix: Vec<std::ffi::OsString> = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            break;
        };
        suffix.push(name.to_os_string());
        let Some(parent) = existing.parent() else {
            break;
        };
        existing = parent;
    }
    let mut resolved = canonical_plain(existing)?;
    for part in suffix.into_iter().rev() {
        resolved.push(part);
    }
    Ok(resolved)
}

/// Comparison key: forward slashes, and lower case on Windows.
pub fn path_key(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let text = text.trim_end_matches('/');
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text.to_string()
    }
}

pub fn rel_key(rel: &str) -> String {
    let text = rel.replace('\\', "/");
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

/// Lexically absolute path without touching the filesystem (used to reject a
/// data directory inside the project even before it exists).
pub fn absolute_lexical(path: &Path) -> PathBuf {
    let base = if path.is_absolute() {
        PathBuf::new()
    } else {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
    };
    let joined = base.join(path);
    let mut out = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

pub fn scan(root: &Path, policy: &Policy, options: &ScanOptions) -> io::Result<ScanOutcome> {
    policy.check_root(root).map_err(|message| io::Error::new(io::ErrorKind::PermissionDenied, message))?;
    let meta = fs::metadata(root)?;
    if !meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "selected root is not a directory",
        ));
    }
    let mut state = WalkState {
        out: ScanOutcome::default(),
        unsupported: BTreeMap::new(),
        exclude_key: options.exclude_abs.as_ref().map(|p| path_key(p)),
    };
    let mut rules: Vec<IgnoreRule> = Vec::new();
    visit(root, root, "", 0, &mut rules, policy, options, &mut state)?;
    state.out.unsupported = state
        .unsupported
        .into_iter()
        .map(|(ext, count)| ExtCount { ext, count })
        .collect();
    state.out.files.sort_by_key(|f| rel_key(&f.rel));
    state.out.extra_inputs.sort_by_key(|f| rel_key(&f.rel));
    Ok(state.out)
}

#[allow(clippy::too_many_arguments)]
fn visit(
    root: &Path,
    dir: &Path,
    rel_dir: &str,
    depth: usize,
    parent_rules: &[IgnoreRule],
    policy: &Policy,
    options: &ScanOptions,
    state: &mut WalkState,
) -> io::Result<()> {
    if depth > MAX_DEPTH {
        state
            .out
            .notes
            .push("directory depth limit reached; deeper entries excluded".to_string());
        return Ok(());
    }
    #[cfg(windows)]
    let _directory_guard = windows::open_checked(root, dir, policy, true)?;
    // Read this directory's .gitignore before its entries. The file itself is a
    // scope input, so its bytes participate in freshness.
    let mut rules = parent_rules.to_vec();
    let gitignore = dir.join(".gitignore");
    let ignore_meta = match fs::symlink_metadata(&gitignore) {
        Ok(meta) => Some(meta),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    if let Some(meta) = ignore_meta {
        let rel = rel_join(rel_dir, ".gitignore");
        if is_reparse(&meta) || !meta.is_file() || policy.is_denied_path(&rel, false) {
            state.out.unreadable += 1;
            state.out.notes.push("scope-defining ignore file is not safely readable; subtree not scanned".into());
            return Ok(());
        }
        if !is_reparse(&meta) && meta.is_file() {
            match read_bounded(root, &gitignore, policy, MAX_FILE_BYTES) {
                Ok(bytes) => {
                    let text = String::from_utf8_lossy(&bytes);
                    rules.extend(parse_gitignore(&text, rel_dir));
                    state.out.extra_inputs.push(ScannedFile {
                        rel,
                        abs: gitignore.clone(),
                        kind: FileKind::Other,
                        bytes: bytes.len() as u64,
                        sha256: sha256_hex(&bytes),
                        line_count: count_lines(&bytes),
                        parse: ParseState::NotParsed,
                        content: None,
                    });
                }
                Err(_) => {
                    state.out.unreadable += 1;
                    state.out.notes.push("scope-defining ignore file could not be read; subtree not scanned".into());
                    return Ok(());
                }
            }
        }
    }

    let mut entries: Vec<PathBuf> = match fs::read_dir(dir) {
        Ok(rd) => {
            let mut paths = Vec::new();
            for entry in rd {
                match entry {
                    Ok(entry) => paths.push(entry.path()),
                    Err(_) => state.out.unreadable += 1,
                }
            }
            paths
        },
        Err(_) => {
            state.out.unreadable += 1;
            return Ok(());
        }
    };
    entries.sort_by_key(|p| {
        p.file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    });
    for path in entries {
        let name = match path.file_name() {
            Some(n) => n.to_string_lossy().to_string(),
            None => continue,
        };
        let rel = rel_join(rel_dir, &name);
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(_) => {
                state.out.unreadable += 1;
                continue;
            }
        };
        if is_reparse(&meta) {
            state.out.skipped_symlinks += 1;
            continue;
        }
        if let Some(exclude) = &state.exclude_key {
            let key = path_key(&path);
            if key == *exclude || key.starts_with(&format!("{exclude}/")) {
                state.out.denied += 1;
                continue;
            }
        }
        if meta.is_dir() {
            if denied_component(&rel, true) || policy.is_denied_path(&rel, true) {
                state.out.denied += 1;
                continue;
            }
            if name.starts_with('.') && name != ".cargo" {
                state.out.skipped_ignored += 1;
                continue;
            }
            if git_ignored(&rules, &rel, true) {
                state.out.skipped_ignored += 1;
                continue;
            }
            visit(
                root,
                &path,
                &rel,
                depth + 1,
                &rules,
                policy,
                options,
                state,
            )?;
            continue;
        }
        if !meta.is_file() {
            state.out.skipped_ignored += 1;
            continue;
        }
        if denied_component(&rel, false) || policy.is_denied_path(&rel, false) {
            state.out.denied += 1;
            continue;
        }
        if git_ignored(&rules, &rel, false) {
            state.out.skipped_ignored += 1;
            continue;
        }
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let supported = SUPPORTED_EXT.contains(&ext.as_str());
        if !supported {
            if UNSUPPORTED_EXT.contains(&ext.as_str()) {
                *state.unsupported.entry(ext).or_insert(0) += 1;
            }
            continue;
        }
        if meta.len() > MAX_FILE_BYTES {
            state.out.oversize += 1;
            continue;
        }
        let bytes = match read_bounded(root, &path, policy, MAX_FILE_BYTES) {
            Ok(b) => b,
            Err(_) => {
                state.out.unreadable += 1;
                continue;
            }
        };
        let sha = sha256_hex(&bytes);
        let kind = FileKind::of_path(&rel);
        let content = if options.keep_bytes {
            Some(bytes.clone())
        } else {
            None
        };
        state.out.files.push(ScannedFile {
            rel,
            abs: path,
            kind,
            bytes: bytes.len() as u64,
            sha256: sha,
            line_count: count_lines(&bytes),
            parse: ParseState::NotParsed,
            content,
        });
    }
    Ok(())
}

fn read_bounded(root: &Path, path: &Path, policy: &Policy, max: u64) -> io::Result<Vec<u8>> {
    #[cfg(windows)]
    let file = windows::open_checked(root, path, policy, false)?;
    #[cfg(not(windows))]
    let file = {
        let _ = (root, policy);
        if is_reparse(&fs::symlink_metadata(path)?) {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "reparse source refused"));
        }
        fs::File::open(path)?
    };
    let meta = file.metadata()?;
    if meta.len() > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file exceeds scan limit",
        ));
    }
    let mut bytes = Vec::new();
    file.take(max.saturating_add(1)).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file grew beyond the scan limit while being read",
        ));
    }
    Ok(bytes)
}

/// Explicit caller-selected policy is a control input, not indexed source.
/// Bound its bytes and refuse closed namespaces/aliases before reading it.
pub(crate) fn read_control_file(path: &Path, max: u64) -> io::Result<Vec<u8>> {
    if crate::policy::protected_namespace(path) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "protected policy path"));
    }
    #[cfg(windows)]
    let file = windows::open_control(path)?;
    #[cfg(not(windows))]
    let file = {
        let actual = canonical_plain(path)?;
        if crate::policy::protected_namespace(&actual) || is_reparse(&fs::symlink_metadata(path)?) {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "protected policy path"));
        }
        fs::File::open(path)?
    };
    let mut bytes = Vec::new();
    file.take(max.saturating_add(1)).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max { return Err(io::Error::new(io::ErrorKind::InvalidData, "policy file exceeds limit")); }
    Ok(bytes)
}

#[cfg(windows)]
fn is_reparse(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || meta.file_type().is_symlink()
}

#[cfg(not(windows))]
fn is_reparse(meta: &fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

fn rel_join(base: &str, name: &str) -> String {
    if base.is_empty() {
        name.replace('\\', "/")
    } else {
        format!("{}/{}", base.trim_end_matches('/'), name.replace('\\', "/"))
    }
}

fn parse_gitignore(text: &str, base: &str) -> Vec<IgnoreRule> {
    let mut out = Vec::new();
    for raw in text.lines() {
        let mut line = raw.trim_end_matches('\r').trim().to_string();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with("\\#") {
            line = line[1..].to_string();
        }
        let negated = line.starts_with('!');
        if negated {
            line = line[1..].to_string();
        }
        let dir_only = line.ends_with('/');
        if dir_only {
            line.pop();
        }
        let anchored = line.starts_with('/');
        if anchored {
            line.remove(0);
        }
        if line.is_empty() {
            continue;
        }
        out.push(IgnoreRule {
            base: base.trim_matches('/').to_string(),
            pattern: line.replace('\\', "/"),
            negated,
            dir_only,
            anchored,
        });
    }
    out
}

fn git_ignored(rules: &[IgnoreRule], rel: &str, is_dir: bool) -> bool {
    let rel = rel.trim_matches('/');
    let mut ignored = false;
    for rule in rules {
        if rule.dir_only && !is_dir {
            continue;
        }
        if !rule.base.is_empty() {
            let prefix = format!("{}/", rule.base);
            if !rel.starts_with(&prefix) {
                continue;
            }
        }
        let sub = if rule.base.is_empty() {
            rel
        } else {
            &rel[rule.base.len() + 1..]
        };
        let matched = if rule.anchored || rule.pattern.contains('/') {
            glob_match(&rule.pattern, sub, is_dir)
        } else {
            let name = sub.rsplit('/').next().unwrap_or(sub);
            glob_match(&rule.pattern, name, is_dir)
        };
        if matched {
            ignored = !rule.negated;
        }
    }
    ignored
}

pub fn digest_files(files: &[ScannedFile], extras: &[ScannedFile]) -> String {
    let mut lines = Vec::new();
    for f in files {
        lines.push(format!("{}={}", rel_key(&f.rel), f.sha256));
    }
    for f in extras {
        lines.push(format!("extra:{}={}", rel_key(&f.rel), f.sha256));
    }
    lines.sort();
    sha256_hex(lines.join("\n").as_bytes())
}

pub fn scope_digest(
    root_key: &str,
    policy_hash: &str,
    files: &[ScannedFile],
    extras: &[ScannedFile],
) -> String {
    let mut lines = vec![
        format!("schema={SNAPSHOT_SCHEMA}"),
        format!("extractor={EXTRACTOR_ID}"),
        format!("index_schema={INDEX_SCHEMA}"),
        format!("root={root_key}"),
        format!("policy={policy_hash}"),
    ];
    lines.push(format!("files={}", digest_files(files, extras)));
    sha256_hex(lines.join("\n").as_bytes())
}

pub fn compare_scans(old: &ScanOutcome, new: &ScanOutcome) -> ChangeSet {
    let mut a: BTreeMap<String, (String, String)> = BTreeMap::new();
    for f in old.files.iter().chain(old.extra_inputs.iter()) {
        a.insert(rel_key(&f.rel), (f.rel.clone(), f.sha256.clone()));
    }
    let mut b: BTreeMap<String, (String, String)> = BTreeMap::new();
    for f in new.files.iter().chain(new.extra_inputs.iter()) {
        b.insert(rel_key(&f.rel), (f.rel.clone(), f.sha256.clone()));
    }
    let mut change = ChangeSet::default();
    for (k, (rel, v)) in &b {
        match a.get(k) {
            None => change.added.push(rel.clone()),
            Some((_, old_v)) if old_v != v => change.modified.push(rel.clone()),
            _ => {}
        }
    }
    for (k, (rel, _)) in &a {
        if !b.contains_key(k) {
            change.removed.push(rel.clone());
        }
    }
    change.added.sort();
    change.removed.sort();
    change.modified.sort();
    change
}

pub fn manifest_from_scan(
    root: &Path,
    policy: &Policy,
    outcome: &ScanOutcome,
    project_id: &str,
    created_at_ms: u64,
) -> SnapshotManifest {
    let root_key = path_key(root);
    let scope = scope_digest(&root_key, &policy.hash, &outcome.files, &outcome.extra_inputs);
    let files = outcome
        .files
        .iter()
        .map(|f| FileDigest {
            rel: f.rel.clone(),
            kind: f.kind,
            bytes: f.bytes,
            sha256: f.sha256.clone(),
            line_count: f.line_count,
            parse: f.parse,
        })
        .collect();
    let extra_inputs = outcome
        .extra_inputs
        .iter()
        .map(|f| FileDigest {
            rel: f.rel.clone(),
            kind: f.kind,
            bytes: f.bytes,
            sha256: f.sha256.clone(),
            line_count: f.line_count,
            parse: ParseState::NotParsed,
        })
        .collect();
    SnapshotManifest {
        schema: SNAPSHOT_SCHEMA.to_string(),
        root: root.to_string_lossy().to_string(),
        project_id: project_id.to_string(),
        policy_hash: policy.hash.clone(),
        extractor: EXTRACTOR_ID.to_string(),
        index_schema: INDEX_SCHEMA,
        files,
        extra_inputs,
        unsupported: outcome.unsupported.clone(),
        denied: outcome.denied,
        skipped_symlinks: outcome.skipped_symlinks,
        skipped_ignored: outcome.skipped_ignored,
        oversize: outcome.oversize,
        unreadable: outcome.unreadable,
        generated_scope: Vec::new(),
        scope_digest: scope,
        created_at_ms,
    }
}

pub fn coverage_from_scan(outcome: &ScanOutcome, declared_scope: &str) -> Coverage {
    Coverage {
        declared_scope: declared_scope.to_string(),
        files_scanned: outcome.files.len(),
        files_indexed: 0,
        files_parsed: 0,
        partial_files: Vec::new(),
        unsupported: outcome.unsupported.clone(),
        generated: Vec::new(),
        external_macros: Vec::new(),
        denied: outcome.denied,
        skipped_symlinks: outcome.skipped_symlinks,
        skipped_ignored: outcome.skipped_ignored,
        oversize: outcome.oversize,
        unreadable: outcome.unreadable,
        unknown_summary: BTreeMap::new(),
        notes: outcome.notes.clone(),
        semantic_completeness: false,
    }
}

pub fn project_id(root: &Path) -> String {
    let key = path_key(root);
    sha256_hex(key.as_bytes())[..16].to_string()
}

pub fn declared_scope(root: &Path, policy: &Policy) -> String {
    format!(
        "explicit root {}; extensions {}; built-in deny and .gitignore applied; policy {}",
        path_key(root),
        SUPPORTED_EXT.join(","),
        if policy.explicit { "explicit" } else { "explicit root" }
    )
}

/// A path is inside `root` (component-wise, case-insensitive on Windows).
pub fn is_inside(path: &Path, root: &Path) -> bool {
    let p = path_key(path);
    let r = path_key(root);
    p == r || p.starts_with(&format!("{r}/"))
}

/// One root-relative file opened for an addressed excerpt.
///
/// `bytes` is `Some` only for `disposition == "present"`. Denied, ignored,
/// reparse, oversize and unreadable paths do not carry source text.
#[derive(Clone, Debug)]
pub struct FragmentSource {
    pub rel: String,
    /// `present`, `missing`, `denied`, `ignored`, `oversize`, `unreadable`, `excluded`.
    pub disposition: String,
    pub bytes: Option<Vec<u8>>,
    pub sha256: String,
    pub line_count: u32,
    pub kind: FileKind,
    pub supported: bool,
}

fn empty_fragment_source(rel: &str, disposition: &str) -> FragmentSource {
    FragmentSource {
        rel: rel.to_string(),
        disposition: disposition.to_string(),
        bytes: None,
        sha256: String::new(),
        line_count: 0,
        kind: FileKind::Other,
        supported: false,
    }
}

fn normalize_fragment_rel(rel: &str) -> Option<String> {
    let text = rel.replace('\\', "/");
    let text = text.trim_matches('/');
    if text.is_empty() || text.contains(':') {
        return None;
    }
    let mut parts = Vec::new();
    for part in text.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return None;
        }
        parts.push(part);
    }
    Some(parts.join("/"))
}

fn absorb_gitignore(
    root: &Path,
    dir: &Path,
    rel_dir: &str,
    policy: &Policy,
    rules: &mut Vec<IgnoreRule>,
) -> io::Result<bool> {
    let gitignore = dir.join(".gitignore");
    let meta = match fs::symlink_metadata(&gitignore) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
        Err(error) => return Err(error),
    };
    let rel = rel_join(rel_dir, ".gitignore");
    if is_reparse(&meta) || !meta.is_file() || policy.is_denied_path(&rel, false) {
        return Ok(false);
    }
    let bytes = match read_bounded(root, &gitignore, policy, MAX_FILE_BYTES) {
        Ok(bytes) => bytes,
        Err(_) => return Ok(false),
    };
    let text = String::from_utf8_lossy(&bytes);
    rules.extend(parse_gitignore(&text, rel_dir));
    Ok(true)
}

fn guard_fragment_dir(root: &Path, dir: &Path, policy: &Policy, guards: &mut Vec<fs::File>) -> bool {
    #[cfg(windows)]
    {
        match windows::open_checked(root, dir, policy, true) {
            Ok(file) => {
                guards.push(file);
                true
            }
            Err(_) => false,
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (root, dir, policy, guards);
        true
    }
}

/// Read one declared relative file with the same deny, ignore and reparse
/// boundary as the project scan. This does not follow a link out of `root`.
pub fn read_for_fragment(root: &Path, policy: &Policy, rel: &str) -> io::Result<FragmentSource> {
    policy
        .check_root(root)
        .map_err(|message| io::Error::new(io::ErrorKind::PermissionDenied, message))?;
    let Some(normalized) = normalize_fragment_rel(rel) else {
        return Ok(empty_fragment_source("", "unreadable"));
    };
    let mut rules = Vec::new();
    let mut dir_guards = Vec::new();
    if !guard_fragment_dir(root, root, policy, &mut dir_guards) {
        return Ok(empty_fragment_source(&normalized, "unreadable"));
    }
    if !absorb_gitignore(root, root, "", policy, &mut rules)? {
        return Ok(empty_fragment_source(&normalized, "unreadable"));
    }

    let parts: Vec<&str> = normalized.split('/').collect();
    let mut dir = root.to_path_buf();
    for (index, name) in parts.iter().enumerate() {
        let is_last = index + 1 == parts.len();
        let rel_here = parts[..=index].join("/");
        let path = dir.join(name);
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(empty_fragment_source(&normalized, "missing"));
            }
            Err(_) => return Ok(empty_fragment_source(&normalized, "unreadable")),
        };
        if is_reparse(&meta) {
            return Ok(empty_fragment_source(&normalized, "excluded"));
        }
        if !is_last {
            if !meta.is_dir() {
                return Ok(empty_fragment_source(&normalized, "missing"));
            }
            if denied_component(&rel_here, true) || policy.is_denied_path(&rel_here, true) {
                return Ok(empty_fragment_source(&normalized, "denied"));
            }
            if name.starts_with('.') && *name != ".cargo" {
                return Ok(empty_fragment_source(&normalized, "ignored"));
            }
            if git_ignored(&rules, &rel_here, true) {
                return Ok(empty_fragment_source(&normalized, "ignored"));
            }
            if !guard_fragment_dir(root, &path, policy, &mut dir_guards)
                || !absorb_gitignore(root, &path, &rel_here, policy, &mut rules)?
            {
                return Ok(empty_fragment_source(&normalized, "unreadable"));
            }
            dir = path;
            continue;
        }
        if !meta.is_file() {
            return Ok(empty_fragment_source(&normalized, "unreadable"));
        }
        if denied_component(&rel_here, false) || policy.is_denied_path(&rel_here, false) {
            return Ok(empty_fragment_source(&normalized, "denied"));
        }
        if git_ignored(&rules, &rel_here, false) {
            return Ok(empty_fragment_source(&normalized, "ignored"));
        }
        if meta.len() > MAX_FILE_BYTES {
            return Ok(empty_fragment_source(&normalized, "oversize"));
        }
        let ext = path
            .extension()
            .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let supported = SUPPORTED_EXT.contains(&ext.as_str());
        let bytes = match read_bounded(root, &path, policy, MAX_FILE_BYTES) {
            Ok(bytes) => bytes,
            Err(_) => return Ok(empty_fragment_source(&normalized, "unreadable")),
        };
        return Ok(FragmentSource {
            rel: normalized,
            disposition: "present".to_string(),
            sha256: sha256_hex(&bytes),
            line_count: count_lines(&bytes),
            kind: FileKind::of_path(&rel_here),
            supported,
            bytes: Some(bytes),
        });
    }
    Ok(empty_fragment_source(&normalized, "missing"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rel_key_is_case_stable_on_windows() {
        let a = rel_key("Src/Model.rs");
        let b = rel_key("src/model.rs");
        if cfg!(windows) {
            assert_eq!(a, b);
        } else {
            assert_ne!(a, b);
        }
    }

    #[test]
    fn gitignore_rules_apply_last_match_and_negation() {
        let rules = parse_gitignore(
            "target/\n*.rs\n!keep.rs\n/docs/*.md\n",
            "",
        );
        assert!(git_ignored(&rules, "x/target", true));
        assert!(git_ignored(&rules, "src/a.rs", false));
        assert!(!git_ignored(&rules, "keep.rs", false));
        assert!(git_ignored(&rules, "docs/a.md", false));
        assert!(!git_ignored(&rules, "docs/sub/a.md", false));
    }

    #[test]
    fn scope_digest_changes_with_bytes_and_policy() {
        let f = ScannedFile {
            rel: "a.rs".into(),
            abs: PathBuf::from("a.rs"),
            kind: FileKind::Rust,
            bytes: 1,
            sha256: "x".into(),
            line_count: 1,
            parse: ParseState::Ok,
            content: None,
        };
        let d1 = scope_digest("c:/p", "p1", std::slice::from_ref(&f), &[]);
        let d2 = scope_digest("c:/p", "p2", std::slice::from_ref(&f), &[]);
        assert_ne!(d1, d2);
    }

    #[test]
    fn lexical_absolute_does_not_require_existing_path() {
        let p = absolute_lexical(Path::new("does-not-exist/../x"));
        assert!(p.ends_with("x"));
    }
}
