//! Writable-scope admission before an ordinary or coordinated native effect.
//!
//! A cwd, a tab, or a read-only label is not a scope fact. Unknown, global,
//! and bypass writers conflict with every other writer. Confirmed limited
//! writers conflict only when a canonical root overlaps. Read-only is honored
//! only for a confirmed non-writing binding. This is cooperative admission,
//! not a Windows OS sandbox.

use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScopeKind {
    /// Confirmed cooperative write bounded by these canonical roots.
    Limited { roots: Vec<PathBuf> },
    /// Confirmed non-writing binding. It does not take a write lease.
    ReadOnly { root: PathBuf },
    /// Unknown, global, bypass, or label-only. Conflicts with every writer.
    Unbounded,
}

#[derive(Clone, Debug)]
pub struct WriteScope {
    pub session_id: String,
    pub kind: ScopeKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdmissionRefusal {
    pub other_session: String,
    pub reason: String,
}

pub fn scope_limited(session_id: &str, roots: Vec<PathBuf>) -> WriteScope {
    WriteScope { session_id: session_id.into(), kind: ScopeKind::Limited { roots } }
}

pub fn scope_readonly(session_id: &str, root: PathBuf) -> WriteScope {
    WriteScope { session_id: session_id.into(), kind: ScopeKind::ReadOnly { root } }
}

pub fn scope_unbounded(session_id: &str) -> WriteScope {
    WriteScope { session_id: session_id.into(), kind: ScopeKind::Unbounded }
}

fn writes(kind: &ScopeKind) -> bool {
    !matches!(kind, ScopeKind::ReadOnly { .. })
}

fn canonical_roots(kind: &ScopeKind) -> Result<Vec<PathBuf>, String> {
    match kind {
        ScopeKind::Unbounded => Ok(Vec::new()),
        ScopeKind::ReadOnly { root } => {
            let path = fractal_control::scope::canonical_directory(root)
                .map_err(|error| format!("read-only root is not a canonical directory: {error}"))?;
            Ok(vec![path])
        }
        ScopeKind::Limited { roots } => {
            if roots.is_empty() {
                return Err("confirmed limited scope has no root".into());
            }
            let mut out = Vec::with_capacity(roots.len());
            for root in roots {
                out.push(fractal_control::scope::canonical_directory(root)
                    .map_err(|error| format!("limited root is not a canonical directory: {error}"))?);
            }
            Ok(out)
        }
    }
}

/// `Ok(None)` admits. `Ok(Some)` is a known writer conflict. `Err` is an
/// unknown root, which the caller treats as a conflict and does not send.
pub fn conflicts(candidate: &WriteScope, others: &[WriteScope]) -> Result<Option<AdmissionRefusal>, String> {
    let candidate_roots = canonical_roots(&candidate.kind)
        .map_err(|error| format!("candidate scope for {} is {error}", candidate.session_id))?;
    if !writes(&candidate.kind) {
        return Ok(None);
    }
    let candidate_unbounded = matches!(candidate.kind, ScopeKind::Unbounded);
    for other in others {
        if other.session_id == candidate.session_id || !writes(&other.kind) {
            continue;
        }
        let other_roots = canonical_roots(&other.kind)
            .map_err(|error| format!("scope unknown against {}: {error}", other.session_id))?;
        if candidate_unbounded || matches!(other.kind, ScopeKind::Unbounded) {
            return Ok(Some(AdmissionRefusal {
                other_session: other.session_id.clone(),
                reason: format!("unknown or global writable scope conflicts with {}", other.session_id),
            }));
        }
        for left in &candidate_roots {
            for right in &other_roots {
                let overlap = fractal_control::scope::roots_overlap(left, right)
                    .map_err(|error| format!("scope unknown against {}: {error}", other.session_id))?;
                if overlap {
                    return Ok(Some(AdmissionRefusal {
                        other_session: other.session_id.clone(),
                        reason: format!("writable scope overlaps {}", other.session_id),
                    }));
                }
            }
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(root: &std::path::Path, name: &str) -> PathBuf {
        let path = root.join(name);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::canonicalize(&path).unwrap()
    }

    #[test]
    fn nested_writers_conflict_and_distinct_confirmed_roots_do_not() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = dir(tmp.path(), "parent");
        let child = dir(&parent, "child");
        let sibling = dir(tmp.path(), "sibling");
        let left = scope_limited("a", vec![parent.clone()]);
        let nested = scope_limited("b", vec![child]);
        let other = scope_limited("c", vec![sibling]);
        let refusal = conflicts(&nested, &[left.clone()]).unwrap().unwrap();
        assert_eq!(refusal.other_session, "a");
        assert!(conflicts(&other, &[left]).unwrap().is_none());
    }

    #[test]
    fn unknown_writer_conflicts_across_directories_and_a_missing_root_is_not_limited() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = dir(tmp.path(), "parent");
        let sibling = dir(tmp.path(), "sibling");
        let unknown = scope_unbounded("a");
        let other = scope_limited("b", vec![sibling]);
        let refusal = conflicts(&unknown, &[other]).unwrap().unwrap();
        assert_eq!(refusal.other_session, "b");
        let missing = scope_limited("c", vec![tmp.path().join("missing-root")]);
        assert!(conflicts(&missing, &[]).is_err());
        let reader = scope_readonly("d", parent.clone());
        let writer = scope_limited("e", vec![parent]);
        assert!(conflicts(&reader, &[writer.clone()]).unwrap().is_none());
        assert!(conflicts(&writer, &[reader]).unwrap().is_none());
    }

    #[test]
    fn extra_confirmed_root_still_overlaps_when_cwd_does_not() {
        let tmp = tempfile::tempdir().unwrap();
        let left = dir(tmp.path(), "left");
        let right = dir(tmp.path(), "right");
        let shared = dir(tmp.path(), "shared");
        let a = scope_limited("a", vec![left, shared.clone()]);
        let b = scope_limited("b", vec![right, shared]);
        assert!(conflicts(&b, &[a]).unwrap().is_some());
    }
}
