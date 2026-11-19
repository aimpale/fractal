//! Pinned-release and real-old-reader probes.
//!
//! The explicit (`--ignored`) cases are the actual delivery proof. They use
//! the published manifest and old binary paths named by the d5 assignment, not
//! a synthetic substitute.

use fractal_execution::model::AppState;
use fractal_execution::store;
use fractal_release::cold::run_cold_start;
use fractal_release::hash::fingerprint_tree;
use fractal_release::manifest::verify_manifest;
use fractal_release::reader::run_old_reader;
use std::path::PathBuf;
use std::time::Duration;
use tempfile::tempdir;

fn default_manifest() -> PathBuf {
    PathBuf::from(r"C:\Users\admin\fractal\dev\work\e1\releases\working-window-8374288\release.json")
}

fn manifest_path() -> Option<PathBuf> {
    if let Some(value) = std::env::var_os("FRACTAL_RELEASE_MANIFEST") {
        let path = PathBuf::from(value);
        return path.is_file().then_some(path);
    }
    default_manifest().is_file().then(default_manifest)
}

fn default_old_reader() -> PathBuf {
    PathBuf::from(
        r"C:\Users\admin\fractal\dev\sol\execution-architecture-20261113\engineers\backend-sol\release\04f7a5591e2c0a422d8c9026bce5b9ebee1b0646\fractal.exe",
    )
}

fn old_reader_path() -> Option<PathBuf> {
    if let Some(value) = std::env::var_os("FRACTAL_OLD_READER") {
        let path = PathBuf::from(value);
        return path.is_file().then_some(path);
    }
    default_old_reader().is_file().then(default_old_reader)
}

#[test]
fn published_manifest_bytes_and_source_verify() {
    let Some(path) = manifest_path() else {
        eprintln!("SKIP: no published release manifest at the default or FRACTAL_RELEASE_MANIFEST path");
        return;
    };
    let report = verify_manifest(&path).unwrap();
    assert!(report.ok);
    assert_eq!(report.source.len(), 40);
    assert!(report.host_binary.to_ascii_lowercase().ends_with("fractal.exe"));
    assert!(report.artifacts.len() >= 2, "{report:?}");
    assert!(report.artifacts.iter().any(|a| a.role == "host_cli"));
    assert!(report.artifacts.iter().any(|a| a.role == "window_client"));
    assert!(report.profile.as_ref().is_some_and(|p| p.exists && p.is_dir));
}

#[test]
#[ignore = "runs the real host for the full 20s+ idle lifetime"]
fn pinned_cold_start_reaches_current_state_and_clean_idle_exit() {
    let Some(path) = manifest_path() else {
        eprintln!("SKIP: no pinned release manifest");
        return;
    };
    let verified = verify_manifest(&path).unwrap();
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    let logs = dir.path().join("logs");
    let report = run_cold_start(
        &PathBuf::from(&verified.host_binary),
        &home,
        Duration::from_secs(45),
        &logs,
    )
    .unwrap();
    assert!(report.ok, "{report:?}");
    assert_eq!(report.state_version, Some(4));
    assert!(report.state_created);
    assert!(report.clean_shutdown);
    assert_eq!(report.exit_code, Some(0));
    assert!(
        report.elapsed_ms >= 18_000,
        "host exited before its bounded idle grace: {} ms",
        report.elapsed_ms
    );
    assert!(report.state_sha256.is_some());
}

#[test]
#[ignore = "runs the published v2 reader against a v4 home copy"]
fn real_old_reader_refuses_v4_store_and_preserves_every_byte() {
    let Some(old) = old_reader_path() else {
        eprintln!("SKIP: no old reader binary at the default or FRACTAL_OLD_READER path");
        return;
    };
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let mut state = AppState::fresh();
    state.host_epoch_last = 1;
    state.clean_shutdown = true;
    store::save(&home, &state).unwrap();
    let before = fingerprint_tree(&home).unwrap();
    let report = run_old_reader(&old, &home, &dir.path().join("work")).unwrap();
    assert!(report.refused, "{report:?}");
    assert!(report.bytes_unchanged, "{report:?}");
    assert!(report.ok, "{report:?}");
    let after = fingerprint_tree(&home).unwrap();
    assert_eq!(before, after, "the old reader changed the v4 home");
    assert!(
        report.stderr_excerpt.contains("future state version 4")
            || report.stderr_excerpt.contains("version 4"),
        "unexpected old-reader diagnostic: {}",
        report.stderr_excerpt
    );
}
