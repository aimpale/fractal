//! Versioned data model shared by the index, resolver, fallback and CLI.
//!
//! The index is a derivative projection. No source text is stored here: only
//! relative paths, names, locations, short bases, and provenance flags.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const ENVELOPE_SCHEMA: &str = "fgraph.envelope.v1";
pub const FRAGMENT_SCHEMA: &str = "fgraph.fragment.v1";
pub const SNAPSHOT_SCHEMA: &str = "fgraph.snapshot.v1";
pub const POLICY_SCHEMA: &str = "fgraph.policy.v1";
pub const INDEX_SCHEMA: u32 = 1;
pub const ENVELOPE_VERSION: u32 = 1;
/// Changes whenever a rule, grammar or the supported file set changes.
pub const EXTRACTOR_ID: &str = "fgraph-rust-ts-0.27.2+md+slint+toml-v3";

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    Rust,
    Slint,
    Markdown,
    Toml,
    #[default]
    Other,
}

impl FileKind {
    pub fn word(self) -> &'static str {
        match self {
            FileKind::Rust => "rust",
            FileKind::Slint => "slint",
            FileKind::Markdown => "markdown",
            FileKind::Toml => "toml",
            FileKind::Other => "other",
        }
    }

    pub fn of_path(rel: &str) -> Self {
        match rel
            .rsplit('.')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str()
        {
            "rs" => FileKind::Rust,
            "slint" => FileKind::Slint,
            "md" | "markdown" => FileKind::Markdown,
            "toml" => FileKind::Toml,
            _ => FileKind::Other,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ParseState {
    Ok,
    Partial,
    Unsupported,
    #[default]
    NotParsed,
}

impl ParseState {
    pub fn word(self) -> &'static str {
        match self {
            ParseState::Ok => "ok",
            ParseState::Partial => "partial",
            ParseState::Unsupported => "unsupported",
            ParseState::NotParsed => "not_parsed",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Loc {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
}

impl Loc {
    pub fn file(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            line: None,
        }
    }

    pub fn at(path: impl Into<String>, line: u32) -> Self {
        Self {
            path: path.into(),
            line: Some(line),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SymbolFact {
    pub name: String,
    /// Fully qualified name, including crate name when it is known.
    pub qual: String,
    pub kind: String,
    pub line: u32,
    pub end_line: u32,
    #[serde(default)]
    pub exported: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cfg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub impl_type: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ImportFact {
    pub line: u32,
    pub raw: String,
    /// Normalized path text, without a leading `::`.
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[serde(default)]
    pub public: bool,
    #[serde(default)]
    pub glob: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cfg: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CallFact {
    pub line: u32,
    pub raw: String,
    pub name: String,
    #[serde(default)]
    pub method: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receiver: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cfg: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ModFact {
    pub line: u32,
    pub name: String,
    #[serde(default)]
    pub inline: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cfg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_attr: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct IncludeFact {
    pub line: u32,
    pub raw: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub literal: Option<String>,
    #[serde(default)]
    pub generated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cfg: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MacroCallFact {
    pub line: u32,
    pub name: String,
    pub raw: String,
    #[serde(default)]
    pub generated: bool,
    #[serde(default)]
    pub arg_idents: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cfg: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MacroDefFact {
    pub line: u32,
    pub name: String,
    /// Bounded identifier set from the macro body. No body text is retained.
    #[serde(default)]
    pub idents: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cfg: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PathAttrFact {
    pub line: u32,
    pub path: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DocLinkFact {
    pub line: u32,
    pub text: String,
    pub target: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DocMentionFact {
    pub line: u32,
    pub text: String,
    /// `path`, `symbol` or `command`.
    pub kind: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DocCommandFact {
    pub line: u32,
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heading: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RegistryRowFact {
    pub line: u32,
    pub id: String,
    pub source: String,
    pub surfaces: String,
    pub owner_trigger: String,
    pub check: String,
    #[serde(default)]
    pub tokens: Vec<String>,
    #[serde(default)]
    pub links: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SlintDeclFact {
    pub line: u32,
    pub name: String,
    /// snake_case form used by the generated Rust API.
    pub snake: String,
    /// `property`, `callback` or `function`.
    pub kind: String,
    #[serde(default)]
    pub direction: String,
    #[serde(default)]
    pub public: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GeneratedFact {
    pub line: u32,
    pub reason: String,
    pub source: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FileFacts {
    pub rel: String,
    pub kind: FileKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crate_name: Option<String>,
    /// Fully qualified Rust module path (`crate_name::module`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub module: Option<String>,
    pub parse: ParseState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parse_note: Option<String>,
    #[serde(default)]
    pub symbols: Vec<SymbolFact>,
    #[serde(default)]
    pub imports: Vec<ImportFact>,
    #[serde(default)]
    pub calls: Vec<CallFact>,
    #[serde(default)]
    pub mods: Vec<ModFact>,
    #[serde(default)]
    pub includes: Vec<IncludeFact>,
    #[serde(default)]
    pub macro_calls: Vec<MacroCallFact>,
    #[serde(default)]
    pub macro_defs: Vec<MacroDefFact>,
    #[serde(default)]
    pub path_attrs: Vec<PathAttrFact>,
    #[serde(default)]
    pub doc_links: Vec<DocLinkFact>,
    #[serde(default)]
    pub doc_mentions: Vec<DocMentionFact>,
    #[serde(default)]
    pub doc_commands: Vec<DocCommandFact>,
    #[serde(default)]
    pub registry: Vec<RegistryRowFact>,
    #[serde(default)]
    pub slint_decls: Vec<SlintDeclFact>,
    #[serde(default)]
    pub generated: Vec<GeneratedFact>,
}

impl FileFacts {
    pub fn new(rel: impl Into<String>, kind: FileKind) -> Self {
        Self {
            rel: rel.into(),
            kind,
            parse: ParseState::Ok,
            ..Default::default()
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DependencyFact {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_manifest: Option<String>,
    /// `normal`, `dev`, `build`, or `workspace`.
    pub kind: String,
    #[serde(default)]
    pub optional: bool,
    #[serde(default)]
    pub workspace: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PackageFact {
    pub manifest: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lib_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bin_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_dir: Option<String>,
    #[serde(default)]
    pub deps: Vec<DependencyFact>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_rs: Option<String>,
    #[serde(default)]
    pub workspace_members: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ExtCount {
    pub ext: String,
    pub count: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MacroSummary {
    pub name: String,
    pub count: usize,
    pub files: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Coverage {
    pub declared_scope: String,
    pub files_scanned: usize,
    pub files_indexed: usize,
    pub files_parsed: usize,
    #[serde(default)]
    pub partial_files: Vec<Loc>,
    #[serde(default)]
    pub unsupported: Vec<ExtCount>,
    #[serde(default)]
    pub generated: Vec<Loc>,
    #[serde(default)]
    pub external_macros: Vec<MacroSummary>,
    #[serde(default)]
    pub denied: usize,
    #[serde(default)]
    pub skipped_symlinks: usize,
    #[serde(default)]
    pub skipped_ignored: usize,
    #[serde(default)]
    pub oversize: usize,
    #[serde(default)]
    pub unreadable: usize,
    #[serde(default)]
    pub unknown_summary: BTreeMap<String, usize>,
    #[serde(default)]
    pub notes: Vec<String>,
    #[serde(default)]
    pub semantic_completeness: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FileDigest {
    pub rel: String,
    pub kind: FileKind,
    pub bytes: u64,
    pub sha256: String,
    pub line_count: u32,
    pub parse: ParseState,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SnapshotManifest {
    pub schema: String,
    pub root: String,
    pub project_id: String,
    pub policy_hash: String,
    pub extractor: String,
    pub index_schema: u32,
    pub files: Vec<FileDigest>,
    /// Scope-defining files such as `.gitignore` that are hashed but not parsed.
    #[serde(default)]
    pub extra_inputs: Vec<FileDigest>,
    #[serde(default)]
    pub unsupported: Vec<ExtCount>,
    #[serde(default)]
    pub denied: usize,
    #[serde(default)]
    pub skipped_symlinks: usize,
    #[serde(default)]
    pub skipped_ignored: usize,
    #[serde(default)]
    pub oversize: usize,
    #[serde(default)]
    pub unreadable: usize,
    #[serde(default)]
    pub generated_scope: Vec<String>,
    pub scope_digest: String,
    pub created_at_ms: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SnapshotData {
    pub manifest: SnapshotManifest,
    pub facts: Vec<FileFacts>,
    pub packages: Vec<PackageFact>,
    pub coverage: Coverage,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SnapshotView {
    pub schema: String,
    /// `FRESH`, `STALE`, `NO_INDEX`, `SCHEMA_MISMATCH` or `CORRUPT`.
    pub status: String,
    pub generation: u64,
    pub build_generation: u64,
    pub root: String,
    pub project_id: String,
    pub policy_hash: String,
    pub extractor: String,
    pub index_schema: u32,
    pub scope_digest: String,
    pub files: usize,
    pub created_at_ms: u64,
    pub index_db_bytes: u64,
    #[serde(default)]
    pub changed_paths: Vec<String>,
    #[serde(default)]
    pub changed: ChangedPaths,
    #[serde(default)]
    pub stale_reasons: Vec<String>,
    pub declared_scope: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ChangedPaths {
    #[serde(default)]
    pub added: Vec<String>,
    #[serde(default)]
    pub removed: Vec<String>,
    #[serde(default)]
    pub modified: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct EdgeTarget {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct EdgeView {
    /// `use`, `reexport`, `call`, `mod`, `include`, `path_attr`, `pkg`,
    /// `doc_link`, `doc_mention`, `registry`, `slint_binding`.
    pub kind: String,
    pub from: Loc,
    pub to: EdgeTarget,
    /// `resolved`, `conditional`, `unknown` or `partial`.
    pub status: String,
    pub basis: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    #[serde(default)]
    pub depth: usize,
    #[serde(default)]
    pub transitive: bool,
    #[serde(default)]
    pub via: Vec<String>,
    #[serde(default)]
    pub public: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ContractView {
    pub id: String,
    pub source: Loc,
    pub surfaces: String,
    pub owner_trigger: String,
    pub check: String,
    pub status: String,
    pub basis: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CheckView {
    pub command: String,
    pub source: Loc,
    pub status: String,
    pub why: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    #[serde(default)]
    pub not_run: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UnknownView {
    /// `unresolved_call`, `unresolved_import`, `external_macro`, `generated`,
    /// `partial_parse`, `unsupported_language`, `ambiguous`, `denied_scope`.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub reason: String,
    pub status: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TargetView {
    /// `file`, `symbol` or `package`.
    pub kind: String,
    pub requested: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cfg: Option<String>,
    #[serde(default)]
    pub ambiguous: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FallbackHit {
    pub path: String,
    pub line: u32,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FallbackView {
    pub kind: String,
    pub trustworthy: bool,
    pub pattern: String,
    #[serde(default)]
    pub hits: Vec<FallbackHit>,
    #[serde(default)]
    pub total_hits: usize,
    #[serde(default)]
    pub truncated: bool,
    pub basis: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LimitsView {
    pub depth: usize,
    pub max_edges: usize,
    pub max_unknowns: usize,
    pub edges_total: usize,
    pub unknowns_total: usize,
    pub truncated_edges: bool,
    pub truncated_unknowns: bool,
}

/// Query-time addressed excerpt. The index still stores no source text.
/// `usable_as_known` is only a fresh, complete, parsed slice of bytes actually read.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct FragmentView {
    pub schema: String,
    pub path: String,
    pub line_start: u32,
    pub line_end: u32,
    pub file_sha256: String,
    pub excerpt_sha256: String,
    pub excerpt: String,
    /// `known`, `partial`, `unknown`, or `deleted`.
    pub coverage: String,
    /// `FRESH`, `STALE`, or `UNKNOWN`. This is the target file against the
    /// accepted snapshot, not a claim about semantic completeness.
    pub freshness: String,
    #[serde(default)]
    pub addressed: bool,
    #[serde(default)]
    pub usable_as_known: bool,
    #[serde(default)]
    pub excerpt_truncated: bool,
    #[serde(default)]
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ErrorView {
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub retryable: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Envelope {
    pub schema: String,
    pub version: u32,
    pub command: String,
    pub status: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<SnapshotView>,
    pub coverage: Coverage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<TargetView>,
    #[serde(default)]
    pub consumers: Vec<EdgeView>,
    #[serde(default)]
    pub contracts: Vec<ContractView>,
    #[serde(default)]
    pub checks: Vec<CheckView>,
    #[serde(default)]
    pub transitive: Vec<EdgeView>,
    #[serde(default)]
    pub unknowns: Vec<UnknownView>,
    pub limits: LimitsView,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<FallbackView>,
    /// Present when the impact target is a root-relative file. Bytes come from
    /// the current allowed read, never from a withheld snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fragment: Option<FragmentView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorView>,
    #[serde(default)]
    pub notes: Vec<String>,
}

impl Envelope {
    pub fn new(command: &str) -> Self {
        Self {
            schema: ENVELOPE_SCHEMA.to_string(),
            version: ENVELOPE_VERSION,
            command: command.to_string(),
            status: "ok".to_string(),
            ok: true,
            coverage: Coverage {
                declared_scope: String::new(),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    pub fn fail(command: &str, code: &str, message: impl Into<String>) -> Self {
        let mut env = Self::new(command);
        env.status = "error".to_string();
        env.ok = false;
        env.error = Some(ErrorView {
            code: code.to_string(),
            message: message.into(),
            retryable: false,
        });
        env
    }

    pub fn exit_code(&self) -> i32 {
        if self.ok {
            0
        } else {
            2
        }
    }
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// SHA-256 of raw bytes. Used for actual read bytes, never for a Git blob.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

pub fn count_lines(bytes: &[u8]) -> u32 {
    if bytes.is_empty() {
        return 0;
    }
    let breaks = bytes.iter().filter(|b| **b == b'\n').count();
    if bytes.ends_with(b"\n") {
        breaks as u32
    } else {
        (breaks + 1) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_kinds_follow_extension_case_insensitively() {
        assert_eq!(FileKind::of_path("a/b.RS"), FileKind::Rust);
        assert_eq!(FileKind::of_path("x.slint"), FileKind::Slint);
        assert_eq!(FileKind::of_path("README.md"), FileKind::Markdown);
        assert_eq!(FileKind::of_path("Cargo.toml"), FileKind::Toml);
        assert_eq!(FileKind::of_path("x.py"), FileKind::Other);
    }

    #[test]
    fn line_count_handles_crlf_and_no_final_newline() {
        assert_eq!(count_lines(b""), 0);
        assert_eq!(count_lines(b"a\r\nb\r\n"), 2);
        assert_eq!(count_lines(b"a\r\nb"), 2);
        assert_eq!(count_lines(b"a"), 1);
    }

    #[test]
    fn envelope_failure_is_still_versioned() {
        let e = Envelope::fail("status", "DENIED", "outside allowed roots");
        assert_eq!(e.schema, ENVELOPE_SCHEMA);
        assert!(!e.ok);
        assert_eq!(e.exit_code(), 2);
    }
}
