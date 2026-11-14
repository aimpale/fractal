//! Writable-scope admission before an ordinary or coordinated native effect.
//!
//! Unknown or unavailable roots conflict with the candidate. Read-only is
//! honored only when that mode was actually confirmed. Tab identity is not a
//! scope.

use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct WriteScope {
    pub session_id: String,
    pub root: PathBuf,
    pub read_only: bool,
    pub confirmed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdmissionRefusal {
    pub other_session: String,
    pub reason: String,
}

/// `Ok(None)` admits. `Ok(Some)` is a known overlap. `Err` is an unknown root,
/// which the caller treats as a conflict and does not send.
pub fn conflicts(candidate: &WriteScope, others: &[WriteScope]) -> Result<Option<AdmissionRefusal>, String> {
    if candidate.read_only && !candidate.confirmed {
        return Err("read-only mode is not a confirmed native or cooperative fact".into());
    }
    let candidate_ok = fractal_control::scope::canonical_directory(&candidate.root).is_ok();
    if !candidate_ok {
        return Err(format!("candidate scope for {} is not a canonical directory", candidate.session_id));
    }
    for other in others {
        if other.session_id == candidate.session_id { continue; }
        if candidate.read_only && candidate.confirmed && other.read_only && other.confirmed {
            continue;
        }
        let overlap = match fractal_control::scope::roots_overlap(&candidate.root, &other.root) {
            Ok(value) => value,
            Err(error) => return Err(format!("scope unknown against {}: {error}", other.session_id)),
        };
        if overlap && !(candidate.read_only && candidate.confirmed && other.read_only && other.confirmed) {
            // A confirmed read-only actor does not take a write lease. A writer
            // still conflicts with any other writer on the same canonical root.
            let candidate_writes = !(candidate.read_only && candidate.confirmed);
            let other_writes = !(other.read_only && other.confirmed);
            if candidate_writes && other_writes {
                return Ok(Some(AdmissionRefusal {
                    other_session: other.session_id.clone(),
                    reason: format!("writable scope overlaps {}", other.session_id),
                }));
            }
        }
    }
    Ok(None)
}

pub fn scope_for(session_id: &str, root: &Path, read_only: bool, confirmed: bool) -> WriteScope {
    WriteScope { session_id: session_id.into(), root: root.to_path_buf(), read_only, confirmed }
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
    fn nested_writers_conflict_and_distinct_roots_do_not() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = dir(tmp.path(), "parent");
        let child = dir(&parent, "child");
        let sibling = dir(tmp.path(), "sibling");
        let left = scope_for("a", &parent, false, true);
        let nested = scope_for("b", &child, false, true);
        let other = scope_for("c", &sibling, false, true);
        let refusal = conflicts(&nested, &[left.clone()]).unwrap().unwrap();
        assert_eq!(refusal.other_session, "a");
        assert!(conflicts(&other, &[left]).unwrap().is_none());
    }

    #[test]
    fn unknown_root_refuses_before_send_and_unconfirmed_read_only_is_not_a_pass() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = dir(tmp.path(), "parent");
        let missing = tmp.path().join("missing-root");
        let candidate = scope_for("a", &missing, false, true);
        assert!(conflicts(&candidate, &[]).is_err());
        let claimed = scope_for("b", &parent, true, false);
        assert!(conflicts(&claimed, &[]).is_err());
        let reader = scope_for("c", &parent, true, true);
        let writer = scope_for("d", &parent, false, true);
        assert!(conflicts(&reader, &[writer]).unwrap().is_none());
    }
}
