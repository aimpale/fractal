//! Production-facing admission checks for the D1 resource slice.
//!
//! These tests use the public `admission`/`bounded` seams of the execution
//! crate against real owned temporary directories. They cover the distinct
//! reader/writer facts, same-name checkouts, unknown and reparse roots, child
//! claims, and the exact owned-IO byte/link boundary. Enforcement is reported
//! as cooperative host admission or owned-IO handle checking; neither test
//! claims a global process cap.

use std::path::{Path, PathBuf};

use fractal_execution::admission::{
    self, Claim, ClaimOwner, Enforcement,
};
use fractal_execution::bounded;

fn dir(root: &Path, name: &str) -> PathBuf {
    let path = root.join(name);
    std::fs::create_dir_all(&path).unwrap();
    std::fs::canonicalize(&path).unwrap()
}

#[test]
fn same_directory_readers_are_independent_and_writers_are_held() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dir(tmp.path(), "project");
    let reader_a = admission::scope_readonly("reader-a", root.clone());
    let reader_b = admission::scope_readonly("reader-b", root.clone());
    let writer = admission::scope_limited("writer", vec![root.clone()]);

    assert!(admission::conflicts(&reader_a, &[reader_b.clone(), writer.clone()])
        .unwrap()
        .is_none());
    assert!(admission::conflicts(&reader_b, &[reader_a.clone(), writer.clone()])
        .unwrap()
        .is_none());
    assert!(admission::conflicts(&writer, &[reader_a, reader_b]).unwrap().is_none());

    let second_writer = admission::scope_limited("writer-2", vec![root]);
    let refusal = admission::conflicts(&second_writer, &[writer]).unwrap().unwrap();
    assert_eq!(refusal.other_session, "writer");
}

#[test]
fn a_reader_with_a_disappeared_root_never_becomes_a_writer_conflict() {
    let tmp = tempfile::tempdir().unwrap();
    let writer = admission::scope_limited("writer", vec![dir(tmp.path(), "project")]);
    let reader = admission::scope_readonly("reader", tmp.path().join("removed-read-root"));
    assert!(admission::conflicts(&reader, &[writer.clone()]).unwrap().is_none());
    assert!(admission::conflicts(&writer, &[reader]).unwrap().is_none());
}

#[test]
fn same_name_projects_in_different_checkouts_do_not_overlap() {
    let tmp = tempfile::tempdir().unwrap();
    let checkout_a = dir(tmp.path(), "checkout-a");
    let checkout_b = dir(tmp.path(), "checkout-b");
    let project_a = dir(&checkout_a, "project");
    let project_b = dir(&checkout_b, "project");
    assert_eq!(project_a.file_name(), project_b.file_name());
    assert_ne!(project_a, project_b);

    let writer_a = admission::scope_limited("a", vec![project_a.clone()]);
    let writer_b = admission::scope_limited("b", vec![project_b.clone()]);
    assert!(admission::conflicts(&writer_a, &[writer_b.clone()]).unwrap().is_none());
    assert!(admission::conflicts(&writer_b, &[writer_a]).unwrap().is_none());

    let same_checkout = admission::scope_limited("c", vec![project_a.clone()]);
    assert!(admission::conflicts(&same_checkout, &[admission::scope_limited("a", vec![project_a])])
        .unwrap()
        .is_some());
}

#[test]
fn overlapping_roots_conflict_even_when_the_primary_cwd_is_different() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = dir(tmp.path(), "parent");
    let child = dir(&parent, "child");
    let sibling = dir(tmp.path(), "sibling");

    let parent_claim = admission::scope_limited("parent", vec![parent.clone()]);
    let child_claim = admission::scope_limited("child", vec![child.clone()]);
    let sibling_claim = admission::scope_limited("sibling", vec![sibling.clone()]);
    assert!(admission::conflicts(&child_claim, &[parent_claim.clone()]).unwrap().is_some());
    assert!(admission::conflicts(&parent_claim, &[child_claim]).unwrap().is_some());
    assert!(admission::conflicts(&sibling_claim, &[parent_claim]).unwrap().is_none());

    let extra_root = admission::scope_limited("extra", vec![sibling, child]);
    let parent_again = admission::scope_limited("parent-2", vec![parent]);
    assert!(admission::conflicts(&extra_root, &[parent_again]).unwrap().is_some());
}

