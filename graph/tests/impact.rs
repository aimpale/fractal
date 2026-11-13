use std::fs;
use std::path::{Path, PathBuf};

use fgraph::build::{self, BuildError};
use fgraph::index;
use fgraph::model::ParseState;
use fgraph::policy::Policy;
use fgraph::scan::{self, ScanOptions};
use fgraph::service::{self, CliOptions};

fn fixture_src() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/projA")
}

fn copy_dir(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let ty = entry.file_type().unwrap();
        let to = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir(&entry.path(), &to);
        } else {
            fs::copy(entry.path(), to).unwrap();
        }
    }
}

struct Fixture {
    _root: tempfile::TempDir,
    root: PathBuf,
    _data: tempfile::TempDir,
    data: PathBuf,
}

fn fixture() -> Fixture {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("projA");
    copy_dir(&fixture_src(), &project);
    let data = tempfile::tempdir().unwrap();
    let data_path = data.path().to_path_buf();
    Fixture {
        _root: root,
        root: project,
        _data: data,
        data: data_path,
    }
}

#[test]
fn revoked_policy_never_serves_old_edges_or_old_snapshot() {
    let f = fixture();
    build_fixture(&f);
    let policy_path = f.data.join("current-policy.json");
    fs::write(&policy_path, serde_json::to_vec(&serde_json::json!({
        "schema":"fgraph.policy.v1","allowed_roots":[f.root],"deny_globs":["report/**"]
    })).unwrap()).unwrap();
    for command in ["impact", "status"] {
        let mut options = options(&f, command, Some("billing/src/lib.rs"));
        options.policy = Some(policy_path.clone());
        let (env, _) = service::execute(&options);
        assert_eq!(env.error.as_ref().unwrap().code, "POLICY_MISMATCH");
        assert!(env.snapshot.is_none());
        assert!(env.consumers.is_empty() && env.transitive.is_empty() && env.contracts.is_empty());
        if let Some(fallback) = env.fallback {
            assert!(fallback.hits.iter().all(|hit| !hit.path.starts_with("report/")));
        }
    }
}

#[test]
fn ignore_scope_change_does_not_return_the_previous_projection() {
    let f = fixture();
    build_fixture(&f);
    fs::write(f.root.join(".gitignore"), "target/\nreport/\n").unwrap();
    let (env, _) = service::execute(&options(&f, "impact", Some("billing/src/lib.rs")));
    assert_eq!(env.error.as_ref().unwrap().code, "SCOPE_CHANGED");
    assert!(env.snapshot.is_none() && env.consumers.is_empty());
}

#[test]
fn require_fresh_rejects_no_index_instead_of_successful_text_fallback() {
    let f = fixture();
    let mut options = options(&f, "impact", Some("billing/src/lib.rs"));
    options.require_fresh = true;
    let (env, code) = service::execute(&options);
    assert_eq!(code, 2);
    assert!(!env.ok && env.snapshot.is_none());
}

#[test]
fn protected_source_data_and_direct_library_scope_are_not_grants() {
    let f = fixture();
    let other = tempfile::tempdir().unwrap();
    let policy = Policy::for_root(&f.root);
    assert!(scan::scan(other.path(), &policy, &ScanOptions::default()).is_err());
    let inside = f.root.join("not-a-storage-location");
    assert!(build::build(&f.root, &policy, &inside, false).is_err());
    assert!(!inside.exists());
    let synthetic = f.root.join(".codex");
    fs::create_dir(&synthetic).unwrap();
    fs::write(synthetic.join("synthetic.rs"), "SYNTHETIC_PROTECTED").unwrap();
    let mut options = options(&f, "index", None);
    options.root = synthetic;
    let (env, code) = service::execute(&options);
    assert_eq!(code, 2);
    assert_eq!(env.error.unwrap().code, "DENIED");
    options.root = f.root.clone();
    options.data = f.root.join(".git");
    let (env, code) = service::execute(&options);
    assert_eq!(code, 2);
    assert_eq!(env.error.unwrap().code, "DENIED");
    assert!(!options.data.exists());
}

