//! Writable-scope admission before an ordinary or coordinated native effect.
//!
//! A cwd, a tab, or a read-only label is not a scope fact. Unknown, global,
//! and bypass writers conflict with every other writer. Confirmed limited
//! writers conflict only when a canonical root overlaps. Read-only is honored
//! only for a confirmed non-writing binding.
//!
//! This module has two separate jobs:
//!
//! * cooperative host-local claims: the host observes only the writers it
//!   itself tracks, so a reader never takes a write lease and two confirmed
//!   roots with the same directory *name* in different checkouts stay
//!   independent;
//! * honest enforcement classification: [`Enforcement::HostCooperative`] is
//!   not an OS process cap, [`Enforcement::OwnedIo`] is limited to the
//!   handle-checked `owned_io` operations, and
//!   [`Enforcement::NativeProvider`] remains the provider's own permission
//!   engine. A claim never upgrades one mechanism into another.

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

/// Who owns a write claim. The host's own writer and an addressed child claim
/// are deliberately distinct facts even when they point at the same root: one
/// can be retained or released without silently renaming the other.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClaimOwner {
    OwnWriter,
    Child { parent_session: String, work_id: String },
}

impl ClaimOwner {
    pub fn own() -> Self {
        Self::OwnWriter
    }

    pub fn child(parent_session: &str, work_id: &str) -> Self {
        Self::Child { parent_session: parent_session.into(), work_id: work_id.into() }
    }

    pub fn label(&self) -> String {
        match self {
            Self::OwnWriter => "own-writer".into(),
            Self::Child { parent_session, work_id } => format!("child:{parent_session}:{work_id}"),
        }
    }
}

/// What can actually enforce a claim. This is evidence, not a promise of a
/// stronger mechanism: a cooperative claim stays cooperative even if a native
/// provider or `owned_io` independently checks the same directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Enforcement {
    /// Only the host's own claim table is checked. Another process, another
    /// checkout, or a native tool outside the confirmed roots is not observed
    /// and is not stopped by this module. It is not a global process cap.
    HostCooperative,
    /// `crate::owned_io` handle checks: bounded reads, single-link regular
    /// files, held ancestor handles, create-new and delete identity. These
    /// checks cover Fractal-owned operations, not arbitrary native writes.
    OwnedIo,
    /// The native provider's permission engine. Fractal records the claim; it
    /// does not independently prove every provider tool or every OS path.
    NativeProvider,
}

impl Enforcement {
    pub fn coverage(&self) -> &'static str {
        match self {
            Self::HostCooperative => {
                "host-local cooperative claim only; not a global process cap and not an OS sandbox"
            }
            Self::OwnedIo => {
                "owned_io handle checks only; bounded and alias-safe for Fractal-owned files, not arbitrary native writes"
            }
            Self::NativeProvider => {
                "native provider permission engine only; Fractal does not independently verify every provider tool"
            }
        }
    }
}

/// A write claim with its owner and the mechanism that actually enforces it.
#[derive(Clone, Debug)]
pub struct Claim {
    pub scope: WriteScope,
    pub owner: ClaimOwner,
    pub enforcement: Enforcement,
}

impl Claim {
    pub fn own_writer(session_id: &str, roots: Vec<PathBuf>, enforcement: Enforcement) -> Self {
        Self {
            scope: scope_limited(session_id, roots),
            owner: ClaimOwner::own(),
            enforcement,
        }
    }

    pub fn child(
        parent_session: &str,
        work_id: &str,
        roots: Vec<PathBuf>,
        enforcement: Enforcement,
    ) -> Self {
        Self {
            scope: scope_limited(&format!("child:{parent_session}:{work_id}"), roots),
            owner: ClaimOwner::child(parent_session, work_id),
            enforcement,
        }
    }

    pub fn label(&self) -> String {
        self.owner.label()
    }
}

/// A refusal that keeps the refused owner and enforcement visible. The
/// existing [`AdmissionRefusal`] remains the compatible, host-facing shape.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaimRefusal {
    pub other_session: String,
    pub other_owner: ClaimOwner,
    pub other_enforcement: Enforcement,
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
    // A confirmed read-only binding never takes a write lease. Check that
    // before canonicalizing its root: a reader with an unknown/removed root
    // must not become a false writer conflict against an unrelated writer.
    if !writes(&candidate.kind) {
        return Ok(None);
    }
    let candidate_roots = canonical_roots(&candidate.kind)
        .map_err(|error| format!("candidate scope for {} is {error}", candidate.session_id))?;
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

