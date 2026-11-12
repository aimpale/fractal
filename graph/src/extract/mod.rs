//! Deterministic per-file extractors.
//!
//! Every extractor is a pure function of the file's raw bytes (plus its
//! project-relative path for attribution). Cross-file resolution happens in
//! `resolve.rs` over one declared snapshot, never inside a byte-only cache.

pub mod markdown;
pub mod manifest;
pub mod rust;
pub mod slint;

use crate::model::FileFacts;

pub trait FileExtractor {
    fn extract(&self, rel: &str, bytes: &[u8]) -> FileFacts;
}

/// Parse one file according to its extension. Unsupported input is reported,
/// never silently treated as "no dependencies".
pub fn extract_file(rel: &str, bytes: &[u8]) -> FileFacts {
    let kind = crate::model::FileKind::of_path(rel);
    let mut facts = match kind {
        crate::model::FileKind::Rust => rust::extract(rel, bytes),
        crate::model::FileKind::Slint => slint::extract(rel, bytes),
        crate::model::FileKind::Markdown => markdown::extract(rel, bytes),
        crate::model::FileKind::Toml => manifest::extract_file(rel, bytes),
        crate::model::FileKind::Other => {
            let mut f = FileFacts::new(rel, kind);
            f.parse = crate::model::ParseState::Unsupported;
            f
        }
    };
    facts.rel = rel.replace('\\', "/");
    facts.kind = kind;
    facts
}
