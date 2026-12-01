//! Contract tests for the d5 release utility.
//!
//! These use synthetic homes and stores only. The pinned release and real old
//! binary cases are explicit integration tests in `pinned.rs`.

use fractal_execution::journal::Journal;
use fractal_execution::model::AppState;
use fractal_execution::store;
use fractal_mem::{load_memory, Memory, ProjectRef, RememberRequest};
use fractal_release::hash::{sha256_bytes, sha256_file};
use fractal_release::home::{backup_home, restore_home};
use fractal_release::manifest::verify_manifest;
use fractal_release::reader::reader_check;
use fractal_release::restore::{copy_authority_pair, run_restore_case};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::tempdir;

fn write_manifest(
    dir: &Path,
    exe_name: &str,
    exe_bytes: &[u8],
    source: &str,
    profile: Option<&Path>,
) -> PathBuf {
    let exe = dir.join(exe_name);
    fs::write(&exe, exe_bytes).unwrap();
    let value = json!({
        "schema": "fractal-release/1",
        "source": source,
        "runtime_source": source,
        "profile": profile.map(|p| p.display().to_string()),
        "artifacts": [{
            "path": exe.display().to_string(),
            "sha256": sha256_bytes(exe_bytes),
            "bytes": exe_bytes.len()
        }]
    });
    let path = dir.join("release.json");
    fs::write(&path, serde_json::to_vec_pretty(&value).unwrap()).unwrap();
    path
}

#[test]
fn manifest_verifies_bytes_and_refuses_tamper_or_wrong_profile() {
    let dir = tempdir().unwrap();
    let profile = dir.path().join("profile");
    fs::create_dir(&profile).unwrap();
    let path = write_manifest(dir.path(), "fractal.exe", b"release-binary", &"a".repeat(40), Some(&profile));
    let report = verify_manifest(&path).unwrap();
    assert!(report.ok);
    assert!(report.host_binary.to_ascii_lowercase().ends_with("fractal.exe"));
    assert_eq!(report.artifacts.len(), 1);
    assert_eq!(report.artifacts[0].role, "host_cli");

    // Same byte count, different content: the declared hash must be checked.
    fs::write(dir.path().join("fractal.exe"), b"release-BINARY").unwrap();
    let error = verify_manifest(&path).unwrap_err();
    assert_eq!(error.code, "artifact_hash_mismatch", "{error}");

    let bad_source = write_manifest(dir.path(), "fractal.exe", b"release-binary", "not-a-commit", Some(&profile));
    let error = verify_manifest(&bad_source).unwrap_err();
    assert_eq!(error.code, "invalid_source", "{error}");

    let missing_profile = dir.path().join("missing-profile");
    let missing = write_manifest(dir.path(), "fractal.exe", b"release-binary", &"a".repeat(40), Some(&missing_profile));
    let error = verify_manifest(&missing).unwrap_err();
    assert_eq!(error.code, "profile_missing", "{error}");
}

#[test]
fn old_declared_reader_cannot_read_current_v4_state_and_bytes_do_not_change() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let mut state = AppState::fresh();
    state.host_epoch_last = 1;
    state.clean_shutdown = true;
    store::save(&home, &state).unwrap();
    let state_path = home.join("state").join("state.json");
    let before = fs::read(&state_path).unwrap();

    let report = reader_check(&home, 3, None, None, None).unwrap();
    assert_eq!(report.actual_state_version, Some(4));
    assert_eq!(report.state_class, "current");
    assert!(!report.compatible);
    assert_eq!(report.refusal.as_deref(), Some("old_reader_refuses_current_state"));
    assert!(report.bytes_unchanged);
    assert!(!report.lock_created);
    assert_eq!(fs::read(&state_path).unwrap(), before);

    let current = reader_check(&home, 4, None, None, None).unwrap();
    assert!(current.compatible, "{current:?}");
}

#[test]
fn future_state_is_refused_before_any_write_or_lock() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    fs::create_dir_all(home.join("state")).unwrap();
    let state_path = home.join("state").join("state.json");
    let original = br#"{"version":5,"unknown":"preserve"}"#;
    fs::write(&state_path, original).unwrap();

    let report = reader_check(&home, 4, None, None, None).unwrap();
    assert_eq!(report.actual_state_version, Some(5));
    assert_eq!(report.state_class, "future:5");
    assert!(!report.compatible);
    assert!(report.refusal.as_deref().unwrap().contains("future_state_5"));
    assert!(report.bytes_unchanged);
    assert!(!report.lock_created);
    assert_eq!(fs::read(&state_path).unwrap(), original);
}

