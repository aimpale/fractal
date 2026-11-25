//! Addressed excerpt of one source file from bytes just read.
//!
//! The accepted snapshot contributes only a prior digest used for freshness.
//! A withheld projection (other root, policy, extractor, or scope) does not
//! supply paths or text. Generation of the index is not evidence history and
//! is not a grant.

use crate::extract;
use crate::model::{sha256_hex, FragmentView, ParseState, FRAGMENT_SCHEMA};
use crate::scan::FragmentSource;

/// Bound for the excerpt body. A larger file stays addressed only for the
/// included line range and is not `usable_as_known`.
pub const EXCERPT_MAX_BYTES: usize = 4096;

const NOT_GRANT: &str = "index generation is not evidence history and is not a grant";

pub fn from_source(
    source: &FragmentSource,
    snapshot_sha256: Option<&str>,
    projection_usable: bool,
    line_start: u32,
    line_end: u32,
) -> FragmentView {
    let mut notes = vec![NOT_GRANT.to_string()];
    let bytes = source.bytes.as_deref();
    let file_sha = bytes.map(sha256_hex).unwrap_or_default();
    if bytes.is_some() && !source.sha256.eq_ignore_ascii_case(&file_sha) {
        notes.push("scanner digest does not match the bytes held for the excerpt".to_string());
    }

    let mut coverage = match source.disposition.as_str() {
        "present" if bytes.is_some() && source.supported => {
            match extract::extract_file(&source.rel, bytes.unwrap_or(&[])).parse {
                ParseState::Ok => "known",
                ParseState::Partial => "partial",
                _ => "unknown",
            }
        }
        "present" => {
            notes.push("unsupported input is not a resolved dependency".to_string());
            "unknown"
        }
        "missing" if projection_usable && snapshot_sha256.is_some() => {
            notes.push("source is absent from the current root".to_string());
            "deleted"
        }
        "missing" => {
            notes.push("path is not in the current visible scope".to_string());
            "unknown"
        }
        "denied" | "ignored" | "excluded" => {
            notes.push(format!("visibility: {}", source.disposition));
            "unknown"
        }
        other => {
            notes.push(format!("source was not read: {other}"));
            "unknown"
        }
    };

    let freshness = if !projection_usable {
        notes.push("stored projection was not used".to_string());
        "UNKNOWN"
    } else if source.disposition == "missing" && snapshot_sha256.is_some() {
        "STALE"
    } else if source.disposition != "present" {
        "UNKNOWN"
    } else if let Some(old) = snapshot_sha256 {
        if !file_sha.is_empty() && old.eq_ignore_ascii_case(&file_sha) {
            "FRESH"
        } else {
            "STALE"
        }
    } else if source.supported {
        "STALE"
    } else {
        "UNKNOWN"
    };

    if !projection_usable {
        coverage = "unknown";
    }

    let slice = bytes.and_then(|bytes| select_excerpt(bytes, line_start, line_end));
    let (line_start, line_end, excerpt, excerpt_sha256, addressed, excerpt_truncated) = match slice {
        Some(ExcerptSlice::Bytes { start, end, raw, truncated }) => {
            match String::from_utf8(raw.clone()) {
                Ok(text) => (start, end, text, sha256_hex(&raw), true, truncated),
                Err(_) => {
                    notes.push("excerpt text omitted because the slice is not UTF-8".to_string());
                    (start, end, String::new(), sha256_hex(&raw), false, truncated)
                }
            }
        }
        Some(ExcerptSlice::InvalidRange) => {
            notes.push("line range is outside the file".to_string());
            coverage = "unknown";
            (line_start, line_end, String::new(), String::new(), false, false)
        }
        None => (0, 0, String::new(), String::new(), false, false),
    };
    if excerpt_truncated {
        notes.push("excerpt is bounded to the included lines".to_string());
    }
    let digest_ok = bytes.map(|b| source.sha256.eq_ignore_ascii_case(&sha256_hex(b))).unwrap_or(true);
    let addressed = addressed && digest_ok && source.disposition == "present";
    let usable_as_known = addressed
        && !excerpt_truncated
        && coverage == "known"
        && freshness == "FRESH";

    FragmentView {
        schema: FRAGMENT_SCHEMA.to_string(),
        path: source.rel.clone(),
        line_start,
        line_end,
        file_sha256: file_sha,
        excerpt_sha256,
        excerpt,
        coverage: coverage.to_string(),
        freshness: freshness.to_string(),
        addressed,
        usable_as_known,
        excerpt_truncated,
        notes,
    }
}

enum ExcerptSlice {
    Bytes { start: u32, end: u32, raw: Vec<u8>, truncated: bool },
    InvalidRange,
}