#[test]
fn explicitly_selected_denied_root_cannot_bypass_the_builtin_source_boundary() {
    for name in ["synthetic-data", "synthetic-runtime", "target", "build"] {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join(name);
        fs::create_dir(&root).unwrap();
        fs::write(root.join("canary.rs"), "pub fn must_not_be_read() {}\n").unwrap();
        let data = parent.path().join("projection");
        let policy = Policy::for_root(&root);
        assert!(scan::scan(&root, &policy, &ScanOptions::default()).is_err());
        assert!(build::build(&root, &policy, &data, false).is_err());
        assert!(!data.exists());
        let policy_file = parent.path().join("policy.json");
        fs::write(&policy_file, serde_json::to_vec(&serde_json::json!({
            "schema":"fgraph.policy.v1", "allowed_roots":[root], "deny_globs":[]
        })).unwrap()).unwrap();
        assert!(Policy::from_file(&policy_file, &root).is_err());
        let (env, code) = service::execute(&CliOptions {
            command:"index".into(), root:root.clone(), data:data.clone(),
            ..Default::default()
        });
        assert_eq!(code, 2);
        assert_eq!(env.error.unwrap().code, "DENIED");
        assert_eq!(env.coverage.files_scanned, 0);
        assert!(!data.exists());
    }
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("safe-project");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("allowed.rs"), "pub fn readable() {}\n").unwrap();
    let policy = Policy::for_root(&root);
    assert_eq!(scan::scan(&root, &policy, &ScanOptions::default()).unwrap().files.len(), 1);
}

#[test]
fn escaping_doc_include_and_path_attribute_do_not_resolve_to_internal_files() {
    let f = fixture();
    fs::write(f.root.join("docs/escape.md"),
        "[outside](../../billing/src/lib.rs)\n[inside](../billing/src/lib.rs)\n").unwrap();
    let main = f.root.join("app/src/main.rs");
    let mut source = fs::read_to_string(&main).unwrap();
    source.push_str("\ninclude!(\"../../../billing/src/lib.rs\");\n#[path = \"../../../billing/src/lib.rs\"]\nmod escaped_module;\n");
    fs::write(&main, source).unwrap();
    build_fixture(&f);
    let latest = index::open_latest(&f.data).unwrap();
    let file = latest.data.facts.iter().find(|file|file.rel=="app/src/main.rs").unwrap();
    assert!(file.includes.iter().any(|fact|fact.literal.as_deref()==Some("../../../billing/src/lib.rs")));
    assert!(file.path_attrs.iter().any(|fact|fact.path=="../../../billing/src/lib.rs"));
    let project = fgraph::resolve::Project::new(&latest.data);
    assert!(!project.code_edges().iter().any(|edge|
        edge.from.path=="app/src/main.rs"
        && matches!(edge.kind.as_str(),"include"|"path_attr"|"mod")
        && edge.to.path.as_deref()==Some("billing/src/lib.rs")));
    let (env, _) = service::execute(&options(&f,"impact",Some("billing/src/lib.rs")));
    let links: Vec<_> = env.consumers.iter().filter(|edge|
        edge.kind=="doc_link" && edge.from.path=="docs/escape.md").collect();
    assert_eq!(links.len(),1);
    assert_eq!(links[0].from.line,Some(2));
}

fn build_fixture(f: &Fixture) {
    let policy = Policy::for_root(&f.root);
    build::build(&f.root, &policy, &f.data, false).unwrap();
}

fn options(f: &Fixture, command: &str, target: Option<&str>) -> CliOptions {
    CliOptions {
        command: command.to_string(),
        root: f.root.clone(),
        data: f.data.clone(),
        target: target.map(|s| s.to_string()),
        depth: 2,
        limit: 200,
        max_unknowns: 100,
        require_fresh: false,
        ..Default::default()
    }
}

fn has_consumer(env: &fgraph::model::Envelope, path: &str, line: u32, kind: &str) -> bool {
    env.consumers
        .iter()
        .any(|e| e.from.path == path && e.from.line == Some(line) && e.kind == kind)
}