fn request(project: &ProjectRef, text: &str, event: &str, evidence: &str) -> RememberRequest {
    RememberRequest {
        project: project.clone(),
        text: text.into(),
        evidence: evidence.into(),
        source_event_id: event.into(),
        ..Default::default()
    }
}

#[test]
fn restore_replays_the_current_withdrawal_and_keeps_an_independent_alternative() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("store.db");
    let mut memory = Memory::open(&db).unwrap();
    let project = ProjectRef::for_path(dir.path().join("project"));
    let root = memory
        .remember(&request(&project, "Root operation observation", "root", "user_asserted"))
        .unwrap();
    let dependent = memory
        .remember_derived(&root.id, &request(&project, "Dependent operation note", "dependent", "inferred"))
        .unwrap();
    let independent = memory
        .remember_independent(&request(&project, "Independent confirmed observation", "independent", "user_asserted"))
        .unwrap();

    let snapshot = dir.path().join("snapshot.db");
    memory.snapshot(&snapshot).unwrap();
    memory
        .retract(&root.id, root.revision, "current withdrawal")
        .unwrap();

    let target = dir.path().join("restored").join("store.db");
    let report = match run_restore_case(&db, &snapshot, &target, &[root.id.clone()]) {
        Ok(report) => report,
        Err(error)
            if error.code == "authority_open_failed"
                && (error.detail.contains("os error 5")
                    || error.detail.contains("Access is denied")) =>
        {
            // DSH's confined sandbox denies SetNamedSecurityInfoW, so the
            // product preflight's private-copy ACL step cannot run here. The
            // exact same command is preserved for the coordinator's native run.
            eprintln!(
                "NOT RUN: live restore hit the sandbox ACL boundary: {error}; target_published={}",
                target.exists()
            );
            return;
        }
        Err(error) => panic!("restore failed outside the ACL boundary: {error}"),
    };
    assert!(report.ok);
    assert_eq!(report.schema_version, 4);
    assert!(report.knowledge_controls_replayed >= 1, "{report:?}");
    assert!(report.knowledge_dependents_stale >= 1, "{report:?}");
    assert_eq!(report.expected[0].restored_status, "retracted");

    let restored = Memory::open(&target).unwrap();
    assert_eq!(load_memory(restored.connection(), &root.id).unwrap().status, "retracted");
    assert_eq!(load_memory(restored.connection(), &dependent.id).unwrap().status, "stale");
    assert_eq!(load_memory(restored.connection(), &independent.id).unwrap().status, "active");
    let eligible = restored.eligible(&project.key, false).unwrap();
    assert!(eligible.iter().any(|row| row.id == independent.id));
    assert!(!eligible.iter().any(|row| row.id == root.id));

    // The same target is never overwritten.
    let error = run_restore_case(&db, &snapshot, &target, &[root.id.clone()]).unwrap_err();
    assert_eq!(error.code, "restore_target_exists", "{error}");
}

#[test]
fn stale_withdrawal_authority_is_refused_before_publishing_a_target() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("store.db");
    let mut memory = Memory::open(&db).unwrap();
    let project = ProjectRef::for_path(dir.path().join("project"));
    let root = memory
        .remember(&request(&project, "Root before withdrawal", "root", "user_asserted"))
        .unwrap();
    let snapshot = dir.path().join("snapshot.db");
    memory.snapshot(&snapshot).unwrap();
    memory.checkpoint().unwrap();
    let stale_dir = dir.path().join("stale-authority");
    let (stale_db, _stale_guard) = copy_authority_pair(&db, &stale_dir).unwrap();

    // The live authority withdraws after the stale copy was taken.
    memory
        .retract(&root.id, root.revision, "current withdrawal")
        .unwrap();

    let target = dir.path().join("restored").join("store.db");
    let error = run_restore_case(&stale_db, &snapshot, &target, &[root.id.clone()]).unwrap_err();
    assert_eq!(error.code, "stale_withdrawal_authority", "{error}");
    assert!(!target.exists(), "a refused preflight published a restore target");
}

