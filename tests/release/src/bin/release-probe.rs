//! Dedicated process for the real host/client lifetime case.
//!
//! A refused IPC attach leaves the in-process host thread alive, so the test
//! harness runs this probe as a child and can kill the exact child on timeout.

use fractal_execution::journal::Journal;
use fractal_execution::model::AppState;
use fractal_execution::store;
use fractal_mem::{Memory, ProjectRef, RememberRequest};
use fractal_release::error::ReleaseError;
use fractal_release::lifetime::run_last_client;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

fn value(args: &[String], name: &str) -> Option<String> {
    let prefix = format!("{name}=");
    for (index, item) in args.iter().enumerate() {
        if let Some(value) = item.strip_prefix(&prefix) {
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
        if item == name {
            return args.get(index + 1).cloned().filter(|v| !v.is_empty());
        }
    }
    None
}

fn secs(args: &[String], name: &str, default: u64) -> Result<Duration, ReleaseError> {
    match value(args, name) {
        Some(text) => text
            .parse::<u64>()
            .map(Duration::from_secs)
            .map_err(|_| ReleaseError::new("usage", format!("{name} is not seconds: {text}"))),
        None => Ok(Duration::from_secs(default)),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("fixture") {
        return fixture(&args);
    }
    if args.first().map(String::as_str) == Some("home-fixture") {
        return home_fixture(&args);
    }
    if args.first().map(String::as_str) == Some("recovery-fixture") {
        return recovery_fixture(&args);
    }
    if args.first().map(String::as_str) != Some("last-client") {
        eprintln!(
            "{}",
            json!({"ok": false, "code": "usage", "detail": "expected: release-probe last-client --home DIR --cwd DIR | fixture --dir DIR"})
        );
        return ExitCode::from(3);
    }
    let Some(home) = value(&args, "--home").map(PathBuf::from) else {
        eprintln!(
            "{}",
            json!({"ok": false, "code": "usage", "detail": "missing --home"})
        );
        return ExitCode::from(3);
    };
    let Some(cwd) = value(&args, "--cwd").map(PathBuf::from) else {
        eprintln!(
            "{}",
            json!({"ok": false, "code": "usage", "detail": "missing --cwd"})
        );
        return ExitCode::from(3);
    };
    let hold = match secs(&args, "--hold-secs", 21) {
        Ok(value) => value,
        Err(error) => {
            eprintln!("{}", json!({"ok": false, "code": error.code, "detail": error.detail}));
            return ExitCode::from(3);
        }
    };
    let attach = match secs(&args, "--attach-timeout-secs", 10) {
        Ok(value) => value,
        Err(error) => {
            eprintln!("{}", json!({"ok": false, "code": error.code, "detail": error.detail}));
            return ExitCode::from(3);
        }
    };
    let exit = match secs(&args, "--exit-timeout-secs", 40) {
        Ok(value) => value,
        Err(error) => {
            eprintln!("{}", json!({"ok": false, "code": error.code, "detail": error.detail}));
            return ExitCode::from(3);
        }
    };
    match run_last_client(&home, &cwd, hold, attach, exit) {
        Ok(report) => {
            println!("{}", json!({"ok": true, "lifetime": report}));
            ExitCode::SUCCESS
        }
        Err(error) => {
            println!(
                "{}",
                json!({"ok": false, "code": error.code, "detail": error.detail})
            );
            let code = if error.code == "live_attach_unavailable" { 4 } else { 3 };
            ExitCode::from(code)
        }
    }
}

/// Create the non-memory part of a synthetic current home. It does not touch an
/// existing `mem/` directory, so it can be combined with `fixture --dir HOME/mem`.
fn home_fixture(args: &[String]) -> ExitCode {
    let Some(dir) = value(args, "--dir").map(PathBuf::from) else {
        eprintln!(
            "{}",
            json!({"ok": false, "code": "usage", "detail": "missing --dir"})
        );
        return ExitCode::from(3);
    };
    let result = (|| -> Result<serde_json::Value, ReleaseError> {
        std::fs::create_dir_all(&dir)?;
        let _journal = Journal::open(&dir, false)
            .map_err(|e| ReleaseError::new("home_fixture_journal", e.to_string()))?;
        let mut state = AppState::fresh();
        state.host_epoch_last = 1;
        state.clean_shutdown = true;
        store::save(&dir, &state)
            .map_err(|e| ReleaseError::new("home_fixture_state", e.to_string()))?;
        let state_sha = fractal_release::hash::sha256_file(&dir.join("state").join("state.json"))?;
        Ok(json!({
            "ok": true,
            "home": dir.display().to_string(),
            "state_sha256": state_sha,
            "mem_present": dir.join("mem").join("store.db").is_file()
        }))
    })();
    match result {
        Ok(value) => {
            println!("{}", value);
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{}", json!({"ok": false, "code": error.code, "detail": error.detail}));
            ExitCode::from(3)
        }
    }
}

fn copy_home_tree(src: &Path, dst: &Path) -> Result<(), ReleaseError> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if matches!(name.as_str(), "owner.lock" | "window.instance.lock") || name.ends_with(".tmp") {
            continue;
        }
        let from = entry.path();
        let to = dst.join(entry.file_name());
        let metadata = std::fs::symlink_metadata(&from)?;
        if metadata.is_dir() {
            copy_home_tree(&from, &to)?;
        } else if metadata.is_file() {
            std::fs::copy(&from, &to)?;
        } else {
            return Err(ReleaseError::new("recovery_fixture_kind", from.display().to_string()));
        }
    }
    Ok(())
}