/// The claim-aware form of [`conflicts`]. It keeps the same canonical-root
/// rules and additionally reports which owner and enforcement mechanism were
/// refused, so an own writer and a child claim stay distinguishable.
pub fn claims_conflict(candidate: &Claim, others: &[Claim]) -> Result<Option<ClaimRefusal>, String> {
    let scopes: Vec<WriteScope> = others.iter().map(|claim| claim.scope.clone()).collect();
    let Some(refusal) = conflicts(&candidate.scope, &scopes)? else {
        return Ok(None);
    };
    let other = others
        .iter()
        .find(|claim| claim.scope.session_id == refusal.other_session)
        .ok_or_else(|| "claim refusal references a claim that was not supplied".to_string())?;
    Ok(Some(ClaimRefusal {
        other_session: refusal.other_session,
        other_owner: other.owner.clone(),
        other_enforcement: other.enforcement,
        reason: refusal.reason,
    }))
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

    #[test]
    fn incompatible_writer_is_held_while_two_readers_are_admitted() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dir(tmp.path(), "project");
        let writable = || Claim {
            scope: scope_limited("writer", vec![root.clone()]),
            owner: ClaimOwner::own(),
            enforcement: Enforcement::HostCooperative,
        };
        let reader = |id: &str| Claim {
            scope: scope_readonly(id, root.clone()),
            owner: ClaimOwner::own(),
            enforcement: Enforcement::HostCooperative,
        };
        let mut intruder = writable();
        intruder.scope = scope_limited("intruder", vec![root.clone()]);
        let held = claims_conflict(&intruder, &[writable()]).unwrap().unwrap();
        assert_eq!(held.other_session, "writer");
        assert_eq!(held.other_owner, ClaimOwner::OwnWriter);
        assert!(claims_conflict(&reader("reader-a"), &[writable()]).unwrap().is_none());
        assert!(claims_conflict(&reader("reader-b"), &[writable()]).unwrap().is_none());
        assert!(claims_conflict(&reader("reader-a"), &[reader("reader-b")]).unwrap().is_none());
    }

    #[test]
    fn a_read_only_root_that_disappeared_does_not_become_a_writer_conflict() {
        let tmp = tempfile::tempdir().unwrap();
        let writer = scope_limited("writer", vec![dir(tmp.path(), "project")]);
        let reader = scope_readonly("reader", tmp.path().join("removed-read-root"));
        assert!(conflicts(&reader, &[writer.clone()]).unwrap().is_none());
        assert!(conflicts(&writer, &[reader]).unwrap().is_none());
    }

    #[test]
    fn own_writer_and_child_claim_keep_their_identity_and_enforcement() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dir(tmp.path(), "project");
        let own = Claim::own_writer("primary", vec![root.clone()], Enforcement::HostCooperative);
        let child = Claim::child("primary", "work-1", vec![root], Enforcement::NativeProvider);
        assert_eq!(own.label(), "own-writer");
        assert_eq!(child.label(), "child:primary:work-1");
        assert_ne!(own.label(), child.label());

        let refused_child = claims_conflict(&child, &[own.clone()]).unwrap().unwrap();
        assert_eq!(refused_child.other_owner, ClaimOwner::OwnWriter);
        assert_eq!(refused_child.other_enforcement, Enforcement::HostCooperative);

        let refused_own = claims_conflict(&own, &[child]).unwrap().unwrap();
        assert_eq!(refused_own.other_owner, ClaimOwner::child("primary", "work-1"));
        assert_eq!(refused_own.other_enforcement, Enforcement::NativeProvider);
    }

    #[test]
    fn enforcement_coverage_does_not_promote_a_cooperative_claim_to_an_os_cap() {
        let cooperative = Enforcement::HostCooperative.coverage();
        assert!(cooperative.contains("not a global process cap"));
        assert!(cooperative.contains("not an OS sandbox"));
        assert!(Enforcement::OwnedIo.coverage().contains("owned_io"));
        assert!(Enforcement::NativeProvider.coverage().contains("native provider"));
        assert_ne!(Enforcement::HostCooperative, Enforcement::OwnedIo);
        assert_ne!(Enforcement::OwnedIo, Enforcement::NativeProvider);
    }
}