#[test]
fn alias_reexport_macro_and_method_are_distinguished() {
    let f = fixture();
    build_fixture(&f);
    let (env, code) = service::execute(&options(
        &f,
        "impact",
        Some("billing::charge_mod::charge"),
    ));
    assert_eq!(code, 0, "{:?}", env.error);
    assert_eq!(env.schema, "fgraph.envelope.v1");
    assert!(has_consumer(&env, "app/src/main.rs", 1, "use"));
    assert!(has_consumer(&env, "app/src/main.rs", 4, "call"));
    assert!(has_consumer(&env, "app/src/main.rs", 5, "call"));
    assert!(has_consumer(&env, "app/src/main.rs", 6, "macro"));
    assert!(has_consumer(&env, "report/src/lib.rs", 4, "call"));
    let cfg = env
        .consumers
        .iter()
        .find(|e| e.from.path == "report/src/lib.rs" && e.from.line == Some(9))
        .expect("cfg-gated call");
    assert_eq!(cfg.status, "conditional", "{cfg:?}");
    assert!(cfg.condition.as_deref().unwrap_or("").contains("legacy"));
    // A method call with the same final name is not a consumer of a free fn.
    assert!(!env
        .consumers
        .iter()
        .any(|e| e.from.path == "app/src/main.rs" && e.from.line == Some(9) && e.kind == "call"));
    // A comment and a same-name foreign crate are not consumers.
    assert!(!env
        .consumers
        .iter()
        .any(|e| e.from.path == "app/src/main.rs" && e.from.line == Some(7)));
    assert!(!env
        .consumers
        .iter()
        .any(|e| e.from.path.starts_with("foreign/") || e.from.path.starts_with("ignored/")));
    // The unresolved same-name local call remains visible.
    assert!(env.unknowns.iter().any(|u| {
        u.kind == "unresolved_call"
            && u.path.as_deref() == Some("app/src/orphan.rs")
            && u.name.as_deref() == Some("charge")
    }));
    // Registry contract and doc-suggested check.
    assert!(env.contracts.iter().any(|c| c.id == "D99"));
    assert!(
        env.checks
            .iter()
            .any(|c| c.command.contains("cargo test -p report")),
        "{:?}",
        env.checks
    );
    // Generated input is explicit, not silently covered.
    assert!(env
        .coverage
        .generated
        .iter()
        .any(|g| g.path == "report/src/lib.rs"));
}

#[test]
fn file_target_returns_consumers_contracts_and_transitive() {
    let f = fixture();
    build_fixture(&f);
    let (env, code) = service::execute(&options(&f, "impact", Some("billing/src/lib.rs")));
    assert_eq!(code, 0, "{:?}", env.error);
    assert!(has_consumer(&env, "app/src/main.rs", 1, "use"));
    assert!(has_consumer(&env, "report/src/lib.rs", 4, "call"));
    assert!(env.contracts.iter().any(|c| c.id == "D99"));
    // Path dependency edges are manifest-backed and transitive.
    assert!(env.transitive.iter().any(|e| {
        e.kind == "pkg"
            && e.from.path == "app/Cargo.toml"
            && e.to.package.as_deref() == Some("billing")
    }));
}

#[test]
fn slint_declaration_maps_to_generated_rust_names_conditionally() {
    let f = fixture();
    build_fixture(&f);
    let (env, code) = service::execute(&options(&f, "impact", Some("ui/app.slint")));
    assert_eq!(code, 0, "{:?}", env.error);
    for (line, kind) in [(4u32, "on_submit"), (5, "on_demo_action"), (6, "set_draft"), (7, "invoke_scroll_bottom")] {
        let e = env
            .consumers
            .iter()
            .find(|e| e.from.path == "app/src/slint_use.rs" && e.from.line == Some(line))
            .unwrap_or_else(|| panic!("missing slint binding line {line}: {:?}", env.consumers));
        assert_eq!(e.kind, "slint_binding");
        assert_eq!(e.status, "conditional");
        assert!(e.basis.contains(kind));
    }
}

#[test]
fn no_index_returns_fallback_and_never_reads_private_or_foreign_root() {
    let f = fixture();
    // No index: only the declared root is scanned by the fallback.
    let (env, code) = service::execute(&options(&f, "impact", Some("charge")));
    assert_eq!(code, 0, "{:?}", env.error);
    assert_eq!(env.status, "no_index");
    let fallback = env.fallback.as_ref().expect("fallback");
    assert!(!fallback.trustworthy);
    assert!(fallback.hits.iter().any(|h| h.path == "app/src/main.rs"));
    assert!(!fallback
        .hits
        .iter()
        .any(|h| h.path.starts_with("private/")
            || h.path.starts_with("target/")
            || h.path.starts_with("build/")));
    assert!(env.coverage.denied >= 1);
}

