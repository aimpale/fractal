//! Pinned-release and real-old-reader probes.
//!
//! All three are explicit (`--ignored`) delivery probes against real fixtures.
//! Each fails clearly when its environment file is missing or invalid; none
//! silently skips, and the normal suite does not run them.

use fractal_execution::model::AppState;
use fractal_execution::store;
use fractal_release::cold::run_cold_start;
use fractal_release::hash::fingerprint_tree;
use fractal_release::manifest::verify_manifest;
use fractal_release::reader::run_old_reader;
use std::path::PathBuf;
use std::time::Duration;
use tempfile::tempdir;

fn required_env_file(name: &str) -> PathBuf {
    let value = std::env::var_os(name)
        .unwrap_or_else(|| panic!("{name} must name the selected real fixture file"));
    let path = PathBuf::from(value);
    assert!(
        path.is_file(),
        "{name} does not name a file: {}",
        path.display()
    );
    path
}

#[test]
#[ignore = "opt-in probe: needs FRACTAL_RELEASE_MANIFEST to name a real release.json"]
fn published_manifest_bytes_and_source_verify() {
    let path = required_env_file("FRACTAL_RELEASE_MANIFEST");
    let report = verify_manifest(&path).unwrap();
    assert!(report.ok);
    assert_eq!(report.source.len(), 40);
    assert!(report.host_binary.to_ascii_lowercase().ends_with("fractal.exe"));
    assert!(report.artifacts.iter().any(|a| a.role == "host_cli"));
    assert!(report.artifacts.iter().any(|a| a.role == "window_client"));
    assert!(
        report.artifacts.iter().all(|a| a.role != "runtime_resource"),
        "a resource entered artifacts[]: {report:?}"
    );
    assert!(
        !report.runtime_resources.is_empty(),
        "the selected manifest declares no runtime resources: {report:?}"
    );
    assert!(
        report
            .runtime_resources
            .iter()
            .all(|r| r.role == "runtime_resource"),
        "a runtime resource claimed an artifact role: {report:?}"
    );
    let window = report
        .artifacts
        .iter()
        .find(|a| a.role == "window_client")
        .expect("window_client artifact");
    assert!(
        report.runtime_resources.iter().all(|r| {
            !r.path.eq_ignore_ascii_case(&report.host_binary)
                && !r.path.eq_ignore_ascii_case(&window.path)
        }),
        "a runtime resource is the host or window binary: {report:?}"
    );
    if let Some(profile) = &report.profile {
        assert!(profile.exists && profile.is_dir, "{profile:?}");
    }
}

#[test]
#[ignore = "runs the real host for the full 20s+ idle lifetime"]
fn pinned_cold_start_reaches_current_state_and_clean_idle_exit() {
    let path = required_env_file("FRACTAL_RELEASE_MANIFEST");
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
    let old = required_env_file("FRACTAL_OLD_READER");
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
