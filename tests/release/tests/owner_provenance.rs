//! Workbench owner provenance fixtures (r12/r13).
//!
//! The native host is the only writer of `<home>/owner.json`
//! (`fractal.workbench.owner.v1`). Packaging must carry those exact bytes in a
//! backup and restore them unchanged for the same Workbench; it must never
//! invent an owner or adopt rows from a database.
//!
//! These fixtures are deliberately independent of the final refusal strings so
//! they can be compiled before the native contract file is frozen.

use fractal_execution::bounded;
use fractal_execution::journal::Journal;
use fractal_execution::model::{AppState, Session, StoredAttachment};
use fractal_execution::store;
use fractal_mem::{Memory, ProjectRef, RememberRequest};
use fractal_release::hash::{sha256_bytes, sha256_file};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::tempdir;

static MEMORY_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub const OWNER_SCHEMA: &str = "fractal.workbench.owner.v1";
pub const OWNER_A: &str = "11111111-2222-4333-8444-555555555555";
pub const OWNER_B: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
pub const OWNER_C: &str = "cccccccc-dddd-4eee-8fff-1234567890ab";
pub const BACKUP_ID: &str = "backup-44b26ac-fixture";
const ATTACHMENT: &[u8] = b"owner provenance attachment";

fn base_home(root: &Path, name: &str) -> (PathBuf, AppState) {
    let home = root.join(name);
    fs::create_dir_all(&home).unwrap();
    let _journal = Journal::open(&home, false).unwrap();
    let mut state = AppState::fresh();
    state.host_epoch_last = 1;
    state.clean_shutdown = true;
    (home, state)
}

fn add_conversation(home: &Path, state: &mut AppState, id: &str, draft: &str, bytes: &[u8]) {
    let mut session = Session::new("codex", "owner fixture conversation");
    session.id = id.into();
    session.draft = draft.into();
    session.draft_revision = 3;
    let dir = bounded::owned_scratch(home, id).unwrap();
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("notes.txt"), bytes).unwrap();
    let attachment_dir = home.join("attachments").join(id);
    fs::create_dir_all(&attachment_dir).unwrap();
    fs::write(attachment_dir.join("att-1-1.txt"), ATTACHMENT).unwrap();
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

/// Exact bytes a native host would write for a new Workbench owner.
fn new_owner_bytes(owner_id: &str) -> Vec<u8> {
    serde_json::to_vec_pretty(&json!({
        "schema": OWNER_SCHEMA,
        "owner_id": owner_id,
        "created_at_ms": 1_764_000_000_000u64,
        "origin": {"kind": "new"}
    }))
    .unwrap()
}

/// Exact bytes a native host would write for a restored Workbench owner.
fn restored_owner_bytes(owner_id: &str, source_owner_id: &str) -> Vec<u8> {
    serde_json::to_vec_pretty(&json!({
        "schema": OWNER_SCHEMA,
        "owner_id": owner_id,
        "created_at_ms": 1_764_000_000_000u64,
        "origin": {
            "kind": "restored",
            "source_owner_id": source_owner_id,
            "backup_id": BACKUP_ID
        }
    }))
    .unwrap()
}

fn write_owner(home: &Path, bytes: &[u8]) -> PathBuf {
    let path = home.join("owner.json");
    fs::write(&path, bytes).unwrap();
    path
}

fn read_owner(home: &Path) -> Vec<u8> {
    fs::read(home.join("owner.json")).unwrap()
}

#[test]
fn fixture_writes_a_valid_owner_record_and_a_current_home() {
    let dir = tempdir().unwrap();
    let (home, mut state) = base_home(dir.path(), "home");
    add_conversation(&home, &mut state, "session-a", "draft a", b"alpha bytes");
    store::save(&home, &state).unwrap();
    write_owner(&home, &new_owner_bytes(OWNER_A));

    let bytes = read_owner(&home);
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(value["schema"], OWNER_SCHEMA);
    assert_eq!(value["owner_id"], OWNER_A);
    assert_eq!(value["origin"]["kind"], "new");
    assert_eq!(sha256_bytes(&bytes).len(), 64);
    assert!(matches!(store::classify(&home), store::StateClass::Current));
}