#[test]
fn stale_and_change_classes_are_visible() {
    let f = fixture();
    build_fixture(&f);
    // Dirty modification.
    let main = f.root.join("app/src/main.rs");
    let mut text = fs::read_to_string(&main).unwrap();
    text.push_str("\n// dirty edit\n");
    fs::write(&main, text).unwrap();
    let (env, code) = service::execute(&options(&f, "status", None));
    assert_eq!(code, 0);
    let snap = env.snapshot.as_ref().unwrap();
    assert_eq!(snap.status, "STALE");
    assert!(snap.changed_paths.iter().any(|p| p == "app/src/main.rs"));
    // Untracked new file.
    fs::write(f.root.join("app/src/new.rs"), "pub fn new_file() {}\n").unwrap();
    let (env, _) = service::execute(&options(&f, "status", None));
    let snap = env.snapshot.as_ref().unwrap();
    assert!(snap.changed_paths.iter().any(|p| p == "app/src/new.rs"));
    // Deleting a file that was not in the accepted snapshot returns to the
    // indexed scope; deleting an indexed file is a visible removal.
    fs::remove_file(f.root.join("app/src/new.rs")).unwrap();
    let (env, _) = service::execute(&options(&f, "status", None));
    let snap = env.snapshot.as_ref().unwrap();
    assert!(snap.changed_paths.iter().any(|p| p == "app/src/main.rs"));
    assert!(!snap.changed_paths.iter().any(|p| p == "app/src/new.rs"));
    fs::remove_file(f.root.join("app/src/slint_use.rs")).unwrap();
    let (env, _) = service::execute(&options(&f, "status", None));
    assert!(env
        .snapshot
        .as_ref()
        .unwrap()
        .changed_paths
        .iter()
        .any(|p| p == "app/src/slint_use.rs"));
    fs::copy(
        fixture_src().join("app/src/slint_use.rs"),
        f.root.join("app/src/slint_use.rs"),
    )
    .unwrap();
    // Rename.
    fs::rename(f.root.join("app/src/orphan.rs"), f.root.join("app/src/orphan2.rs")).unwrap();
    let (env, _) = service::execute(&options(&f, "status", None));
    let snap = env.snapshot.as_ref().unwrap();
    assert!(snap.changed_paths.iter().any(|p| p == "app/src/orphan.rs"));
    assert!(snap.changed_paths.iter().any(|p| p == "app/src/orphan2.rs"));
    // Config change.
    let cargo = f.root.join("app/Cargo.toml");
    let mut cargo_text = fs::read_to_string(&cargo).unwrap();
    cargo_text.push_str("\n# config edit\n");
    fs::write(&cargo, cargo_text).unwrap();
    let (env, _) = service::execute(&options(&f, "status", None));
    assert!(env
        .snapshot
        .as_ref()
        .unwrap()
        .changed_paths
        .iter()
        .any(|p| p == "app/Cargo.toml"));
    // Reverted bytes become FRESH again (no mtime/HEAD shortcut).
    let original = fs::read_to_string(fixture_src().join("app/src/main.rs")).unwrap();
    fs::write(&main, original).unwrap();
    let original_orphan = fs::read_to_string(fixture_src().join("app/src/orphan.rs")).unwrap();
    fs::write(f.root.join("app/src/orphan2.rs"), original_orphan).unwrap();
    fs::remove_file(f.root.join("app/src/orphan2.rs")).unwrap();
    fs::write(f.root.join("app/src/orphan.rs"), fs::read(fixture_src().join("app/src/orphan.rs")).unwrap()).unwrap();
    let original_cargo = fs::read(fixture_src().join("app/Cargo.toml")).unwrap();
    fs::write(&cargo, original_cargo).unwrap();
    let (env, _) = service::execute(&options(&f, "status", None));
    assert_eq!(env.snapshot.as_ref().unwrap().status, "FRESH");
}

#[test]
fn two_worktrees_have_independent_freshness() {
    let a = fixture();
    let b = fixture();
    build_fixture(&a);
    build_fixture(&b);
    fs::write(a.root.join("app/src/main.rs"), "fn main() {}\n").unwrap();
    let (sa, _) = service::execute(&options(&a, "status", None));
    let (sb, _) = service::execute(&options(&b, "status", None));
    assert_eq!(sa.snapshot.as_ref().unwrap().status, "STALE");
    assert_eq!(sb.snapshot.as_ref().unwrap().status, "FRESH");
    assert_ne!(
        sa.snapshot.as_ref().unwrap().project_id,
        sb.snapshot.as_ref().unwrap().project_id
    );
}

