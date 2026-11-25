use std::fs;
use std::path::PathBuf;

use fgraph::build;
use fgraph::model::{sha256_hex, FRAGMENT_SCHEMA};
use fgraph::policy::Policy;
use fgraph::service::{self, CliOptions};

struct Proj {
    _parent: tempfile::TempDir,
    root: PathBuf,
    data: PathBuf,
}

fn proj() -> Proj {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("proj");
    let data = parent.path().join("data");
    fs::create_dir(&root).unwrap();
    Proj { _parent: parent, root, data }
}

fn write(project: &Proj, rel: &str, bytes: &str) {
    let path = project.root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, bytes).unwrap();
}

fn index(project: &Proj) {
    let policy = Policy::for_root(&project.root);
    build::build(&project.root, &policy, &project.data, false).unwrap();
}

fn impact(project: &Proj, target: &str) -> fgraph::model::Envelope {
    impact_with(project, target, None)
}

fn impact_with(project: &Proj, target: &str, policy: Option<PathBuf>) -> fgraph::model::Envelope {
    let (env, _) = service::execute(&CliOptions {
        command: "impact".into(),
        root: project.root.clone(),
        data: project.data.clone(),
        target: Some(target.into()),
        policy,
        ..CliOptions::default()
    });
    env
}

#[test]
fn fresh_source_fragment_is_addressed_by_excerpt_hash() {
    let project = proj();
    let body = "pub fn alpha() {}\n";
    write(&project, "src/lib.rs", body);
    index(&project);
    let env = impact(&project, "src/lib.rs");
    let fragment = env.fragment.expect("fragment");
    assert_eq!(fragment.schema, FRAGMENT_SCHEMA);
    assert_eq!(fragment.path, "src/lib.rs");
    assert_eq!(fragment.coverage, "known");
    assert_eq!(fragment.freshness, "FRESH");
    assert_eq!((fragment.line_start, fragment.line_end), (1, 1));
    assert_eq!(fragment.excerpt, body);
    assert_eq!(fragment.excerpt_sha256, sha256_hex(body.as_bytes()));
    assert_eq!(fragment.file_sha256, sha256_hex(body.as_bytes()));
    assert!(fragment.addressed && fragment.usable_as_known);
    assert!(fragment.notes.iter().any(|note| note.contains("not a grant")));
}

#[test]
fn partial_parse_keeps_the_excerpt_and_is_not_known() {
    let project = proj();
    let body = "fn broken( {\nstruct Keep { value: i32 }\n";
    write(&project, "src/lib.rs", body);
    index(&project);
    let fragment = impact(&project, "src/lib.rs").fragment.unwrap();
    assert_eq!(fragment.coverage, "partial");
    assert_eq!(fragment.freshness, "FRESH");
    assert_eq!(fragment.excerpt_sha256, sha256_hex(body.as_bytes()));
    assert!(fragment.addressed);
    assert!(!fragment.usable_as_known);
}

#[test]
fn unsupported_file_is_unknown_and_still_hashed() {
    let project = proj();
    let body = "def alpha():\n    return 1\n";
    write(&project, "note.py", body);
    write(&project, "src/lib.rs", "pub fn anchor() {}\n");
    index(&project);
    let env = impact(&project, "note.py");
    let fragment = env.fragment.expect("fragment");
    assert_eq!(fragment.coverage, "unknown");
    assert_eq!(fragment.freshness, "UNKNOWN");
    assert_eq!(fragment.excerpt_sha256, sha256_hex(body.as_bytes()));
    assert!(!fragment.usable_as_known);
    assert!(env.consumers.iter().all(|edge| edge.kind != "call" && edge.kind != "use"));
}