#[test]
fn fixture_can_describe_a_restored_origin_without_rewriting_the_owner() {
    let dir = tempdir().unwrap();
    let (home, mut state) = base_home(dir.path(), "restored");
    add_conversation(&home, &mut state, "session-a", "draft a", b"alpha bytes");
    store::save(&home, &state).unwrap();
    let bytes = restored_owner_bytes(OWNER_A, OWNER_B);
    write_owner(&home, &bytes);

    let value: Value = serde_json::from_slice(&read_owner(&home)).unwrap();
    assert_eq!(value["owner_id"], OWNER_A);
    assert_eq!(value["origin"]["source_owner_id"], OWNER_B);
    assert_eq!(value["origin"]["backup_id"], BACKUP_ID);
    assert_eq!(read_owner(&home), bytes, "packaging must never rewrite owner.json bytes");
}

fn home_key_of(home: &Path) -> String {
    let canonical = std::fs::canonicalize(home).unwrap();
    fractal_execution::ipc::home_key(&canonical)
}

/// Rewrite one manifest-listed file and its recorded hash so `verify_backup`
/// passes; the provenance block is deliberately left untouched.
fn tamper_listed_file(backup: &Path, rel: &str, bytes: &[u8]) {
    fs::write(backup.join(rel), bytes).unwrap();
    let path = backup.join("backup-manifest.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for file in manifest["files"].as_array_mut().unwrap() {
        if file["rel"] == rel {
            file["bytes"] = json!(bytes.len() as u64);
            file["sha256"] = json!(sha256_bytes(bytes));
        }
    }
    fs::write(&path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
}

fn drop_listed_file(backup: &Path, rel: &str) {
    fs::remove_file(backup.join(rel)).unwrap();
    let path = backup.join("backup-manifest.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    manifest["files"] = Value::Array(
        manifest["files"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|file| file["rel"] != rel)
            .cloned()
            .collect(),
    );
    fs::write(&path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
}

fn drop_listed_prefix(backup: &Path, prefix: &str) {
    fs::remove_dir_all(backup.join(prefix)).unwrap();
    let path = backup.join("backup-manifest.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    manifest["files"] = Value::Array(
        manifest["files"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|file| !file["rel"].as_str().unwrap().starts_with(&format!("{prefix}/")))
            .cloned()
            .collect(),
    );
    fs::write(&path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
}

#[test]
fn backup_records_confirmed_provenance_and_restore_preserves_the_exact_owner() {
    let dir = tempdir().unwrap();
    let (home, mut state) = base_home(dir.path(), "home");
    add_conversation(&home, &mut state, "session-a", "draft a", b"alpha bytes");
    add_conversation(&home, &mut state, "session-b", "draft b", b"beta bytes");
    store::save(&home, &state).unwrap();
    let owner = new_owner_bytes(OWNER_A);
    write_owner(&home, &owner);

    let backup = dir.path().join("backup");
    let snapshot = fractal_release::home::backup_home(&home, &backup).unwrap();
    assert_eq!(snapshot.provenance.state, "confirmed");
    assert_eq!(snapshot.provenance.rel, "owner.json");
    assert_eq!(snapshot.provenance.owner_id, OWNER_A);
    assert_eq!(snapshot.provenance.schema, OWNER_SCHEMA);
    assert_eq!(snapshot.provenance.bytes, owner.len() as u64);
    assert_eq!(snapshot.provenance.sha256, sha256_bytes(&owner));
    assert_eq!(snapshot.provenance.source_home, home.display().to_string());
    assert_eq!(snapshot.provenance.source_home_key, home_key_of(&home));

    let target = dir.path().join("moved-home");
    let report = fractal_release::home::restore_home(&backup, &home, &target, &[]).unwrap();
    assert!(report.published);
    assert_eq!(report.provenance.owner_id, OWNER_A);
    assert_eq!(report.provenance.sha256, sha256_bytes(&owner));
    assert_eq!(read_owner(&target), owner, "restore rewrote owner.json bytes");
    assert_eq!(
        sha256_json(&read_owner(&target)),
        snapshot.provenance.sha256
    );
    // No independent owner appeared in the restored copy.
    assert!(!target.join("owner-b.json").exists());

    let restored: Value = serde_json::from_slice(&fs::read(target.join("state").join("state.json")).unwrap()).unwrap();
    let drafts: Vec<&str> = restored["unbound_sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|session| session["draft"].as_str().unwrap())
        .collect();
    assert!(drafts.contains(&"draft a"));
    assert!(drafts.contains(&"draft b"));
    assert_eq!(fs::read(target.join("noproject/session-a/notes.txt")).unwrap(), b"alpha bytes");
    assert_eq!(fs::read(target.join("noproject/session-b/notes.txt")).unwrap(), b"beta bytes");
}

fn sha256_json(bytes: &[u8]) -> String {
    sha256_bytes(bytes)
}

#[test]
fn missing_or_tampered_owner_bytes_are_refused_before_publication() {    let dir = tempdir().unwrap();
    let (home, mut state) = base_home(dir.path(), "home");
    add_conversation(&home, &mut state, "session-a", "draft a", b"alpha bytes");
    store::save(&home, &state).unwrap();
    let owner = new_owner_bytes(OWNER_A);
    write_owner(&home, &owner);

    // Confirmed record missing from the archive while the manifest still names it.
    let backup_missing = dir.path().join("backup-missing");
    fractal_release::home::backup_home(&home, &backup_missing).unwrap();
    drop_listed_file(&backup_missing, "owner.json");
    let target = dir.path().join("target-missing");
    let error = fractal_release::home::restore_home(&backup_missing, &home, &target, &[]).unwrap_err();
    assert_eq!(error.code, "owner_provenance_missing", "{error}");
    assert!(!target.exists());

    // Byte-identical manifest entry but a different owner record.
    let backup_tampered = dir.path().join("backup-tampered");
    fractal_release::home::backup_home(&home, &backup_tampered).unwrap();
    let foreign_owner = new_owner_bytes(OWNER_B);
    tamper_listed_file(&backup_tampered, "owner.json", &foreign_owner);
    let target = dir.path().join("target-tampered");
    let error = fractal_release::home::restore_home(&backup_tampered, &home, &target, &[]).unwrap_err();
    assert_eq!(error.code, "owner_provenance_mismatch", "{error}");
    assert!(!target.exists());
    assert_eq!(read_owner(&home), owner, "the source owner record was modified");
}

fn legacy_home(dir: &Path) -> (PathBuf, PathBuf) {
    let (home, mut state) = base_home(dir, "legacy-home");
    add_conversation(&home, &mut state, "session-old", "old draft", b"old working bytes");
    store::save(&home, &state).unwrap();
    assert!(!home.join("owner.json").exists(), "legacy fixture must start without owner metadata");
    let backup = dir.join("legacy-backup");
    fractal_release::home::backup_home(&home, &backup).unwrap();
    (home, backup)
}

#[test]
fn trusted_legacy_ordinary_restore_keeps_exact_source_home_key_and_owner_mapping() {
    // Live "B visible / A withdrawn" is root's host-level run; this regression
    // asserts the ownership mapping and unchanged non-adopted DB bytes only.
    let dir = tempdir().unwrap();
    let (home, mut state) = base_home(dir.path(), "legacy-home");
    add_conversation(&home, &mut state, "session-old", "old draft", b"old working bytes");
    store::save(&home, &state).unwrap();
    // A detached database is carried as bytes only; it is never consulted for
    // an owner and never rewritten.
    fs::write(home.join("foreign.db"), b"detached-db-bytes-not-adopted").unwrap();
    assert!(!home.join("owner.json").exists());
    let backup = dir.path().join("legacy-backup");
    fractal_release::home::backup_home(&home, &backup).unwrap();
    // A trusted legacy archive is recorded with the real source-home key.
    let manifest: Value = serde_json::from_slice(&fs::read(backup.join("backup-manifest.json")).unwrap()).unwrap();
    let legacy_id = manifest["provenance"]["legacy_owner_id"].as_str().unwrap().to_string();
    assert_eq!(legacy_id, format!("local:{}", home_key_of(&home)));
    assert_eq!(manifest["provenance"]["trusted"], true);
    assert_eq!(manifest["provenance"]["state"], "legacy");
    let backup_id = manifest["provenance"]["backup_id"].as_str().unwrap().to_string();
    assert!(!backup_id.is_empty());

    // NORMAL restore, no new import flag.
    let target = dir.path().join("migrated-home");
    let report = fractal_release::home::restore_home(&backup, &home, &target, &[]).unwrap();
    assert!(report.published);
    assert!(report.provenance.written);
    assert_eq!(report.provenance.state, "legacy");

    let bytes = read_owner(&target);
    let record: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(record["schema"], OWNER_SCHEMA);
    let owner_id = record["owner_id"].as_str().unwrap();
    assert_eq!(owner_id, legacy_id, "legacy owner identity must be kept verbatim");
    assert_eq!(record["origin"]["kind"], "restored_legacy");
    assert_eq!(record["origin"]["source_owner_id"], legacy_id);
    assert_eq!(record["origin"]["backup_id"], backup_id);
    assert_eq!(report.provenance.owner_id, owner_id);
    assert_eq!(report.provenance.sha256, sha256_bytes(&bytes));

    // Production owner lookup resolves the historical identity for the old
    // conversations; the detached DB bytes were copied unchanged, not adopted.
    let resolved = fractal_execution::workbench_owner::owner_id(&target)
        .expect("the production owner path rejected the legacy restored record");
    assert_eq!(resolved, legacy_id);
    assert_eq!(fs::read(target.join("foreign.db")).unwrap(), b"detached-db-bytes-not-adopted");

    // Sources and the old archive are untouched.
    assert!(!home.join("owner.json").exists());
    assert_eq!(fs::read(home.join("noproject/session-old/notes.txt")).unwrap(), b"old working bytes");
    assert!(!backup.join("owner.json").exists());
}

#[test]
fn optional_legacy_owner_flag_matches_or_rejects_but_is_not_required() {
    let dir = tempdir().unwrap();
    let (home, backup) = legacy_home(dir.path());
    let manifest: Value = serde_json::from_slice(&fs::read(backup.join("backup-manifest.json")).unwrap()).unwrap();
    let legacy_id = manifest["provenance"]["legacy_owner_id"].as_str().unwrap().to_string();

    let target = dir.path().join("matching-flag-home");
    let report = fractal_release::home::restore_home_with_legacy(
        &backup,
        &home,
        &target,
        &[],
        Some(&legacy_id),
    )
    .unwrap();
    assert!(report.published);
    let record: Value = serde_json::from_slice(&read_owner(&target)).unwrap();
    assert_eq!(record["owner_id"], legacy_id);

    let target = dir.path().join("wrong-flag-home");
    let error = fractal_release::home::restore_home_with_legacy(
        &backup,
        &home,
        &target,
        &[],
        Some("local:000000000000000000000000"),
    )
    .unwrap_err();
    assert_eq!(error.code, "owner_provenance_mismatch", "{error}");
    assert!(!target.exists());
    assert!(!home.join("owner.json").exists());
}

#[test]
fn missing_trusted_provenance_is_refused_with_sources_preserved() {
    let dir = tempdir().unwrap();
    let (home, backup) = legacy_home(dir.path());
    let path = backup.join("backup-manifest.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    manifest["provenance"]["trusted"] = json!(false);
    manifest["provenance"]["legacy_owner_id"] = json!("");
    fs::write(&path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();

    let target = dir.path().join("untrusted-home");
    let error = fractal_release::home::restore_home(&backup, &home, &target, &[]).unwrap_err();
    assert_eq!(error.code, "owner_provenance_missing", "{error}");
    assert!(!target.exists());
    assert!(!target.join("owner.json").exists());
    assert!(!home.join("owner.json").exists());
    assert_eq!(fs::read(home.join("noproject/session-old/notes.txt")).unwrap(), b"old working bytes");
}

#[test]
fn native_verify_rejects_an_owner_id_that_differs_from_the_verified_source() {
    use fractal_execution::workbench_owner::{OwnerOrigin, OwnerRecord, SCHEMA};
    let record = OwnerRecord {
        schema: SCHEMA.into(),
        owner_id: "local:00112233445566778899aabb".into(),
        created_at_ms: 1,
        origin: OwnerOrigin::RestoredLegacy {
            source_owner_id: "local:ffeeddccbbaa998877665544".into(),
            backup_id: "legacy-backup-1".into(),
        },
    };
    let error = fractal_execution::workbench_owner::verify_restored(
        &record,
        "local:ffeeddccbbaa998877665544",
        "legacy-backup-1",
    )
    .unwrap_err();
    assert!(
        matches!(error.code(), "owner_provenance_mismatch" | "owner_metadata_invalid"),
        "{error}"
    );
}

#[test]
fn a_fresh_empty_workbench_is_not_given_an_owner_or_adopted() {
    let dir = tempdir().unwrap();
    let empty = dir.path().join("fresh-empty");
    fs::create_dir_all(&empty).unwrap();
    let error = fractal_release::home::backup_home(&empty, &dir.path().join("empty-backup")).unwrap_err();
    assert_eq!(error.code, "state_missing", "{error}");
    assert!(!empty.join("owner.json").exists(), "packaging invented an owner for an empty home");
    assert!(fs::read_dir(&empty).unwrap().next().is_none());
}

fn write_owner_value(home: &Path, value: &Value) {
    fs::write(home.join("owner.json"), serde_json::to_vec_pretty(value).unwrap()).unwrap();
}

#[test]
fn new_separate_workbench_gets_only_its_own_c_and_foreign_db_is_not_adopted() {
    let dir = tempdir().unwrap();
    let (home, mut state) = base_home(dir.path(), "workbench-c");
    add_conversation(&home, &mut state, "session-c", "draft c", b"c working bytes");
    store::save(&home, &state).unwrap();
    let owner_c = new_owner_bytes(OWNER_C);
    write_owner(&home, &owner_c);
    // A standalone DB with other-owner content is carried as bytes only.
    fs::write(home.join("foreign-standalone.db"), b"standalone-db-owner-b").unwrap();

    let backup = dir.path().join("c-backup");
    let snapshot = fractal_release::home::backup_home(&home, &backup).unwrap();
    assert_eq!(snapshot.provenance.state, "confirmed");
    assert_eq!(snapshot.provenance.origin, "new");
    assert_eq!(snapshot.provenance.owner_id, OWNER_C);
    assert!(snapshot.provenance.legacy_owner_id.is_empty());

    let target = dir.path().join("c-restored");
    let report = fractal_release::home::restore_home(&backup, &home, &target, &[]).unwrap();
    assert!(report.published);
    assert_eq!(read_owner(&target), owner_c);
    assert_eq!(
        fractal_execution::workbench_owner::owner_id(&target).unwrap(),
        OWNER_C
    );
    assert_eq!(fs::read(target.join("foreign-standalone.db")).unwrap(), b"standalone-db-owner-b");

    // Only C's own owner record exists; no A/B identity was synthesized.
    let mut names: Vec<String> = fs::read_dir(&target)
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .filter(|name| name.to_ascii_lowercase().contains("owner"))
        .collect();
    names.sort();
    assert_eq!(names, vec!["owner.json".to_string()]);
    let bytes = read_owner(&target);
    let text = String::from_utf8_lossy(&bytes);
    assert!(!text.contains(OWNER_A));
    assert!(!text.contains(OWNER_B));
}

#[test]
fn incomplete_legacy_archive_reports_missing_noproject_for_its_session() {
    let dir = tempdir().unwrap();
    let (home, backup) = legacy_home(dir.path());
    // Mirror the real old archive: no trustworthy owner provenance and the
    // managed no-project directory is absent from the archive.
    drop_listed_prefix(&backup, "noproject/session-old");
    let path = backup.join("backup-manifest.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    manifest["provenance"]["trusted"] = json!(false);
    manifest["provenance"]["legacy_owner_id"] = json!("");
    fs::write(&path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();

    let target = dir.path().join("incomplete-target");
    let error = fractal_release::home::restore_home(&backup, &home, &target, &[]).unwrap_err();
    assert_eq!(error.code, "owner_provenance_missing", "{error}");
    assert!(error.detail.contains("session-old"), "{error}");
    assert!(error.detail.contains("noproject/session-old"), "{error}");
    assert!(error.detail.contains("re-take the backup"), "{error}");
    assert!(!target.exists(), "an incomplete archive published a target");
    assert_eq!(
        fs::read(home.join("noproject/session-old/notes.txt")).unwrap(),
        b"old working bytes"
    );
    assert!(!home.join("owner.json").exists());
}

#[test]
fn malformed_owner_metadata_is_refused_with_exact_error_and_sources_preserved() {
    let cases = [
        json!({"schema":"wrong","owner_id":OWNER_A,"created_at_ms":1,"origin":{"kind":"new"}}),
        json!({"schema":OWNER_SCHEMA,"owner_id":"not-a-uuid","created_at_ms":1,"origin":{"kind":"new"}}),
        json!({"schema":OWNER_SCHEMA,"owner_id":OWNER_A,"created_at_ms":1,"origin":{"kind":"unknown"}}),
    ];
    for (index, bad) in cases.iter().enumerate() {
        let dir = tempdir().unwrap();
        let (home, mut state) = base_home(dir.path(), "bad-home");
        add_conversation(&home, &mut state, "session-mal", "draft", b"malformed case bytes");
        store::save(&home, &state).unwrap();
        write_owner_value(&home, bad);
        let before = read_owner(&home);
        let backup = dir.path().join("bad-backup");
        let error = fractal_release::home::backup_home(&home, &backup).unwrap_err();
        assert_eq!(error.code, "owner_metadata_invalid", "case {index}: {error}");
        assert!(!backup.join("backup-manifest.json").exists());
        assert_eq!(read_owner(&home), before, "case {index}: source owner bytes changed");
        assert_eq!(
            fs::read(home.join("noproject/session-mal/notes.txt")).unwrap(),
            b"malformed case bytes"
        );
    }
}

fn is_uuid_v4(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes[14] == b'4'
        && bytes[8] == b'-'
        && bytes[13] == b'-'
        && bytes[18] == b'-'
        && bytes[23] == b'-'
        && bytes.iter().enumerate().all(|(index, byte)| {
            matches!(index, 8 | 13 | 18 | 23)
                || byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()
        })
}

fn release_host_exe() -> PathBuf {
    if let Ok(path) = std::env::var("FRACTAL_RELEASE_HOST") {
        return PathBuf::from(path);
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/post-audit/release/fractal.exe")
}

#[test]
fn fresh_source_host_init_backup_is_confirmed_and_restore_preserves_uuid_and_rules() {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let dir = tempdir().unwrap();
    let home = dir.path().join("fresh-source");
    fs::create_dir_all(&home).unwrap();
    let exe = release_host_exe();
    assert!(
        exe.is_file(),
        "release host not built at {}; build target/post-audit/release/fractal.exe first",
        exe.display()
    );
    let mut child = Command::new(&exe)
        .arg("host")
        .arg("--home")
        .arg(&home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the release host must spawn on a fresh synthetic home");

    let owner_path = home.join("owner.json");
    let state_path = home.join("state").join("state.json");
    let control_path = home.join("control.db");
    let deadline = Instant::now() + Duration::from_secs(30);
    while !(owner_path.is_file() && state_path.is_file() && control_path.is_file()) {
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "fresh host did not create owner.json + state/control within 30s (owner={} state={} control={})",
                owner_path.is_file(),
                state_path.is_file(),
                control_path.is_file()
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    // The sandbox denies the shutdown pipe (os error 5), so stop our own child.
    let _ = child.kill();
    let _ = child.wait();

    let owner = fs::read(&owner_path).unwrap();
    let value: Value = serde_json::from_slice(&owner).unwrap();
    assert_eq!(value["schema"], OWNER_SCHEMA);
    assert_eq!(value["origin"]["kind"], "new");
    let owner_id = value["owner_id"].as_str().unwrap();
    assert!(is_uuid_v4(owner_id), "fresh owner must be UUID-v4: {owner_id}");

    // The rules DB, when the host already created it, is carried unchanged.
    let mem_file = home.join("mem").join("store.db");
    let mem_before = mem_file.is_file().then(|| sha256_file(&mem_file).unwrap());

    let backup = dir.path().join("fresh-backup");
    let snapshot = match fractal_release::home::backup_home(&home, &backup) {
        Ok(snapshot) => snapshot,
        Err(error)
            if error.code == "source_control"
                && (error.detail.contains("control_io_failed")
                    || error.detail.contains("os error 5")
                    || error.detail.contains("Access is denied")
                    || error.detail.contains("Отказано в доступе")) =>
        {
            panic!(
                "ENVIRONMENT FAILURE: the confined sandbox denies the control source-copy ACL (SetNamedSecurityInfoW), so a real host-created home cannot be backed up here; run this test outside the ACL-confined sandbox: {error}"
            );
        }
        Err(error) => panic!("fresh host backup failed outside the ACL boundary: {error}"),
    };
    assert_eq!(snapshot.provenance.state, "confirmed");
    assert_eq!(snapshot.provenance.trusted, true);
    assert_eq!(snapshot.provenance.origin, "new");
    assert_eq!(snapshot.provenance.owner_id, owner_id);
    assert!(snapshot.provenance.legacy_owner_id.is_empty());
    assert_eq!(snapshot.provenance.sha256, sha256_bytes(&owner));
    assert_eq!(snapshot.provenance.bytes, owner.len() as u64);

    let target = dir.path().join("fresh-restored");
    let report = fractal_release::home::restore_home(&backup, &home, &target, &[]).unwrap();
    assert!(report.published);
    assert_eq!(read_owner(&target), owner, "restore rewrote the fresh owner bytes");
    assert_eq!(report.provenance.owner_id, owner_id);
    assert_eq!(
        fractal_execution::workbench_owner::owner_id(&target).unwrap(),
        owner_id,
        "the restored Workbench lost its UUID owner identity"
    );
    assert!(!report.provenance.written);
    if let Some(before) = mem_before {
        assert_eq!(
            sha256_file(&target.join("mem").join("store.db")).unwrap(),
            before,
            "the rules DB bytes changed across backup/restore"
        );
    }
}

fn fingerprint_mem(dir: &Path) -> Vec<(String, Option<(u64, String)>)> {
    let mut out = Vec::new();
    for name in [
        "store.db",
        "guard.db",
        "store.db-wal",
        "store.db-shm",
        "guard.db-wal",
        "guard.db-shm",
    ] {
        let path = dir.join(name);
        let value = match fs::symlink_metadata(&path) {
            Ok(metadata) => {
                assert!(metadata.is_file(), "{} is not a regular file", path.display());
                Some((metadata.len(), sha256_file(&path).unwrap()))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => panic!("{}: {error}", path.display()),
        };
        out.push((name.to_string(), value));
    }
    out
}

fn memory_request(project: &ProjectRef, text: &str, event: &str, evidence: &str) -> RememberRequest {
    RememberRequest {
        project: project.clone(),
        text: text.into(),
        evidence: evidence.into(),
        source_event_id: event.into(),
        ..Default::default()
    }
}

#[test]
fn restore_home_preserves_authority_store_guard_and_wal_bytes() {
    let _serial = MEMORY_ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let dir = tempdir().unwrap();
    let (home, mut state) = base_home(dir.path(), "authority-home");
    add_conversation(&home, &mut state, "session-auth", "draft", b"authority bytes");
    store::save(&home, &state).unwrap();
    write_owner(&home, &new_owner_bytes(OWNER_A));
    fs::create_dir_all(home.join("mem")).unwrap();
    let db = home.join("mem").join("store.db");

    let (root_id, independent_id);
    {
        let mut memory = match Memory::open(&db) {
            Ok(memory) => memory,
            Err(error)
                if error.to_string().contains("os error 5")
                    || error.to_string().contains("Access is denied")
                    || error.to_string().contains("Отказано в доступе") =>
            {
                panic!(
                    "ENVIRONMENT FAILURE: the confined sandbox denies the memory private-copy ACL; run this test outside the ACL-confined sandbox: {error}"
                );
            }
            Err(error) => panic!("memory store could not be created: {error}"),
        };
        let project = ProjectRef::for_path(home.join("project"));
        let root = memory
            .remember(&memory_request(&project, "Root observation", "root", "user_asserted"))
            .unwrap();
        let independent = memory
            .remember_independent(&memory_request(
                &project,
                "Independent confirmed observation",
                "independent",
                "user_asserted",
            ))
            .unwrap();
        root_id = root.id;
        independent_id = independent.id;
        // Latest withdrawal stays in WAL; no checkpoint here.
        memory
            .retract(&root_id, root.revision, "late owner withdrawal")
            .unwrap();
    }

    let backup = dir.path().join("authority-backup");
    fractal_release::home::backup_home(&home, &backup).unwrap();
    let authority_before = fingerprint_mem(&home.join("mem"));
    let backup_before = fingerprint_mem(&backup.join("mem"));

    let target = dir.path().join("authority-restored");
    let report = match fractal_release::home::restore_home(&backup, &home, &target, &[root_id.clone()]) {
        Ok(report) => report,
        Err(error)
            if (error.code == "authority_snapshot_failed"
                || error.code == "authority_open_failed")
                && (error.detail.contains("os error 5")
                    || error.detail.contains("Access is denied")
                    || error.detail.contains("Отказано в доступе")) =>
        {
            assert_eq!(
                authority_before,
                fingerprint_mem(&home.join("mem")),
                "an environment-denied restore still mutated the live authority"
            );
            panic!(
                "ENVIRONMENT FAILURE: the confined sandbox denies the memory private-copy ACL during restore; run this test outside the ACL-confined sandbox: {error}"
            );
        }
        Err(error) => panic!("authority-preserving restore failed: {error}"),
    };
    assert!(report.published);
    assert_eq!(
        authority_before,
        fingerprint_mem(&home.join("mem")),
        "restore mutated the live authority store/guard/WAL"
    );
    assert_eq!(
        backup_before,
        fingerprint_mem(&backup.join("mem")),
        "restore mutated the backup store/guard/WAL"
    );

    let restored = Memory::open_ready(target.join("mem").join("store.db")).unwrap();
    assert_eq!(
        fractal_mem::load_memory(restored.connection(), &root_id).unwrap().status,
        "retracted"
    );
    assert_eq!(
        fractal_mem::load_memory(restored.connection(), &independent_id).unwrap().status,
        "active"
    );
}

#[test]
fn restore_refuses_authority_change_during_snapshot() {
    use std::io::Write;
    use std::time::{Duration, Instant};

    let _serial = MEMORY_ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let dir = tempdir().unwrap();
    let (home, mut state) = base_home(dir.path(), "changing-authority");
    add_conversation(&home, &mut state, "session-change", "draft", b"changing bytes");
    store::save(&home, &state).unwrap();
    write_owner(&home, &new_owner_bytes(OWNER_A));
    fs::create_dir_all(home.join("mem")).unwrap();
    let db = home.join("mem").join("store.db");
    {
        let mut memory = match Memory::open(&db) {
            Ok(memory) => memory,
            Err(error) if error.to_string().contains("os error 5") => {
                panic!("ENVIRONMENT FAILURE: memory fixture ACL denied: {error}")
            }
            Err(error) => panic!("memory fixture failed: {error}"),
        };
        let project = ProjectRef::for_path(home.join("project"));
        memory
            .remember(&memory_request(&project, "Root observation", "root", "user_asserted"))
            .unwrap();
    }
    let backup = dir.path().join("changing-backup");
    fractal_release::home::backup_home(&home, &backup).unwrap();
    let backup_before = fingerprint_mem(&backup.join("mem"));

    let handshake = tempdir().unwrap();
    let ready = handshake.path().join("ready");
    let go = handshake.path().join("go");
    let guard = home.join("mem").join("guard.db");
    let guard_before = fs::metadata(&guard).unwrap().len();
    struct EnvReset;
    impl Drop for EnvReset {
        fn drop(&mut self) {
            unsafe {
                std::env::remove_var("FRACTAL_MEM_AUTHORITY_FAILPOINT");
                std::env::remove_var("FRACTAL_MEM_AUTHORITY_FAILPOINT_READY");
                std::env::remove_var("FRACTAL_MEM_AUTHORITY_FAILPOINT_GO");
            }
        }
    }
    // SAFETY: the two authority tests serialize on MEMORY_ENV_LOCK and no
    // other test reads these variables concurrently.
    unsafe {
        std::env::set_var("FRACTAL_MEM_AUTHORITY_FAILPOINT", "hold-after-copy");
        std::env::set_var("FRACTAL_MEM_AUTHORITY_FAILPOINT_READY", &ready);
        std::env::set_var("FRACTAL_MEM_AUTHORITY_FAILPOINT_GO", &go);
    }
    let _reset = EnvReset;

    let target = dir.path().join("changing-target");
    let backup_thread = backup.clone();
    let home_thread = home.clone();
    let target_thread = target.clone();
    let handle = std::thread::spawn(move || {
        fractal_release::home::restore_home(&backup_thread, &home_thread, &target_thread, &[])
    });

    let deadline = Instant::now() + Duration::from_secs(20);
    let mut tokens: Vec<String> = Vec::new();
    while !handle.is_finished() {
        assert!(Instant::now() < deadline, "authority failpoint handshake timed out");
        if let Ok(text) = fs::read_to_string(&ready) {
            let token = text.trim().to_string();
            if !token.is_empty() && !tokens.contains(&token) {
                let mut file = fs::OpenOptions::new().append(true).open(&guard).unwrap();
                file.write_all(b"\0").unwrap();
                file.sync_all().unwrap();
                fs::write(&go, token.as_bytes()).unwrap();
                tokens.push(token);
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let result = handle.join().unwrap();
    let error = result.expect_err("a changing authority must refuse the snapshot");
    assert_eq!(error.code, "authority_changed_during_snapshot", "{error}");
    assert!(tokens.len() >= 1, "failpoint handshake never observed");
    assert!(!target.exists(), "a refused restore published a target");
    assert_eq!(
        fs::metadata(&guard).unwrap().len(),
        guard_before + tokens.len() as u64,
        "restore changed the authority beyond the injected mutation"
    );
    assert_eq!(
        backup_before,
        fingerprint_mem(&backup.join("mem")),
        "a refused restore changed the backup"
    );
    let leftovers: Vec<String> = fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .filter(|name| name.starts_with(".fractal-authority-"))
        .collect();
    assert!(leftovers.is_empty(), "authority snapshot staging survived: {leftovers:?}");
}