#[test]
fn unicode_crlf_and_windows_case() {
    let f = fixture();
    let path = f.root.join("app/src/Р В РІР‚СљР РЋРЎв„ўnicode.rs");
    let content = "// Р В Р Р‹Р В РЎвЂњР В Р Р‹Р Р†Р вЂљРЎв„ўР В Р Р‹Р В РІР‚С™Р В Р’В Р РЋРІР‚СћР В Р’В Р РЋРІР‚СњР В Р’В Р вЂ™Р’В°\r\npub fn unicode_fn() -> u64 {\r\n    billing::charge_mod::charge(1)\r\n}\r\n";
    fs::write(&path, content.as_bytes()).unwrap();
    build_fixture(&f);
    let (env, code) = service::execute(&options(&f, "impact", Some("billing::charge_mod::charge")));
    assert_eq!(code, 0);
    let e = env
        .consumers
        .iter()
        .find(|e| e.from.path == "app/src/Р В РІР‚СљР РЋРЎв„ўnicode.rs")
        .expect("unicode CRLF consumer");
    assert_eq!(e.from.line, Some(3));
    // Windows path comparison is case-insensitive through rel_key.
    let (status, _) = service::execute(&options(&f, "status", None));
    assert_eq!(status.snapshot.unwrap().status, "FRESH");
    let root_upper = PathBuf::from(f.root.to_string_lossy().to_uppercase());
    let (impact, _) = service::execute(&CliOptions {
        target: Some("APP/SRC/MAIN.RS".to_string()),
        root: root_upper,
        ..options(&f, "impact", None)
    });
    assert!(
        impact.target.as_ref().is_some_and(|t| t.kind == "file"),
        "{:?}",
        impact.target
    );
}

#[test]
fn partial_parse_is_explicit_and_aborted_build_does_not_replace_accepted() {
    let f = fixture();
    build_fixture(&f);
    let before = index::open_latest(&f.data).unwrap().generation;
    let policy = Policy::for_root(&f.root);
    // Force a build abort before publication; the accepted generation survives.
    match build::build(&f.root, &policy, &f.data, true) {
        Err(BuildError::Aborted) => {}
        other => panic!("expected abort, got {other:?}"),
    }
    let after = index::open_latest(&f.data).unwrap();
    assert_eq!(after.generation, before);
    // A genuinely broken file is partial, not silently complete.
    fs::write(
        f.root.join("app/src/broken.rs"),
        "pub fn broken( {\n    billing::charge_mod::charge(1)\n",
    )
    .unwrap();
    let policy = Policy::for_root(&f.root);
    let report = build::build(&f.root, &policy, &f.data, false).unwrap();
    assert!(!report.data.coverage.partial_files.is_empty());
    let latest = index::open_latest(&f.data).unwrap();
    let broken = latest
        .data
        .facts
        .iter()
        .find(|x| x.rel == "app/src/broken.rs")
        .unwrap();
    assert_eq!(broken.parse, ParseState::Partial);
}

#[test]
fn stale_index_can_be_refused_with_require_fresh() {
    let f = fixture();
    build_fixture(&f);
    fs::write(f.root.join("app/src/main.rs"), "fn main() {}\n").unwrap();
    let mut opts = options(&f, "impact", Some("billing::charge_mod::charge"));
    opts.require_fresh = true;
    let (env, code) = service::execute(&opts);
    assert_eq!(code, 2);
    assert_eq!(env.status, "stale");
    assert_eq!(env.error.as_ref().unwrap().code, "STALE");
    assert!(env.consumers.is_empty());
}

#[test]
fn direct_scan_compare_detects_a_write_between_passes() {
    let f = fixture();
    let policy = Policy::for_root(&f.root);
    let a = scan::scan(&f.root, &policy, &ScanOptions::default()).unwrap();
    let main = f.root.join("app/src/main.rs");
    let mut text = fs::read_to_string(&main).unwrap();
    text.push_str("\n// changed\n");
    fs::write(&main, text).unwrap();
    let b = scan::scan(&f.root, &policy, &ScanOptions::default()).unwrap();
    let change = scan::compare_scans(&a, &b);
    assert!(!change.is_empty());
    assert!(change.modified.iter().any(|p| p == "app/src/main.rs"));
}

