#[path = "../src/source_impact.rs"]
mod source_impact;

use source_impact::{fragment_from_value, relate, relate_envelope, BasisLink, FragmentInput, FRAGMENT_SCHEMA};

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}

fn known(excerpt: &str) -> FragmentInput {
    FragmentInput {
        schema: FRAGMENT_SCHEMA.to_string(),
        path: "src/lib.rs".into(),
        line_start: 1,
        line_end: 1,
        file_sha256: sha256_hex(excerpt.as_bytes()),
        excerpt_sha256: sha256_hex(excerpt.as_bytes()),
        excerpt: excerpt.into(),
        coverage: "known".into(),
        freshness: "FRESH".into(),
        addressed: true,
        usable_as_known: true,
        excerpt_truncated: false,
    }
}

fn basis(work: &str, id: &str, path: &str, sha: &str, kind: &str, independent: bool) -> BasisLink {
    BasisLink {
        work_id: work.into(),
        basis_id: id.into(),
        kind: kind.into(),
        source_path: path.into(),
        source_sha256: sha.into(),
        independent,
    }
}

#[test]
fn explicit_basis_on_the_read_bytes_is_the_only_related_work() {
    let excerpt = "pub fn alpha() {}\n";
    let fragment = known(excerpt);
    let sha = fragment.file_sha256.clone();
    let impact = relate(
        &fragment,
        &[
            basis("work-causal", "basis-1", "src/lib.rs", &sha, "basis", false),
            basis("work-mention", "mention-1", "src/lib.rs", &sha, "doc_mention", false),
            basis("work-independent", "basis-2", "src/lib.rs", &sha, "basis", true),
            basis("work-other", "basis-3", "other/lib.rs", &sha, "basis", false),
        ],
    );
    assert_eq!(impact.coverage, "known");
    assert_eq!(impact.freshness, "FRESH");
    assert_eq!(impact.related_works.len(), 1);
    assert_eq!(impact.related_works[0].work_id, "work-causal");
    assert_eq!(impact.related_works[0].source_sha256, sha);
    let reasons: Vec<_> = impact
        .not_causal
        .iter()
        .map(|item| (item.work_id.as_str(), item.reason.as_str()))
        .collect();
    assert!(reasons.contains(&("work-mention", "mention")));
    assert!(reasons.contains(&("work-independent", "independent_basis")));
    assert!(reasons.contains(&("work-other", "other_source")));
    assert!(!impact.related_works.iter().any(|item| item.work_id == "work-independent"));
}

#[test]
fn partial_unknown_stale_deleted_and_unpinned_are_not_causal() {
    let excerpt = "pub fn alpha() {}\n";
    let sha = sha256_hex(excerpt.as_bytes());
    let link = basis("work-a", "basis-1", "src/lib.rs", &sha, "basis", false);
    let mut partial = known(excerpt);
    partial.coverage = "partial".into();
    partial.usable_as_known = false;
    assert_eq!(relate(&partial, &[link.clone()]).not_causal[0].reason, "partial");

    let mut unknown = known(excerpt);
    unknown.coverage = "unknown".into();
    unknown.freshness = "UNKNOWN".into();
    unknown.usable_as_known = false;
    assert_eq!(relate(&unknown, &[link.clone()]).not_causal[0].reason, "stale_or_unknown");

    let mut stale = known(excerpt);
    stale.freshness = "STALE".into();
    stale.usable_as_known = false;
    assert_eq!(relate(&stale, &[link.clone()]).not_causal[0].reason, "stale_or_unknown");

    let mut deleted = known(excerpt);
    deleted.coverage = "deleted".into();
    deleted.excerpt.clear();
    deleted.excerpt_sha256.clear();
    deleted.file_sha256.clear();
    deleted.addressed = false;
    deleted.usable_as_known = false;
    deleted.freshness = "STALE".into();
    assert_eq!(relate(&deleted, &[link.clone()]).not_causal[0].reason, "deleted");
    assert!(relate(&deleted, &[link.clone()]).related_works.is_empty());

    let mut unpinned = link.clone();
    unpinned.source_sha256.clear();
    assert_eq!(relate(&known(excerpt), &[unpinned]).not_causal[0].reason, "unpinned");
}

#[test]
fn excerpt_hash_mismatch_and_old_digest_do_not_relate() {
    let excerpt = "pub fn alpha() {}\n";
    let mut fragment = known(excerpt);
    let old = fragment.file_sha256.clone();
    fragment.excerpt = "pub fn beta() {}\n".into();
    fragment.file_sha256 = sha256_hex(fragment.excerpt.as_bytes());
    let impact = relate(&fragment, &[basis("work-a", "basis-1", "src/lib.rs", &old, "basis", false)]);
    assert!(!impact.fragment.addressed);
    assert!(impact.related_works.is_empty());
    assert_eq!(impact.not_causal[0].reason, "unpinned");

    let current = known("pub fn beta() {}\n");
    let impact = relate(&current, &[basis("work-a", "basis-1", "src/lib.rs", &old, "basis", false)]);
    assert_eq!(impact.not_causal[0].reason, "other_source");
}

#[test]
fn envelope_fragment_is_the_caller_seam() {
    let excerpt = "pub fn alpha() {}\n";
    let fragment = known(excerpt);
    let envelope = serde_json::json!({ "fragment": fragment });
    let parsed = fragment_from_value(&envelope).unwrap();
    assert_eq!(parsed.excerpt_sha256, sha256_hex(excerpt.as_bytes()));
    let impact = relate_envelope(
        &envelope,
        &[basis("work-causal", "basis-1", "src\\lib.rs", &parsed.file_sha256, "basis", false)],
    )
    .unwrap();
    assert_eq!(impact.related_works.len(), 1);
    assert!(fragment_from_value(&serde_json::json!({"schema": "other"})).is_err());
}
