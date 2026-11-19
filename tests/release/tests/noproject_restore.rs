//! Whole-home recovery for no-project conversations.
//!
//! Every case uses a synthetic home: no live profile, no GUI, no real user
//! data. The accepted layout is `<home>/noproject/<session_id>`; the one old
//! home-adjacent directory is migrated only when its SHA-256 key names this
//! same home.

use fractal_execution::bounded;
use fractal_execution::journal::Journal;
use fractal_execution::model::{AppState, Session, StoredAttachment};
use fractal_execution::store::{self, StateClass};
use fractal_mem::{load_memory, Memory, ProjectRef, RememberRequest};
use fractal_release::hash::{sha256_bytes, sha256_file};
use fractal_release::home::{backup_home, restore_home};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::tempdir;

fn base_home(root: &Path, name: &str) -> (PathBuf, AppState) {
    let home = root.join(name);
    fs::create_dir_all(&home).unwrap();
    let _journal = Journal::open(&home, false).unwrap();
    write_owner(&home);
    let mut state = AppState::fresh();
    state.host_epoch_last = 1;
    state.clean_shutdown = true;
    (home, state)
}

/// The native host is the production writer of this file; the synthetic fixture
/// only provides the confirmed bytes a modern home would carry.
fn write_owner(home: &Path) {
    let bytes = serde_json::to_vec_pretty(&json!({
        "schema": "fractal.workbench.owner.v1",
        "owner_id": "11111111-2222-4333-8444-555555555555",
        "created_at_ms": 1_764_000_000_000u64,
        "origin": {"kind": "new"}
    }))
    .unwrap();
    fs::write(home.join("owner.json"), bytes).unwrap();
}

const ATTACHMENT: &[u8] = b"attachment bytes for the conversation";

fn add_conversation(
    home: &Path,
    state: &mut AppState,
    id: &str,
    draft: &str,
    files: &[(&str, &[u8])],
) {
    let mut session = Session::new("codex", "no-project conversation");
    session.id = id.into();
    session.draft = draft.into();
    session.draft_revision = 3;
    let dir = bounded::owned_scratch(home, id).unwrap();
    fs::create_dir_all(&dir).unwrap();
    for (name, bytes) in files {
        fs::write(dir.join(name), bytes).unwrap();
    }
    let attachment_dir = home.join("attachments").join(id);
    fs::create_dir_all(&attachment_dir).unwrap();
    let staged = attachment_dir.join("att-1-1.txt");
    fs::write(&staged, ATTACHMENT).unwrap();
    session.attachments.push(StoredAttachment {
        id: "att-1".into(),
        revision: 1,
        sha256: sha256_bytes(ATTACHMENT),
        name: "brief.txt".into(),
        mime: "text/plain".into(),
        size_bytes: ATTACHMENT.len() as u64,
        origin: "explicit_user_file".into(),
        source_path: home.join("selected-brief.txt").display().to_string(),
        staged_rel: format!("attachments/{id}/att-1-1.txt"),
    });
    session.scratch_path = dir.display().to_string();
    state.unbound_sessions.push(session);
    if state.active_session.is_none() {
        state.active_session = Some(id.into());
    }
}

fn state_json(home: &Path) -> Value {
    serde_json::from_slice(&fs::read(home.join("state").join("state.json")).unwrap()).unwrap()
}

fn session<'a>(state: &'a Value, id: &str) -> &'a Value {
    state["unbound_sessions"]
        .as_array()
        .expect("unbound sessions")
        .iter()
        .find(|session| session["id"] == id)
        .expect("session id")
}