#[test]
fn production_warm_build_advances_fence_without_a_new_content_generation() {
    let f = fixture();
    build_fixture(&f);
    let first = index::open_latest(&f.data).unwrap();
    let older = index::allocate_build_gen(&f.data).unwrap();
    let main = f.root.join("app/src/main.rs");
    let original = fs::read(&main).unwrap();
    let mut changed = original.clone();
    changed.extend_from_slice(b"\n// content seen by the older pending builder\n");
    fs::write(&main, changed).unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let policy = Policy::for_root(&f.root);
    let older_data = build::build(&f.root, &policy, scratch.path(), false).unwrap().data;
    fs::write(&main, original).unwrap();

    let warm = build::build(&f.root, &policy, &f.data, false).unwrap();
    assert!(warm.accepted && warm.same_content);
    assert_eq!(warm.generation, first.generation);
    assert!(warm.build_generation > older);
    let late = index::publish(&f.data, older, &older_data).unwrap();
    assert!(!late.accepted && late.superseded);
    let latest = index::open_latest(&f.data).unwrap();
    assert_eq!(latest.generation, first.generation);
    assert_eq!(latest.build_generation, warm.build_generation);
    assert_eq!(latest.manifest.scope_digest, first.manifest.scope_digest);
}

#[test]
fn limits_depth_and_deterministic_order_are_explicit() {
    let f = fixture();
    build_fixture(&f);
    let mut opts = options(&f, "impact", Some("billing::charge_mod::charge"));
    opts.limit = 2;
    opts.depth = 1;
    let (a, _) = service::execute(&opts);
    assert!(a.consumers.len() <= 2);
    assert!(a.limits.truncated_edges);
    assert!(a.limits.edges_total > a.consumers.len());
    assert!(a.transitive.is_empty());
    let (b, _) = service::execute(&opts);
    assert_eq!(
        serde_json::to_string(&a.consumers).unwrap(),
        serde_json::to_string(&b.consumers).unwrap()
    );
    assert_eq!(
        serde_json::to_string(&a.contracts).unwrap(),
        serde_json::to_string(&b.contracts).unwrap()
    );
    assert_eq!(
        serde_json::to_string(&a.unknowns).unwrap(),
        serde_json::to_string(&b.unknowns).unwrap()
    );
    // Depth 2 keeps the manifest-backed package consumers as transitive.
    let mut deep = options(&f, "impact", Some("billing/src/lib.rs"));
    deep.depth = 2;
    let (c, _) = service::execute(&deep);
    assert!(c.transitive.iter().any(|e| e.kind == "pkg"));
}

#[test]
fn ambiguous_target_is_refused_with_candidates() {
    let f = fixture();
    build_fixture(&f);
    let (env, code) = service::execute(&options(&f, "impact", Some("charge")));
    assert_eq!(code, 2);
    assert_eq!(env.status, "error");
    assert_eq!(env.error.as_ref().unwrap().code, "AMBIGUOUS_TARGET");
    let target = env.target.as_ref().unwrap();
    assert!(target.ambiguous.len() >= 2);
    assert!(target.ambiguous.iter().any(|s| s.ends_with("charge")));
}

#[test]
fn schema_mismatch_and_corrupt_index_have_clear_fallbacks() {
    let f = fixture();
    build_fixture(&f);
    // Schema mismatch is a clear NO_INDEX, not a silent migration.
    let conn = rusqlite::Connection::open(index::db_path(&f.data)).unwrap();
    conn.execute("UPDATE meta SET value='999' WHERE key='schema'", [])
        .unwrap();
    drop(conn);
    let (env, code) = service::execute(&options(&f, "status", None));
    assert_eq!(code, 0);
    assert_eq!(env.status, "no_index");
    assert_eq!(env.error.as_ref().unwrap().code, "SCHEMA_MISMATCH");
    let (impact, code) = service::execute(&options(&f, "impact", Some("charge")));
    assert_eq!(code, 0);
    assert_eq!(impact.status, "no_index");
    assert!(!impact.fallback.as_ref().unwrap().trustworthy);
    // Corrupt bytes are a partial textual fallback, not a false answer.
    let db = index::db_path(&f.data);
    let _ = fs::remove_file(f.data.join("index.db-wal"));
    let _ = fs::remove_file(f.data.join("index.db-shm"));
    fs::write(&db, b"this is not a sqlite database").unwrap();
    let (corrupt, code) = service::execute(&options(&f, "impact", Some("charge")));
    assert_eq!(code, 0);
    assert_eq!(corrupt.status, "partial");
    assert_eq!(corrupt.error.as_ref().unwrap().code, "INDEX_CORRUPT");
    assert!(!corrupt.fallback.as_ref().unwrap().trustworthy);
}