/// One process creates the authority, copies the pre-withdrawal home to
/// `backup/`, then retracts the root in the still-open authority. The backup is
/// therefore a clean older home and the authority carries the current withdrawal.
fn recovery_fixture(args: &[String]) -> ExitCode {
    let Some(root) = value(args, "--dir").map(PathBuf::from) else {
        eprintln!(
            "{}",
            json!({"ok": false, "code": "usage", "detail": "missing --dir"})
        );
        return ExitCode::from(3);
    };
    let result = (|| -> Result<serde_json::Value, ReleaseError> {
        if root.exists() && std::fs::read_dir(&root)?.next().is_some() {
            return Err(ReleaseError::new("recovery_fixture_exists", root.display().to_string()));
        }
        std::fs::create_dir_all(&root)?;
        let home = root.join("home");
        std::fs::create_dir_all(&home)?;
        let _journal = Journal::open(&home, false)
            .map_err(|e| ReleaseError::new("recovery_fixture_journal", e.to_string()))?;
        let mut state = AppState::fresh();
        state.host_epoch_last = 1;
        state.clean_shutdown = true;
        store::save(&home, &state)
            .map_err(|e| ReleaseError::new("recovery_fixture_state", e.to_string()))?;
        let mut memory = Memory::open(home.join("mem").join("store.db"))
            .map_err(|e| ReleaseError::new("recovery_fixture_memory", e.to_string()))?;
        let project = ProjectRef::for_path(home.join("project"));
        let root_memory = memory
            .remember(&fixture_request(&project, "Root operation observation", "root", "user_asserted"))
            .map_err(|e| ReleaseError::new("recovery_fixture_root", e.to_string()))?;
        let dependent = memory
            .remember_derived(
                &root_memory.id,
                &fixture_request(&project, "Dependent operation note", "dependent", "inferred"),
            )
            .map_err(|e| ReleaseError::new("recovery_fixture_dependent", e.to_string()))?;
        let independent = memory
            .remember_independent(&fixture_request(
                &project,
                "Independent confirmed observation",
                "independent",
                "user_asserted",
            ))
            .map_err(|e| ReleaseError::new("recovery_fixture_independent", e.to_string()))?;
        memory
            .checkpoint()
            .map_err(|e| ReleaseError::new("recovery_fixture_checkpoint", e.to_string()))?;
        let backup = root.join("backup");
        copy_home_tree(&home, &backup)?;
        memory
            .retract(&root_memory.id, root_memory.revision, "current withdrawal")
            .map_err(|e| ReleaseError::new("recovery_fixture_retract", e.to_string()))?;
        memory
            .checkpoint()
            .map_err(|e| ReleaseError::new("recovery_fixture_checkpoint2", e.to_string()))?;
        Ok(json!({
            "ok": true,
            "home": home.display().to_string(),
            "backup": backup.display().to_string(),
            "root_id": root_memory.id,
            "dependent_id": dependent.id,
            "independent_id": independent.id,
            "authority_root_status": "retracted",
            "backup_root_status": "active"
        }))
    })();
    match result {
        Ok(value) => {
            println!("{}", value);
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{}", json!({"ok": false, "code": error.code, "detail": error.detail}));
            ExitCode::from(3)
        }
    }
}