fn rewrite_state_json(home: &Path, value: &Value) {
    let path = home.join("state").join("state.json");
    fs::write(&path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
}

/// Make an existing current home look like one written by the old binary: the
/// stored path is the verified legacy sibling and the directory sits there.
fn convert_to_legacy(home: &Path, id: &str) {
    let legacy = bounded::legacy_scratch(home, id).unwrap();
    let inside = bounded::owned_scratch(home, id).unwrap();
    fs::create_dir_all(&legacy).unwrap();
    if inside.is_dir() {
        for entry in fs::read_dir(&inside).unwrap() {
            let entry = entry.unwrap();
            fs::rename(entry.path(), legacy.join(entry.file_name())).unwrap();
        }
        fs::remove_dir(&inside).unwrap();
    }
    let mut value = state_json(home);
    for session in value["unbound_sessions"].as_array_mut().unwrap() {
        if session["id"] == id {
            session["scratch_path"] = json!(legacy.display().to_string());
        }
    }
    rewrite_state_json(home, &value);
}

#[test]
fn two_conversations_with_the_same_filename_restore_with_ids_drafts_attachments_and_exact_hashes() {
    let dir = tempdir().unwrap();
    let (home, mut state) = base_home(dir.path(), "home");
    add_conversation(&home, &mut state, "session-alpha", "draft alpha", &[("notes.txt", b"alpha bytes")]);
    add_conversation(&home, &mut state, "session-beta", "draft beta", &[("notes.txt", b"beta bytes")]);
    store::save(&home, &state).unwrap();
    let journal_before = fs::read(home.join("command-journal-v1.jsonl")).unwrap();

    let backup = dir.path().join("backup");
    let snapshot = backup_home(&home, &backup).unwrap();
    assert!(snapshot.ok);
    assert_eq!(snapshot.scratch.len(), 2, "{snapshot:?}");
    assert_eq!(snapshot.scratch.iter().find(|s| s.session_id == "session-alpha").unwrap().source, "workbench");
    assert_eq!(fs::read(backup.join("noproject/session-alpha/notes.txt")).unwrap(), b"alpha bytes");
    assert_eq!(fs::read(backup.join("noproject/session-beta/notes.txt")).unwrap(), b"beta bytes");

    // Restore into a different directory, exactly what a moved Workbench does.
    let target = dir.path().join("restored-home");
    let report = restore_home(&backup, &home, &target, &[]).unwrap();
    assert!(report.published);
    assert_eq!(report.scratch.len(), 2);
    assert_eq!(fs::read(target.join("noproject/session-alpha/notes.txt")).unwrap(), b"alpha bytes");
    assert_eq!(fs::read(target.join("noproject/session-beta/notes.txt")).unwrap(), b"beta bytes");

    let restored = state_json(&target);
    let alpha = session(&restored, "session-alpha");
    let beta = session(&restored, "session-beta");
    assert_eq!(alpha["draft"], "draft alpha");
    assert_eq!(beta["draft"], "draft beta");
    assert_eq!(
        bounded::normal_text(std::path::Path::new(alpha["scratch_path"].as_str().unwrap())),
        bounded::normal_text(&bounded::owned_scratch(&target, "session-alpha").unwrap())
    );
    assert_eq!(
        bounded::normal_text(std::path::Path::new(beta["scratch_path"].as_str().unwrap())),
        bounded::normal_text(&bounded::owned_scratch(&target, "session-beta").unwrap())
    );

    // Attachments, journal and every listed byte keep their exact SHA-256.
    assert_eq!(sha256_file(&target.join("attachments/session-alpha/att-1-1.txt")).unwrap(), sha256_bytes(ATTACHMENT));
    assert_eq!(fs::read(target.join("command-journal-v1.jsonl")).unwrap(), journal_before);
    for file in &report.files {
        assert_eq!(sha256_file(&target.join(&file.rel)).unwrap(), file.sha256, "{}", file.rel);
        assert_eq!(fs::metadata(target.join(&file.rel)).unwrap().len(), file.bytes);
    }
    assert_eq!(report.state_sha256, sha256_file(&target.join("state").join("state.json")).unwrap());
    assert!(matches!(store::classify(&target), StateClass::Current));
}

#[test]
fn legacy_sibling_directory_is_carried_into_the_backup_and_rebound_to_the_new_home() {
    let dir = tempdir().unwrap();
    let (home, mut state) = base_home(dir.path(), "home");
    add_conversation(&home, &mut state, "session-legacy", "old draft", &[("report.md", b"legacy body")]);
    store::save(&home, &state).unwrap();
    convert_to_legacy(&home, "session-legacy");
    let legacy = bounded::legacy_scratch(&home, "session-legacy").unwrap();
    assert!(legacy.is_dir());
    assert!(!bounded::owned_scratch(&home, "session-legacy").unwrap().exists());

    let backup = dir.path().join("backup");
    let snapshot = backup_home(&home, &backup).unwrap();
    assert_eq!(snapshot.scratch[0].source, "legacy");
    assert_eq!(fs::read(backup.join("noproject/session-legacy/report.md")).unwrap(), b"legacy body");
    // Backup only reads the old source directory; it is never moved or deleted.
    assert_eq!(fs::read(legacy.join("report.md")).unwrap(), b"legacy body");
    assert!(!bounded::owned_scratch(&home, "session-legacy").unwrap().exists());

    let target = dir.path().join("moved-home");
    let report = restore_home(&backup, &home, &target, &[]).unwrap();
    assert!(report.published);
    assert_eq!(fs::read(target.join("noproject/session-legacy/report.md")).unwrap(), b"legacy body");
    let restored = state_json(&target);
    assert_eq!(session(&restored, "session-legacy")["draft"], "old draft");
}

#[test]
fn runtime_accepts_only_the_legacy_directory_of_its_own_home() {
    let dir = tempdir().unwrap();
    let (home, mut state) = base_home(dir.path(), "home");
    add_conversation(&home, &mut state, "session-live", "draft", &[("notes.txt", b"live bytes")]);
    store::save(&home, &state).unwrap();
    convert_to_legacy(&home, "session-live");
    let legacy = bounded::legacy_scratch(&home, "session-live").unwrap();
    let resolved = bounded::scratch_matches(&home, "session-live", &legacy.display().to_string()).unwrap();
    assert_eq!(bounded::normal_text(&resolved), bounded::normal_text(&legacy));
    assert_eq!(fs::read(resolved.join("notes.txt")).unwrap(), b"live bytes");

    // A different home's legacy directory has a different key and is refused.
    let (other, mut other_state) = base_home(dir.path(), "other-home");
    add_conversation(&other, &mut other_state, "session-live", "other", &[("secret.txt", b"not mine")]);
    store::save(&other, &other_state).unwrap();
    convert_to_legacy(&other, "session-live");
    let foreign = bounded::legacy_scratch(&other, "session-live").unwrap();
    let error = bounded::scratch_matches(&home, "session-live", &foreign.display().to_string()).unwrap_err();
    assert!(error.contains("home-owned"), "{error}");
    assert_eq!(fs::read(foreign.join("secret.txt")).unwrap(), b"not mine");
}

#[test]
fn a_foreign_scratch_binding_is_refused_before_any_archive_is_written() {
    let dir = tempdir().unwrap();
    let (home, mut state) = base_home(dir.path(), "home");
    add_conversation(&home, &mut state, "session-foreign", "draft", &[("notes.txt", b"mine")]);
    store::save(&home, &state).unwrap();
    let (other, mut other_state) = base_home(dir.path(), "other-home");
    add_conversation(&other, &mut other_state, "session-foreign", "other", &[("notes.txt", b"theirs")]);
    store::save(&other, &other_state).unwrap();

    let mut value = state_json(&home);
    let foreign = bounded::owned_scratch(&other, "session-foreign").unwrap();
    for session in value["unbound_sessions"].as_array_mut().unwrap() {
        session["scratch_path"] = json!(foreign.display().to_string());
    }
    rewrite_state_json(&home, &value);

    let backup = dir.path().join("backup");
    let error = backup_home(&home, &backup).unwrap_err();
    assert_eq!(error.code, "foreign_scratch_binding", "{error}");
    assert!(error.detail.contains("session-foreign"), "{error}");
    // The source bytes stay exactly as they were.
    assert_eq!(fs::read(home.join("noproject/session-foreign/notes.txt")).unwrap(), b"mine");
    assert_eq!(fs::read(foreign.join("notes.txt")).unwrap(), b"theirs");
}

#[test]
fn an_archived_home_missing_a_listed_file_reports_the_exact_result_and_keeps_sources() {
    let dir = tempdir().unwrap();
    let (home, mut state) = base_home(dir.path(), "home");
    add_conversation(&home, &mut state, "session-a", "draft", &[("notes.txt", b"source bytes")]);
    store::save(&home, &state).unwrap();
    let backup = dir.path().join("backup");
    backup_home(&home, &backup).unwrap();

    fs::remove_file(backup.join("noproject/session-a/notes.txt")).unwrap();
    let target = dir.path().join("restored");
    let error = restore_home(&backup, &home, &target, &[]).unwrap_err();
    assert_eq!(error.code, "backup_file_missing", "{error}");
    assert!(error.detail.contains("noproject/session-a/notes.txt"), "{error}");
    assert!(!target.exists(), "a partial archive published a home");
    assert_eq!(fs::read(home.join("noproject/session-a/notes.txt")).unwrap(), b"source bytes");

    // An older archive that never contained the conversation directory still
    // names the exact missing result when the stored state references it.
    fs::remove_dir_all(backup.join("noproject/session-a")).unwrap();
    let mut manifest: Value = serde_json::from_slice(&fs::read(backup.join("backup-manifest.json")).unwrap()).unwrap();
    manifest["files"] = Value::Array(
        manifest["files"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|file| !file["rel"].as_str().unwrap().starts_with("noproject/session-a/"))
            .cloned()
            .collect(),
    );
    fs::write(backup.join("backup-manifest.json"), serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
    let error = restore_home(&backup, &home, &target, &[]).unwrap_err();
    assert_eq!(error.code, "scratch_missing_in_backup", "{error}");
    assert!(error.detail.contains("noproject/session-a"), "{error}");
    assert!(!target.exists());
    assert_eq!(fs::read(home.join("noproject/session-a/notes.txt")).unwrap(), b"source bytes");
    // The staged copy is cleaned up; the requested target never appears.
    assert!(!fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|entry| entry.ok())
        .any(|entry| entry.file_name().to_string_lossy().starts_with(".fractal-restore-")));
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

fn acl_boundary(text: &str) -> bool {
    text.contains("os error 5")
        || text.contains("Access is denied")
        || text.contains("Отказано в доступе")
}

/// Open the memory store or fail loudly. A sandbox ACL denial is reported as an
/// environment failure, never hidden as a pass; any other error is reported as
/// a store failure. There is no early return and no unconditional ignore.
fn open_memory(path: &Path, stage: &str) -> Memory {
    match Memory::open(path) {
        Ok(memory) => memory,
        Err(error) if acl_boundary(&error.to_string()) => panic!(
            "ENVIRONMENT FAILURE at {stage}: the confined sandbox denies the memory preflight ACL step (SetNamedSecurityInfoW); this is not a product verdict: {error}"
        ),
        Err(error) => panic!("memory store failed to open at {stage}: {error}"),
    }
}

#[test]
fn whole_home_restore_replays_a_later_withdrawal_and_keeps_the_independent_rule() {
    let dir = tempdir().unwrap();
    let (home, mut state) = base_home(dir.path(), "home");
    add_conversation(&home, &mut state, "session-mem", "draft", &[("notes.txt", b"memory case")]);
    store::save(&home, &state).unwrap();
    let db = home.join("mem").join("store.db");
    fs::create_dir_all(home.join("mem")).unwrap();

    let (root_id, revision, dependent_id, independent_id);
    {
        let mut memory = open_memory(&db, "fixture creation");
        let project = ProjectRef::for_path(home.join("project"));
        let root = memory
            .remember(&request(&project, "Root observation", "root", "user_asserted"))
            .unwrap();
        let dependent = memory
            .remember_derived(&root.id, &request(&project, "Dependent note", "dependent", "inferred"))
            .unwrap();
        let independent = memory
            .remember_independent(&request(&project, "Independent confirmed", "independent", "user_asserted"))
            .unwrap();
        root_id = root.id;
        revision = root.revision;
        dependent_id = dependent.id;
        independent_id = independent.id;
        memory.checkpoint().unwrap();
    }

    let backup = dir.path().join("backup");
    backup_home(&home, &backup).unwrap();
    {
        // The withdrawal happens after the snapshot; restore must replay it.
        let mut memory = open_memory(&db, "post-backup withdrawal");
        memory.retract(&root_id, revision, "later owner withdrawal").unwrap();
        memory.checkpoint().unwrap();
    }

    let target = dir.path().join("restored-home");
    let report = match restore_home(&backup, &home, &target, &[root_id.clone()]) {
        Ok(report) => report,
        Err(error) if error.code == "authority_open_failed" && acl_boundary(&error.detail) => {
            assert!(!target.exists(), "a refused restore left a target behind");
            panic!(
                "ENVIRONMENT FAILURE at whole-home restore: the confined sandbox denies the memory preflight ACL step; this is not a product verdict: {error}"
            );
        }
        Err(error) => panic!("whole-home restore failed: {error}"),
    };
    assert!(report.published);
    assert!(report.mem_present);
    let restored = open_memory(&target.join("mem").join("store.db"), "restored store verification");
    assert_eq!(load_memory(restored.connection(), &root_id).unwrap().status, "retracted");
    assert_eq!(load_memory(restored.connection(), &dependent_id).unwrap().status, "stale");
    assert_eq!(load_memory(restored.connection(), &independent_id).unwrap().status, "active");
}

#[test]
fn archive_without_a_native_owner_is_migrated_by_the_ordinary_restore() {
    let dir = tempdir().unwrap();
    let (home, mut state) = base_home(dir.path(), "old-home");
    add_conversation(&home, &mut state, "session-old", "old draft", &[("notes.txt", b"old bytes")]);
    store::save(&home, &state).unwrap();
    fs::remove_file(home.join("owner.json")).unwrap();

    let backup = dir.path().join("old-backup");
    let snapshot = backup_home(&home, &backup).unwrap();
    assert_eq!(snapshot.provenance.state, "legacy");
    assert!(snapshot.provenance.trusted);
    let legacy_id = snapshot.provenance.legacy_owner_id.clone();
    assert_eq!(legacy_id, format!("local:{}", fractal_execution::ipc::home_key(&fs::canonicalize(&home).unwrap())));

    // Ordinary restore, no import flag: the historical identity is preserved.
    let target = dir.path().join("new-home");
    let report = restore_home(&backup, &home, &target, &[]).unwrap();
    assert!(report.published);
    assert!(report.provenance.written);
    let owner: Value = serde_json::from_slice(&fs::read(target.join("owner.json")).unwrap()).unwrap();
    assert_eq!(owner["owner_id"], legacy_id);
    assert_eq!(owner["origin"]["kind"], "restored_legacy");
    assert_eq!(owner["origin"]["source_owner_id"], legacy_id);
    assert_eq!(fs::read(home.join("noproject/session-old/notes.txt")).unwrap(), b"old bytes");
    assert!(!backup.join("owner.json").exists());
}

#[test]
fn scratch_shape_accepts_only_the_two_owned_layouts_for_this_id() {
    let current = r"\\?\C:\Users\x\home\noproject\session-live";
    let legacy = format!(
        r"\\?\C:\Users\x\fractal-noproject-scratch\{}\session-live",
        "a".repeat(64)
    );
    assert!(bounded::scratch_shape_ok("session-live", current));
    assert!(bounded::scratch_shape_ok("session-live", &legacy));
    assert!(!bounded::scratch_shape_ok("session-other", current));
    assert!(!bounded::scratch_shape_ok("session-live", &legacy.replace("aaaa", "zzzz")));
    assert!(!bounded::scratch_shape_ok("session-live", r"C:\Users\x\elsewhere\session-live"));
    assert!(!bounded::scratch_shape_ok("session-live", r"noproject\session-live"));
}