#[test]
fn status_without_an_index_is_explicit() {
    let f = fixture();
    let (env, code) = service::execute(&options(&f, "status", None));
    assert_eq!(code, 0);
    assert_eq!(env.status, "no_index");
    assert!(env.error.as_ref().unwrap().code == "NO_INDEX");
    assert!(env.coverage.files_scanned > 0);
}

#[test]
fn require_fresh_refuses_stale_and_empty_is_not_absence() {
    let f = fixture();
    build_fixture(&f);
    // A target with no resolved consumer but with generated/unknown coverage
    // must not be reported as "no dependencies".
    let (empty, code) = service::execute(&options(&f, "impact", Some("foreign::charge")));
    assert_eq!(code, 0);
    assert_ne!(empty.status, "stale");
    assert!(empty.unknowns.iter().any(|u| u.kind == "generated"));
    // Stale refusal already covered; keep this test focused on the semantic
    // distinction between empty and unknown.
    assert!(empty.ok);
}

#[test]
fn windows_executable_emits_the_same_json_envelope() {
    let f = fixture();
    let exe = env!("CARGO_BIN_EXE_fgraph");
    let index = std::process::Command::new(exe)
        .args([
            "index",
            "--root",
            f.root.to_str().unwrap(),
            "--data",
            f.data.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(index.status.success(), "stderr={}", String::from_utf8_lossy(&index.stderr));
    let v: serde_json::Value = serde_json::from_slice(&index.stdout).unwrap();
    assert_eq!(v["schema"], "fgraph.envelope.v1");
    assert_eq!(v["command"], "index");
    assert_eq!(v["snapshot"]["status"], "FRESH");
    let impact = std::process::Command::new(exe)
        .args([
            "impact",
            "--root",
            f.root.to_str().unwrap(),
            "--data",
            f.data.to_str().unwrap(),
            "--target",
            "billing::charge_mod::charge",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(impact.status.success(), "stderr={}", String::from_utf8_lossy(&impact.stderr));
    let v: serde_json::Value = serde_json::from_slice(&impact.stdout).unwrap();
    assert_eq!(v["schema"], "fgraph.envelope.v1");
    assert_eq!(v["command"], "impact");
    assert!(v["consumers"].as_array().unwrap().len() > 0);
}

#[test]
fn policy_denial_happens_before_reads() {
    let f = fixture();
    let policy_path = f._root.path().join("policy.json");
    fs::write(
        &policy_path,
        r#"{"schema":"fgraph.policy.v1","allowed_roots":["C:\\definitely-not-this-root"],"deny_globs":[]}"#,
    )
    .unwrap();
    let (env, code) = service::execute(&CliOptions {
        policy: Some(policy_path),
        ..options(&f, "impact", Some("charge"))
    });
    assert_eq!(code, 2);
    assert_eq!(env.status, "error");
    assert_eq!(env.error.as_ref().unwrap().code, "DENIED");
    assert!(env.coverage.files_scanned == 0);
}

#[cfg(windows)]
#[test]
fn reparse_point_inside_root_is_not_followed() {
    let f = fixture();
    let outside = tempfile::tempdir().unwrap();
    fs::write(
        outside.path().join("outside.rs"),
        "pub fn charge() -> u64 { 1 }\n",
    )
    .unwrap();
    let link = f.root.join("linked-outside");
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(outside.path())
        .status()
        .expect("run mklink");
    if !status.success() {
        eprintln!("mklink /J unavailable; reparse test skipped");
        return;
    }
    build_fixture(&f);
    let latest = index::open_latest(&f.data).unwrap();
    assert!(latest
        .data
        .manifest
        .files
        .iter()
        .all(|x| !x.rel.starts_with("linked-outside/")));
    assert!(latest.data.coverage.skipped_symlinks >= 1);
}

#[test]
fn public_reexport_path_resolves_to_the_underlying_symbol() {
    let f = fixture();
    build_fixture(&f);
    let (env, code) = service::execute(&options(&f, "impact", Some("billing::charge_now")));
    assert_eq!(code, 0, "{:?}", env.error);
    let target = env.target.as_ref().expect("target");
    assert_eq!(target.kind, "symbol", "{target:?}");
    assert!(
        target.symbol.as_deref().unwrap_or("").ends_with("charge"),
        "{target:?}"
    );
    assert!(has_consumer(&env, "app/src/main.rs", 1, "use") || env.consumers.iter().any(|e| e.kind == "reexport"));
    assert!(env.consumers.iter().any(|e| e.kind == "reexport"));
}

#[test]
fn same_stem_path_and_local_method_are_not_current_links() {
    let f = fixture();
    fs::write(
        f.root.join("docs/history.md"),
        "Old tree `fc-hire/place/dsh/host` and `dev/other/billing/src/lib.rs` are not this tree.\nSee `billing/src/lib.rs`.\n",
    )
    .unwrap();
    fs::write(
        f.root.join("billing/RESULT.md"),
        "Historical probe: `cargo test --historic-only`\n",
    )
    .unwrap();
    fs::write(
        f.root.join("app/src/not_slint.rs"),
        "struct Card;\nimpl Card {\n    fn set_draft(&mut self) {}\n}\nfn poke(card: &mut Card) { card.set_draft(); }\n",
    )
    .unwrap();
    build_fixture(&f);
    let (billing, code) = service::execute(&options(&f, "impact", Some("billing/src/lib.rs")));
    assert_eq!(code, 0, "{:?}", billing.error);
    assert!(
        !billing.consumers.iter().any(|e| e.basis.contains("fc-hire") || e.basis.contains("dev/other")),
        "{:?}",
        billing.consumers.iter().map(|e| e.basis.clone()).collect::<Vec<_>>()
    );
    assert!(billing.consumers.iter().any(|e| {
        e.kind == "doc_mention" && e.from.path == "docs/history.md" && e.basis.contains("billing/src/lib.rs")
    }));
    assert!(!billing.checks.iter().any(|c| c.command.contains("historic-only")));
    assert!(billing.checks.iter().any(|c| c.command.contains("cargo test -p report")));
    for check in &billing.checks {
        assert_eq!(check.status, "suggested");
        assert!(check.not_run);
    }
    let (slint, code) = service::execute(&options(&f, "impact", Some("ui/app.slint")));
    assert_eq!(code, 0, "{:?}", slint.error);
    assert!(slint.consumers.iter().any(|e| {
        e.kind == "slint_binding" && e.from.path == "app/src/slint_use.rs" && e.status == "conditional"
    }));
    assert!(!slint.consumers.iter().any(|e| e.from.path == "app/src/not_slint.rs"));
}

#[test]
fn foreign_root_projection_is_not_served() {
    let a = fixture();
    let b = fixture();
    fs::write(
        a.root.join("app/src/marker.rs"),
        "pub fn unique_marker_zz() {}\n",
    )
    .unwrap();
    build_fixture(&a);
    let (impact, code) = service::execute(&CliOptions {
        root: b.root.clone(),
        data: a.data.clone(),
        target: Some("unique_marker_zz".to_string()),
        ..options(&b, "impact", None)
    });
    assert_eq!(code, 0, "{:?}", impact.error);
    assert_eq!(impact.status, "no_index");
    assert_eq!(impact.error.as_ref().unwrap().code, "ROOT_MISMATCH");
    assert!(impact.snapshot.is_none());
    assert!(impact.consumers.is_empty());
    assert!(impact.contracts.is_empty());
    let fallback = impact.fallback.as_ref().unwrap();
    assert!(!fallback.trustworthy);
    assert!(!fallback.hits.iter().any(|h| h.path.contains("marker")));
    let rendered = serde_json::to_string(&impact).unwrap().to_lowercase();
    assert!(!rendered.contains(&a.root.to_string_lossy().to_lowercase()));
    let (status, code) = service::execute(&CliOptions {
        root: b.root.clone(),
        data: a.data.clone(),
        ..options(&b, "status", None)
    });
    assert_eq!(code, 0, "{:?}", status.error);
    assert_eq!(status.error.as_ref().unwrap().code, "ROOT_MISMATCH");
    assert!(status.snapshot.is_none());
    let status_text = serde_json::to_string(&status).unwrap().to_lowercase();
    assert!(!status_text.contains("unique_marker_zz"));
    assert!(!status_text.contains(&a.root.to_string_lossy().to_lowercase()));
}