#[test]
fn changed_bytes_are_stale_and_deleted_source_has_no_excerpt() {
    let project = proj();
    write(&project, "src/lib.rs", "pub fn alpha() {}\n");
    index(&project);
    let changed = "pub fn beta() {}\n";
    write(&project, "src/lib.rs", changed);
    let stale = impact(&project, "src/lib.rs").fragment.unwrap();
    assert_eq!(stale.freshness, "STALE");
    assert_eq!(stale.excerpt, changed);
    assert_eq!(stale.file_sha256, sha256_hex(changed.as_bytes()));
    assert!(!stale.usable_as_known);

    fs::remove_file(project.root.join("src/lib.rs")).unwrap();
    let deleted = impact(&project, "src/lib.rs").fragment.unwrap();
    assert_eq!(deleted.coverage, "deleted");
    assert_eq!(deleted.freshness, "STALE");
    assert!(deleted.excerpt.is_empty());
    assert!(!deleted.addressed && !deleted.usable_as_known);
    assert_ne!(deleted.file_sha256, sha256_hex(changed.as_bytes()));
}

#[test]
fn mention_is_not_a_resolved_code_edge() {
    let project = proj();
    write(&project, "src/lib.rs", "pub fn alpha() {}\n");
    write(&project, "README.md", "See `src/lib.rs` and `alpha`.\n");
    index(&project);
    let env = impact(&project, "src/lib.rs");
    assert!(env.consumers.iter().any(|edge| edge.kind == "doc_mention"));
    assert!(env.consumers.iter().all(|edge| edge.kind != "basis"));
    let fragment = env.fragment.unwrap();
    assert!(fragment.usable_as_known);
    assert!(!fragment.excerpt.contains("See"));
}

#[test]
fn changed_policy_and_foreign_root_do_not_serve_old_bytes() {
    let project = proj();
    let body = "pub fn alpha() { let _ = \"CANARY_POLICY_BYTES\"; }\n";
    write(&project, "src/lib.rs", body);
    index(&project);
    let policy_path = project._parent.path().join("policy.json");
    fs::write(
        &policy_path,
        serde_json::to_vec(&serde_json::json!({
            "schema": "fgraph.policy.v1",
            "allowed_roots": [project.root],
            "deny_globs": ["src/**"]
        }))
        .unwrap(),
    )
    .unwrap();
    let denied = impact_with(&project, "src/lib.rs", Some(policy_path));
    assert_eq!(denied.error.as_ref().unwrap().code, "POLICY_MISMATCH");
    assert!(denied.consumers.is_empty());
    let text = serde_json::to_string(&denied).unwrap();
    assert!(!text.contains("CANARY_POLICY_BYTES"));
    assert!(!denied.fragment.unwrap().usable_as_known);

    let other = proj();
    write(&other, "src/lib.rs", "pub fn local() {}\n");
    let (env, _) = service::execute(&CliOptions {
        command: "impact".into(),
        root: other.root.clone(),
        data: project.data.clone(),
        target: Some("src/lib.rs".into()),
        ..CliOptions::default()
    });
    assert_eq!(env.error.as_ref().unwrap().code, "ROOT_MISMATCH");
    assert!(env.consumers.is_empty());
    let text = serde_json::to_string(&env).unwrap();
    assert!(!text.contains("CANARY_POLICY_BYTES"));
}

#[test]
fn ignored_and_private_bytes_are_not_fragment_text() {
    let project = proj();
    write(&project, ".gitignore", "hidden.rs\n");
    write(&project, "hidden.rs", "pub fn hidden() { let _ = \"CANARY_IGNORED\"; }\n");
    write(&project, "private/secret.rs", "pub fn secret() { let _ = \"CANARY_PRIVATE\"; }\n");
    write(&project, "src/lib.rs", "pub fn alpha() {}\n");
    index(&project);
    for target in ["hidden.rs", "private/secret.rs"] {
        let env = impact(&project, target);
        let text = serde_json::to_string(&env).unwrap();
        assert!(!text.contains("CANARY_IGNORED"), "{target}: {text}");
        assert!(!text.contains("CANARY_PRIVATE"), "{target}: {text}");
        let fragment = env.fragment.expect(target);
        assert!(!fragment.usable_as_known);
        assert!(fragment.excerpt.is_empty());
    }
}