fn select_excerpt(bytes: &[u8], line_start: u32, line_end: u32) -> Option<ExcerptSlice> {
    let lines = line_ranges(bytes);
    if lines.is_empty() {
        return Some(ExcerptSlice::Bytes {
            start: 0,
            end: 0,
            raw: Vec::new(),
            truncated: false,
        });
    }
    let start = if line_start == 0 { 1 } else { line_start };
    let requested_end = if line_end == 0 { lines.len() as u32 } else { line_end };
    if start == 0 || requested_end < start || start as usize > lines.len() {
        return Some(ExcerptSlice::InvalidRange);
    }
    let requested_end = requested_end.min(lines.len() as u32);
    let mut raw = Vec::new();
    let mut end = start;
    let mut truncated = false;
    for line_no in start..=requested_end {
        let (from, to) = lines[(line_no as usize) - 1];
        let piece = &bytes[from..to];
        if raw.len() + piece.len() > EXCERPT_MAX_BYTES {
            truncated = true;
            break;
        }
        raw.extend_from_slice(piece);
        end = line_no;
    }
    if raw.is_empty() {
        return Some(ExcerptSlice::InvalidRange);
    }
    if end < requested_end {
        truncated = true;
    }
    Some(ExcerptSlice::Bytes { start, end, raw, truncated })
}

fn line_ranges(bytes: &[u8]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = 0usize;
    for (index, byte) in bytes.iter().enumerate() {
        if *byte == b'\n' {
            out.push((start, index + 1));
            start = index + 1;
        }
    }
    if start < bytes.len() {
        out.push((start, bytes.len()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{FileKind, sha256_hex};
    use crate::scan::FragmentSource;

    fn present(rel: &str, bytes: &[u8], supported: bool) -> FragmentSource {
        FragmentSource {
            rel: rel.to_string(),
            disposition: "present".to_string(),
            sha256: sha256_hex(bytes),
            line_count: crate::model::count_lines(bytes),
            kind: if supported { FileKind::Rust } else { FileKind::Other },
            supported,
            bytes: Some(bytes.to_vec()),
        }
    }

    #[test]
    fn crlf_line_hash_is_the_raw_slice() {
        let raw = b"pub fn alpha() {}\r\n";
        let view = from_source(&present("src/lib.rs", raw, true), Some(&sha256_hex(raw)), true, 1, 1);
        assert_eq!(view.excerpt, "pub fn alpha() {}\r\n");
        assert_eq!(view.excerpt_sha256, sha256_hex(raw));
        assert_eq!(view.file_sha256, sha256_hex(raw));
        assert_eq!((view.line_start, view.line_end), (1, 1));
        assert!(view.addressed && view.usable_as_known);
        assert_eq!(view.coverage, "known");
        assert_eq!(view.freshness, "FRESH");
    }

    #[test]
    fn deleted_source_keeps_no_excerpt() {
        let source = FragmentSource {
            rel: "src/lib.rs".into(),
            disposition: "missing".into(),
            bytes: None,
            sha256: String::new(),
            line_count: 0,
            kind: FileKind::Rust,
            supported: true,
        };
        let view = from_source(&source, Some("abc"), true, 0, 0);
        assert_eq!(view.coverage, "deleted");
        assert_eq!(view.freshness, "STALE");
        assert!(view.excerpt.is_empty() && !view.addressed && !view.usable_as_known);
        assert_ne!(view.file_sha256, "abc");
    }

    #[test]
    fn bounded_excerpt_is_addressed_without_becoming_known() {
        let line = b"pub fn alpha() {}\n";
        let mut raw = Vec::new();
        while raw.len() <= EXCERPT_MAX_BYTES {
            raw.extend_from_slice(line);
        }
        let view = from_source(&present("src/lib.rs", &raw, true), Some(&sha256_hex(&raw)), true, 0, 0);
        assert!(view.excerpt_truncated && view.addressed && !view.usable_as_known);
        assert!(view.excerpt.len() <= EXCERPT_MAX_BYTES);
        assert_eq!(view.excerpt_sha256, sha256_hex(view.excerpt.as_bytes()));
        assert_eq!(view.freshness, "FRESH");
    }

    #[test]
    fn withheld_projection_is_not_a_known_fragment() {
        let raw = b"pub fn alpha() {}\n";
        let view = from_source(&present("src/lib.rs", raw, true), None, false, 0, 0);
        assert_eq!(view.freshness, "UNKNOWN");
        assert_eq!(view.coverage, "unknown");
        assert!(!view.usable_as_known);
        assert_eq!(view.excerpt_sha256, sha256_hex(raw));
        assert!(view.notes.iter().any(|note| note.contains("not a grant")));
    }
}
