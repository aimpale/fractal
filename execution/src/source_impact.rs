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