fn state_only_home(dir: &Path) -> std::path::PathBuf {
    let home = dir.join("home");
    fs::create_dir_all(&home).unwrap();
    let _journal = Journal::open(&home, false).unwrap();
    // Confirmed native owner bytes; packaging only carries them.
    fs::write(
        home.join("owner.json"),
        serde_json::to_vec_pretty(&json!({
            "schema": "fractal.workbench.owner.v1",
            "owner_id": "11111111-2222-4333-8444-555555555555",
            "created_at_ms": 1_764_000_000_000u64,
            "origin": {"kind": "new"}
        }))
        .unwrap(),
    )
    .unwrap();
    let mut state = AppState::fresh();
    state.host_epoch_last = 1;
    state.clean_shutdown = true;
    store::save(&home, &state).unwrap();
    home
}

#[test]
fn home_backup_and_restore_publishes_one_complete_new_home() {
    let dir = tempdir().unwrap();
    let source = state_only_home(dir.path());
    let backup = dir.path().join("backup");
    let snapshot = backup_home(&source, &backup).unwrap();
    assert!(snapshot.ok);
    assert!(!snapshot.control_present);
    assert!(snapshot.journal_present);
    assert!(!snapshot.mem_present);
    assert!(snapshot.files.iter().any(|f| f.rel == "state/state.json"));
    assert!(snapshot.files.iter().any(|f| f.rel == "command-journal-v1.jsonl"));

    let target = dir.path().join("target-home");
    let report = restore_home(&backup, &source, &target, &[]).unwrap();
    assert!(report.ok);
    assert!(report.published);
    assert!(report.mem_restore.is_none());
    assert_eq!(
        report.state_sha256,
        sha256_file(&source.join("state").join("state.json")).unwrap()
    );
    assert_eq!(
        sha256_file(&target.join("state").join("state.json")).unwrap(),
        report.state_sha256
    );
    assert!(matches!(store::classify(&target), store::StateClass::Current));
    assert!(target.join("command-journal-v1.jsonl").is_file());
    let staging = fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .any(|e| e.file_name().to_string_lossy().starts_with(".fractal-restore-"));
    assert!(!staging, "a staging directory survived publication");
}

#[test]
fn home_restore_refuses_an_existing_target_or_a_tampered_backup() {
    let dir = tempdir().unwrap();
    let source = state_only_home(dir.path());
    let backup = dir.path().join("backup");
    backup_home(&source, &backup).unwrap();

    let existing = dir.path().join("existing");
    fs::create_dir_all(&existing).unwrap();
    let error = restore_home(&backup, &source, &existing, &[]).unwrap_err();
    assert_eq!(error.code, "restore_target_exists", "{error}");

    fs::write(backup.join("state").join("state.json"), b"tampered").unwrap();
    let target = dir.path().join("target-home");
    let error = restore_home(&backup, &source, &target, &[]).unwrap_err();
    assert_eq!(error.code, "backup_hash_mismatch", "{error}");
    assert!(!target.exists(), "a tampered backup published a home");
}

#[test]
fn home_restore_requires_a_memory_store_for_declared_withdrawals() {
    let dir = tempdir().unwrap();
    let source = state_only_home(dir.path());
    let backup = dir.path().join("backup");
    backup_home(&source, &backup).unwrap();
    let target = dir.path().join("target-home");
    let error = restore_home(&backup, &source, &target, &["m-missing".into()]).unwrap_err();
    assert_eq!(error.code, "no_mem_store_for_withdrawals", "{error}");
    assert!(!target.exists());
}

#[test]
fn home_backup_refuses_a_live_or_journal_less_home() {
    let dir = tempdir().unwrap();
    let live = state_only_home(&dir.path().join("live"));
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let _lease = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(live.join("window.instance.lock"))
            .unwrap();
        let backup = dir.path().join("live-backup");
        let error = backup_home(&live, &backup).unwrap_err();
        assert_eq!(error.code, "source_live_or_unreadable", "{error}");
    }
    #[cfg(not(windows))]
    {
        let _ = &live;
    }

    let bare = dir.path().join("bare");
    fs::create_dir_all(&bare).unwrap();
    let mut state = AppState::fresh();
    state.host_epoch_last = 1;
    state.clean_shutdown = true;
    store::save(&bare, &state).unwrap();
    let error = backup_home(&bare, &dir.path().join("bare-backup")).unwrap_err();
    assert_eq!(error.code, "source_journal", "{error}");
}

