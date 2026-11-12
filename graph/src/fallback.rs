//! Explicit no-index fallback: a bounded textual scan, never presented as a
//! resolved dependency. The same root/policy/symlink boundary is applied.

use std::path::Path;

use crate::model::{Coverage, FallbackHit, FallbackView, Loc, UnknownView};
use crate::policy::Policy;
use crate::scan::{self, ScanOptions};

pub const FALLBACK_BASIS: &str =
    "textual word search over the policy-allowed snapshot; not a resolved dependency";

pub struct FallbackResult {
    pub view: FallbackView,
    pub coverage: Coverage,
    pub unknowns: Vec<UnknownView>,
}

pub fn text_scan(
    root: &Path,
    policy: &Policy,
    pattern: &str,
    limit: usize,
    data_error: Option<(&str, &str)>,
) -> Result<FallbackResult, String> {
    let pattern = pattern.trim();
    if pattern.is_empty() {
        return Err("fallback pattern is empty".to_string());
    }
    let outcome = scan::scan(
        root,
        policy,
        &ScanOptions {
            keep_bytes: true,
            ..Default::default()
        },
    )
    .map_err(|e| format!("fallback scan failed: {e}"))?;
    let mut hits = Vec::new();
    let mut total = 0usize;
    for file in &outcome.files {
        let Some(bytes) = &file.content else {
            continue;
        };
        let text = String::from_utf8_lossy(bytes);
        for (idx, line) in text.lines().enumerate() {
            if contains_word(line, pattern) {
                total += 1;
                if hits.len() < limit {
                    hits.push(FallbackHit {
                        path: file.rel.clone(),
                        line: idx as u32 + 1,
                        kind: if line.contains(pattern) {
                            "text_hit".to_string()
                        } else {
                            "text_hit".to_string()
                        },
                        name: Some(pattern.to_string()),
                    });
                }
            }
        }
    }
    hits.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.line.cmp(&b.line)));
    hits.dedup_by(|a, b| a.path == b.path && a.line == b.line);
    let mut coverage = scan::coverage_from_scan(&outcome, &scan::declared_scope(root, policy));
    coverage.notes.push(
        "fallback is textual: same-name text is not a resolved import/call/package edge"
            .to_string(),
    );
    if let Some((code, message)) = data_error {
        coverage.notes.push(format!("index unavailable ({code}): {message}"));
    }
    coverage.unknown_summary.insert(
        "fallback_textual_hits".to_string(),
        total.saturating_sub(hits.len()),
    );
    let view = FallbackView {
        kind: "text_scan".to_string(),
        trustworthy: false,
        pattern: pattern.to_string(),
        hits,
        total_hits: total,
        truncated: total > limit,
        basis: FALLBACK_BASIS.to_string(),
    };
    let mut unknowns = Vec::new();
    if total > limit {
        unknowns.push(UnknownView {
            kind: "fallback_truncated".to_string(),
            path: None,
            line: None,
            name: Some(pattern.to_string()),
            reason: format!("textual hits truncated at {limit} of {total}"),
            status: "unknown".to_string(),
        });
    }
    let _ = Loc::file("");
    Ok(FallbackResult {
        view,
        coverage,
        unknowns,
    })
}

fn contains_word(line: &str, pattern: &str) -> bool {
    if pattern.is_empty() {
        return false;
    }
    let mut start = 0;
    while let Some(pos) = line[start..].find(pattern) {
        let at = start + pos;
        let before = line[..at].chars().next_back();
        let after = line[at + pattern.len()..].chars().next();
        let boundary = |c: Option<char>| c.map(|c| !(c.is_alphanumeric() || c == '_')).unwrap_or(true);
        if boundary(before) && boundary(after) {
            return true;
        }
        start = at + pattern.len().max(1);
        if start >= line.len() {
            break;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_boundary_does_not_match_substrings() {
        assert!(contains_word("call charge(1)", "charge"));
        assert!(!contains_word("recharge(1)", "charge"));
        assert!(!contains_word("charged", "charge"));
        assert!(contains_word("x.charge()", "charge"));
    }

    #[test]
    fn cyrillic_boundaries_work() {
        assert!(contains_word("вызвать заряд", "заряд"));
    }
}