#[test]
fn unknown_roots_fail_closed_instead_of_becoming_limited() {
    let tmp = tempfile::tempdir().unwrap();
    let missing = admission::scope_limited("missing", vec![tmp.path().join("does-not-exist")]);
    assert!(admission::conflicts(&missing, &[]).is_err());

    let unknown = admission::scope_unbounded("unknown");
    let known = admission::scope_limited("known", vec![dir(tmp.path(), "known")]);
    assert!(admission::conflicts(&unknown, &[known.clone()]).unwrap().is_some());
    assert!(admission::conflicts(&known, &[unknown]).unwrap().is_some());
}

#[test]
#[cfg(windows)]
fn a_junction_root_is_not_a_confirmed_limited_root() {
    let tmp = tempfile::tempdir().unwrap();
    let outside = dir(tmp.path(), "outside");
    let alias = tmp.path().join("alias");
    let status = std::process::Command::new("cmd.exe")
        .args(["/D", "/C", "mklink", "/J"])
        .arg(&alias)
        .arg(&outside)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "owned junction fixture must be available");

    let result = admission::conflicts(&admission::scope_limited("alias", vec![alias.clone()]), &[]);
    std::fs::remove_dir(&alias).unwrap();
    assert!(result.is_err(), "a reparse root must not be admitted as a limited root");
}

#[test]
fn child_claim_is_reported_separately_from_its_own_writer() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dir(tmp.path(), "project");
    let own = Claim::own_writer("primary", vec![root.clone()], Enforcement::HostCooperative);
    let child = Claim::child("primary", "work-1", vec![root], Enforcement::NativeProvider);
    assert_eq!(own.label(), "own-writer");
    assert_eq!(child.label(), "child:primary:work-1");

    let refused_child = admission::claims_conflict(&child, &[own.clone()]).unwrap().unwrap();
    assert_eq!(refused_child.other_owner, ClaimOwner::OwnWriter);
    assert_eq!(refused_child.other_enforcement, Enforcement::HostCooperative);

    let refused_own = admission::claims_conflict(&own, &[child]).unwrap().unwrap();
    assert_eq!(refused_own.other_owner, ClaimOwner::child("primary", "work-1"));
    assert_eq!(refused_own.other_enforcement, Enforcement::NativeProvider);
}

#[test]
fn cooperative_admission_is_not_claimed_as_a_global_process_cap() {
    let cooperative = Enforcement::HostCooperative.coverage();
    assert!(cooperative.contains("not a global process cap"));
    assert!(cooperative.contains("not an OS sandbox"));
    assert!(Enforcement::OwnedIo.coverage().contains("owned_io"));
    assert!(Enforcement::NativeProvider.coverage().contains("native provider"));
}

#[test]
fn bounded_reads_refuse_limit_plus_one_and_never_return_a_truncated_codepoint() {
    let tmp = tempfile::tempdir().unwrap();
    let plain = tmp.path().join("plain.txt");
    std::fs::write(&plain, b"abcd").unwrap();
    assert_eq!(bounded::read_limited(&plain, 4).unwrap(), b"abcd");
    assert!(bounded::read_limited(&plain, 3).is_err());

    let utf8 = tmp.path().join("utf8.txt");
    std::fs::write(&utf8, "é").unwrap();
    assert!(bounded::read_utf8_limited(&utf8, 1).is_err());
    assert_eq!(bounded::read_utf8_limited(&utf8, 2).unwrap(), "é");

    let missing = bounded::read_limited(&tmp.path().join("missing.txt"), 10).unwrap_err();
    assert!(missing.is_not_found());
}

#[test]
fn bounded_stage_namespace_rejects_escape_and_reserved_components() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    assert!(bounded::stage_file(home, "session", "attachments/session/../escape").is_err());
    assert!(bounded::stage_file(home, "session", "attachments/other/file").is_err());
    assert!(bounded::stage_file(home, "session", "attachments/session/con").is_err());
    assert!(bounded::stage_file(home, "session", "attachments/session/").is_err());
    let expected = home.join("attachments").join("session").join("note.txt");
    assert_eq!(
        bounded::stage_file(home, "session", "attachments/session/note.txt").unwrap(),
        expected
    );
    assert!(!bounded::safe_component(".."));
    assert!(!bounded::safe_component("con"));
    assert!(!bounded::safe_component("name:stream"));
    assert!(bounded::safe_component("note.txt"));
}