#[test]
fn undeclared_current_withdrawal_is_refused_before_target() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("store.db");
    let mut memory = Memory::open(&db).unwrap();
    let project = ProjectRef::for_path(dir.path().join("project"));
    let root = memory
        .remember(&request(&project, "Root before withdrawal", "root", "user_asserted"))
        .unwrap();
    let snapshot = dir.path().join("snapshot.db");
    memory.snapshot(&snapshot).unwrap();
    memory
        .retract(&root.id, root.revision, "current withdrawal")
        .unwrap();

    let target = dir.path().join("restored").join("store.db");
    let error = run_restore_case(&db, &snapshot, &target, &[]).unwrap_err();
    assert_eq!(error.code, "unverified_withdrawals", "{error}");
    assert!(!target.exists());
}

#[test]
fn unknown_snapshot_schema_is_refused_without_publishing() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("store.db");
    let mut memory = Memory::open(&db).unwrap();
    let project = ProjectRef::for_path(dir.path().join("project"));
    let root = memory
        .remember(&request(&project, "Root note", "root", "user_asserted"))
        .unwrap();
    let snapshot = dir.path().join("snapshot.db");
    memory.snapshot(&snapshot).unwrap();

    let future = dir.path().join("future-snapshot.db");
    fs::copy(&snapshot, &future).unwrap();
    let conn = rusqlite::Connection::open(&future).unwrap();
    conn.pragma_update(None, "user_version", 99).unwrap();
    drop(conn);

    let target = dir.path().join("restored").join("store.db");
    let error = run_restore_case(&db, &future, &target, &[]).unwrap_err();
    assert!(
        matches!(
            error.code.as_str(),
            "incompatible_snapshot_schema" | "incompatible_mem_store" | "future_mem_schema"
        ),
        "{error}"
    );
    assert!(!target.exists(), "an incompatible snapshot published a target");
    let _ = root;
}

#[test]
fn runtime_resource_bytes_are_checked_and_never_fill_host_or_window_roles() {
    let dir = tempdir().unwrap();
    let resources = dir.path().join("resources");
    fs::create_dir_all(&resources).unwrap();
    let exe_bytes = b"release-binary";
    let resource_bytes = b"resource-bytes-1";
    fs::write(dir.path().join("fractal.exe"), exe_bytes).unwrap();
    fs::write(resources.join("GLOBAL-INSTRUCTIONS-v1.md"), resource_bytes).unwrap();
    let manifest = json!({
        "schema": "fractal-release/1",
        "source": "a".repeat(40),
        "artifacts": [{
            "path": "fractal.exe",
            "sha256": sha256_bytes(exe_bytes),
            "bytes": exe_bytes.len()
        }],
        "runtime_resources": [{
            "path": "resources/GLOBAL-INSTRUCTIONS-v1.md",
            "git_path": "execution/resources/GLOBAL-INSTRUCTIONS-v1.md",
            "sha256": sha256_bytes(resource_bytes),
            "bytes": resource_bytes.len()
        }]
    });
    let path = dir.path().join("release.json");
    fs::write(&path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();

    let report = verify_manifest(&path).unwrap();
    assert_eq!(report.artifacts.len(), 1);
    assert_eq!(report.runtime_resources.len(), 1);
    assert_eq!(report.runtime_resources[0].role, "runtime_resource");
    assert!(report.host_binary.to_ascii_lowercase().ends_with("fractal.exe"));

    // Same byte count, different content: a resource gets the artifact byte check.
    let tampered = b"resource-BYTES-1";
    assert_eq!(tampered.len(), resource_bytes.len());
    fs::write(resources.join("GLOBAL-INSTRUCTIONS-v1.md"), tampered).unwrap();
    let error = verify_manifest(&path).unwrap_err();
    assert_eq!(error.code, "resource_hash_mismatch", "{error}");

    // A resource named like the host still cannot satisfy the host role.
    fs::write(resources.join("fractal.exe"), exe_bytes).unwrap();
    fs::write(dir.path().join("fractal-window.exe"), exe_bytes).unwrap();
    let resource_only = dir.path().join("resource-only.json");
    let value = json!({
        "schema": "fractal-release/1",
        "source": "a".repeat(40),
        "artifacts": [{
            "path": "fractal-window.exe",
            "sha256": sha256_bytes(exe_bytes),
            "bytes": exe_bytes.len()
        }],
        "runtime_resources": [{
            "path": "resources/fractal.exe",
            "sha256": sha256_bytes(exe_bytes),
            "bytes": exe_bytes.len()
        }]
    });
    fs::write(&resource_only, serde_json::to_vec_pretty(&value).unwrap()).unwrap();
    let error = verify_manifest(&resource_only).unwrap_err();
    assert_eq!(error.code, "host_binary_missing", "{error}");
}