fn fixture_request(project: &ProjectRef, text: &str, event: &str, evidence: &str) -> RememberRequest {
    RememberRequest {
        project: project.clone(),
        text: text.into(),
        evidence: evidence.into(),
        source_event_id: event.into(),
        ..Default::default()
    }
}

/// Build a synthetic authority/snapshot pair in one process. It never reopens
/// the authority, so it also works where the sandbox denies the ACL step.
fn fixture(args: &[String]) -> ExitCode {
    let Some(dir) = value(args, "--dir").map(PathBuf::from) else {
        eprintln!(
            "{}",
            json!({"ok": false, "code": "usage", "detail": "missing --dir"})
        );
        return ExitCode::from(3);
    };
    match create_fixture(&dir) {
        Ok(value) => {
            println!("{}", value);
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{}", json!({"ok": false, "code": error.code, "detail": error.detail}));
            ExitCode::from(3)
        }
    }
}

fn create_fixture(dir: &Path) -> Result<serde_json::Value, ReleaseError> {
    std::fs::create_dir_all(dir)?;
    let db = dir.join("store.db");
    let snapshot = dir.join("snapshot.db");
    if db.exists() || snapshot.exists() {
        return Err(ReleaseError::new(
            "fixture_exists",
            "fixture directory already contains a store/snapshot",
        ));
    }
    let mut memory = Memory::open(&db).map_err(|e| ReleaseError::new("fixture_memory", e.to_string()))?;
    let project = ProjectRef::for_path(dir.join("project"));
    let root = memory
        .remember(&fixture_request(&project, "Root operation observation", "root", "user_asserted"))
        .map_err(|e| ReleaseError::new("fixture_remember", e.to_string()))?;
    let dependent = memory
        .remember_derived(
            &root.id,
            &fixture_request(&project, "Dependent operation note", "dependent", "inferred"),
        )
        .map_err(|e| ReleaseError::new("fixture_derived", e.to_string()))?;
    let independent = memory
        .remember_independent(&fixture_request(
            &project,
            "Independent confirmed observation",
            "independent",
            "user_asserted",
        ))
        .map_err(|e| ReleaseError::new("fixture_independent", e.to_string()))?;
    memory
        .snapshot(&snapshot)
        .map_err(|e| ReleaseError::new("fixture_snapshot", e.to_string()))?;
    memory
        .retract(&root.id, root.revision, "current withdrawal")
        .map_err(|e| ReleaseError::new("fixture_retract", e.to_string()))?;
    memory
        .checkpoint()
        .map_err(|e| ReleaseError::new("fixture_checkpoint", e.to_string()))?;
    Ok(json!({
        "ok": true,
        "authority": db.display().to_string(),
        "snapshot": snapshot.display().to_string(),
        "root_id": root.id,
        "dependent_id": dependent.id,
        "independent_id": independent.id,
        "root_authority_status": "retracted"
    }))
}
