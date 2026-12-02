//! Read-only consumer of an fgraph addressed fragment.
//!
//! A related work requires an explicit non-independent Basis whose source path
//! and raw-byte digest are the fragment just read, and only when that fragment
//! is fresh, complete and known. A mention, a document link, a textual
//! fallback and an independent basis stay outside that set. This module does
//! not open a database, start a model turn, or grant authority.
//!
//! Integrator seam: `pub mod source_impact;` in `execution/src/lib.rs`.
//! No new dependency. Schema `fractal.source_impact.v1`,
//! revision `FR-G3-SOURCE-IMPACT-20261119-r1`. The fragment object is
//! `fgraph.fragment.v1`.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const SCHEMA: &str = "fractal.source_impact.v1";
pub const REVISION: &str = "FR-G3-SOURCE-IMPACT-20261119-r1";
pub const FRAGMENT_SCHEMA: &str = "fgraph.fragment.v1";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct BasisLink {
    pub work_id: String,
    pub basis_id: String,
    /// `basis`, `mention`, `doc_mention`, `doc_link`, or `fallback`.
    pub kind: String,
    pub source_path: String,
    pub source_sha256: String,
    pub independent: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct FragmentInput {
    pub schema: String,
    pub path: String,
    pub line_start: u32,
    pub line_end: u32,
    pub file_sha256: String,
    pub excerpt_sha256: String,
    pub excerpt: String,
    pub coverage: String,
    pub freshness: String,
    pub addressed: bool,
    pub usable_as_known: bool,
    pub excerpt_truncated: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RelatedWork {
    pub work_id: String,
    pub basis_id: String,
    pub source_sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct NotCausal {
    pub work_id: String,
    pub basis_id: String,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SourceImpact {
    pub schema: String,
    pub revision: String,
    pub fragment: FragmentInput,
    pub freshness: String,
    pub coverage: String,
    pub related_works: Vec<RelatedWork>,
    pub not_causal: Vec<NotCausal>,
    pub notes: Vec<String>,
}

pub fn relate(fragment: &FragmentInput, links: &[BasisLink]) -> SourceImpact {
    let hash_ok = sha256_hex(fragment.excerpt.as_bytes()) == fragment.excerpt_sha256;
    let addressed = fragment.addressed && hash_ok && fragment.schema == FRAGMENT_SCHEMA;
    let usable = addressed
        && !fragment.excerpt_truncated
        && fragment.coverage == "known"
        && fragment.freshness == "FRESH";
    let mut fragment = fragment.clone();
    fragment.addressed = addressed;
    fragment.usable_as_known = usable;

    let mut related_works = Vec::new();
    let mut not_causal = Vec::new();
    for link in links {
        match classify(link, &fragment, hash_ok) {
            Ok(()) => related_works.push(RelatedWork {
                work_id: link.work_id.clone(),
                basis_id: link.basis_id.clone(),
                source_sha256: link.source_sha256.clone(),
            }),
            Err(reason) => not_causal.push(NotCausal {
                work_id: link.work_id.clone(),
                basis_id: link.basis_id.clone(),
                reason: reason.to_string(),
            }),
        }
    }
    related_works.sort_by(|a, b| (&a.work_id, &a.basis_id).cmp(&(&b.work_id, &b.basis_id)));
    related_works.dedup();
    not_causal.sort_by(|a, b| {
        (&a.work_id, &a.basis_id, &a.reason).cmp(&(&b.work_id, &b.basis_id, &b.reason))
    });
    not_causal.dedup();

    SourceImpact {
        schema: SCHEMA.to_string(),
        revision: REVISION.to_string(),
        freshness: fragment.freshness.clone(),
        coverage: fragment.coverage.clone(),
        fragment,
        related_works,
        not_causal,
        notes: vec![
            "a mention is not a causal dependence".to_string(),
            "an independent basis is not a causal dependence".to_string(),
            "index generation is not evidence history and is not a grant".to_string(),
        ],
    }
}

/// Reconcile the caller's saved observation with the file this work will actually use.
pub fn check_current_file(project_root: &std::path::Path, fragment: &FragmentInput) -> Result<(), String> {
    use std::path::{Component, Path};

    let relative = Path::new(&fragment.path);
    if relative.as_os_str().is_empty() || fragment.path.contains(':') ||
        !relative.components().all(|part| matches!(part, Component::Normal(_))) {
        return Err("Основание должно указывать на файл внутри выбранного проекта.".into());
    }
    // This is a separate host admission budget; the current graph producer indexes at most 4 MiB.
    const HOST_READ_LIMIT: usize = 8 * 1024 * 1024;
    let bytes = crate::owned_io::read_snapshot(&project_root.join(relative), HOST_READ_LIMIT)
        .map_err(|error| format!("Не удалось подтвердить основание {}: {error}", fragment.path))?;
    if !sha256_hex(&bytes).eq_ignore_ascii_case(&fragment.file_sha256) {
        return Err(format!("Основание {} изменилось после наблюдения fgraph.", fragment.path));
    }
    Ok(())
}

pub fn fragment_from_value(value: &serde_json::Value) -> Result<FragmentInput, String> {
    let fragment = value.get("fragment").unwrap_or(value);
    if fragment.get("schema").and_then(|item| item.as_str()) != Some(FRAGMENT_SCHEMA) {
        return Err("fragment schema is not fgraph.fragment.v1".to_string());
    }
    Ok(FragmentInput {
        schema: req_str(fragment, "schema")?,
        path: req_str(fragment, "path")?,
        line_start: req_u32(fragment, "line_start")?,
        line_end: req_u32(fragment, "line_end")?,
        file_sha256: req_str(fragment, "file_sha256")?,
        excerpt_sha256: req_str(fragment, "excerpt_sha256")?,
        excerpt: req_str(fragment, "excerpt")?,
        coverage: req_str(fragment, "coverage")?,
        freshness: req_str(fragment, "freshness")?,
        addressed: req_bool(fragment, "addressed")?,
        usable_as_known: req_bool(fragment, "usable_as_known")?,
        excerpt_truncated: fragment
            .get("excerpt_truncated")
            .and_then(|item| item.as_bool())
            .unwrap_or(false),
    })
}

pub fn relate_envelope(envelope: &serde_json::Value, links: &[BasisLink]) -> Result<SourceImpact, String> {
    Ok(relate(&fragment_from_value(envelope)?, links))
}

/// Consumer seam for the shipped `fgraph impact ... --json` producer.
///
/// The whole stdout is one versioned envelope. Anything that is not a JSON
/// object (a human line, an error banner, empty output) is refused before any
/// work is classified, so a failed graph call cannot be read as "no related
/// work". This does not start a graph process, open a database, or grant
/// authority.
pub fn relate_cli_stdout(stdout: &str, links: &[BasisLink]) -> Result<SourceImpact, String> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return Err("fgraph produced no output".to_string());
    }
    let envelope: serde_json::Value = serde_json::from_str(trimmed)
        .map_err(|err| format!("fgraph stdout is not one JSON envelope: {err}"))?;
    if !envelope.is_object() {
        return Err("fgraph stdout is not one JSON envelope".to_string());
    }
    relate_envelope(&envelope, links)
}

fn classify(link: &BasisLink, fragment: &FragmentInput, hash_ok: bool) -> Result<(), &'static str> {
    if link.work_id.trim().is_empty() || link.basis_id.trim().is_empty() {
        return Err("missing_basis");
    }
    if link.kind != "basis" {
        return Err(if is_mention(&link.kind) { "mention" } else { "missing_basis" });
    }
    if link.independent {
        return Err("independent_basis");
    }
    if path_key(&link.source_path) != path_key(&fragment.path) {
        return Err("other_source");
    }
    if fragment.coverage == "deleted" {
        return Err("deleted");
    }
    if link.source_sha256.trim().is_empty() || !hash_ok || !fragment.addressed {
        return Err("unpinned");
    }
    if !link.source_sha256.eq_ignore_ascii_case(&fragment.file_sha256) {
        return Err("other_source");
    }
    if fragment.freshness != "FRESH" {
        return Err("stale_or_unknown");
    }
    if fragment.excerpt_truncated || fragment.coverage == "partial" {
        return Err("partial");
    }
    if fragment.coverage != "known" || !fragment.usable_as_known {
        return Err("unknown");
    }
    Ok(())
}

fn is_mention(kind: &str) -> bool {
    matches!(kind, "mention" | "doc_mention" | "doc_link" | "fallback")
}

fn path_key(path: &str) -> String {
    path.replace('\\', "/").trim_matches('/').to_ascii_lowercase()
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn req_str(value: &serde_json::Value, key: &str) -> Result<String, String> {
    value
        .get(key)
        .and_then(|item| item.as_str())
        .map(str::to_string)
        .ok_or_else(|| format!("fragment.{key} is required"))
}

fn req_u32(value: &serde_json::Value, key: &str) -> Result<u32, String> {
    value
        .get(key)
        .and_then(|item| item.as_u64())
        .and_then(|item| u32::try_from(item).ok())
        .ok_or_else(|| format!("fragment.{key} is required"))
}

fn req_bool(value: &serde_json::Value, key: &str) -> Result<bool, String> {
    value
        .get(key)
        .and_then(|item| item.as_bool())
        .ok_or_else(|| format!("fragment.{key} is required"))
}

#[cfg(test)]
mod stdout_tests {
    use super::*;

    fn fresh_stdout() -> (String, String) {
        let bytes = b"pub fn alpha() {}\n";
        let sha = format!("{:x}", Sha256::digest(bytes));
        let envelope = format!(
            r#"{{"schema":"fgraph.envelope.v1","fragment":{{"schema":"fgraph.fragment.v1","path":"src/a.rs","line_start":1,"line_end":1,"file_sha256":"{sha}","excerpt_sha256":"{sha}","excerpt":"pub fn alpha() {{}}\n","coverage":"known","freshness":"FRESH","addressed":true,"usable_as_known":true,"excerpt_truncated":false}}}}"#
        );
        (envelope, sha)
    }

    #[test]
    fn one_json_envelope_is_classified_as_a_basis() {
        let (stdout, sha) = fresh_stdout();
        let link = BasisLink {
            work_id: "w1".into(),
            basis_id: "b1".into(),
            kind: "basis".into(),
            source_path: "src/a.rs".into(),
            source_sha256: sha,
            independent: false,
        };
        let impact = relate_cli_stdout(&stdout, &[link]).expect("envelope");
        assert_eq!(impact.related_works.len(), 1);
        assert!(impact.not_causal.is_empty());
    }

    #[test]
    fn human_or_empty_stdout_is_refused_not_read_as_no_related_work() {
        let link = BasisLink {
            work_id: "w1".into(),
            basis_id: "b1".into(),
            kind: "basis".into(),
            source_path: "src/a.rs".into(),
            source_sha256: "00".into(),
            independent: false,
        };
        assert!(relate_cli_stdout("fgraph impact: ok\nfragment: ...", &[link.clone()]).is_err());
        assert!(relate_cli_stdout("   ", &[link]).is_err());
    }
}

