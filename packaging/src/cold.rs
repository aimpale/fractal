//! Cold start of one selected executable against a fresh synthetic home.
//!
//! This executes the exact declared binary; it does not start a GUI, a native
//! model, or an installer. The child is owned by this process and is killed
//! only by its exact handle on timeout.

use crate::error::{ReleaseError, Result};
use crate::hash::{excerpt, sha256_file};
use crate::manifest::now_ms;
use fractal_execution::store::{classify, inspect_offline, StateClass};
use fractal_execution::STATE_VERSION;
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Serialize)]
pub struct ColdStartReport {
    pub ok: bool,
    pub exe: String,
    pub home: String,
    pub state_created: bool,
    pub state_version: Option<u32>,
    pub clean_shutdown: bool,
    pub host_epoch_last: u64,
    pub state_sha256: Option<String>,
    pub state_bytes: Option<u64>,
    pub exit_code: Option<i32>,
    pub terminated_by_harness: bool,
    pub elapsed_ms: u128,
    pub stderr_log: String,
    pub stderr_excerpt: String,
    pub state_class_after: String,
}

fn fresh_home(home: &Path) -> Result<()> {
    if home.exists() {
        if !home.is_dir() {
            return Err(ReleaseError::new("home_not_directory", home.display().to_string()));
        }
        let mut entries = fs::read_dir(home)?;
        if entries.next().is_some() {
            return Err(ReleaseError::new(
                "cold_start_home_not_empty",
                format!("{} already contains files; cold start requires a fresh home", home.display()),
            ));
        }
    } else {
        fs::create_dir_all(home)?;
    }
    Ok(())
}

/// Run `exe host --home <fresh>` and wait for either a clean bounded idle exit
/// or the exact child timeout. The child is never identified by image name.
pub fn run_cold_start(
    exe: &Path,
    home: &Path,
    timeout: Duration,
    log_dir: &Path,
) -> Result<ColdStartReport> {
    if !exe.is_file() {
        return Err(ReleaseError::new("host_binary_missing", exe.display().to_string()));
    }
    fresh_home(home)?;
    fs::create_dir_all(log_dir)?;
    let log_path = log_dir.join(format!("cold-start-{}.stderr.log", now_ms()));
    let log_file = fs::File::create(&log_path)?;

    let mut command = Command::new(exe);
    command
        .arg("host")
        .arg("--home")
        .arg(home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(log_file));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = command
        .spawn()
        .map_err(|e| ReleaseError::new("cold_start_spawn", format!("{}: {e}", exe.display())))?;

    let started = Instant::now();
    let mut state_created = false;
    let mut terminated_by_harness = false;
    let mut exit_code = None;
    loop {
        if !state_created && matches!(classify(home), StateClass::Current) {
            state_created = true;
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                exit_code = status.code();
                break;
            }
            Ok(None) => {}
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(ReleaseError::new("cold_start_wait", e.to_string()));
            }
        }
        if started.elapsed() >= timeout {
            child
                .kill()
                .map_err(|e| ReleaseError::new("cold_start_kill", e.to_string()))?;
            let _ = child.wait();
            terminated_by_harness = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let elapsed_ms = started.elapsed().as_millis();
    if !state_created {
        state_created = matches!(classify(home), StateClass::Current);
    }

    let class_after = classify(home);
    let state_class_after = crate::state::state_class_label(&class_after);
    let facts = if state_created {
        inspect_offline(home).ok()
    } else {
        None
    };
    let state_version = facts
        .as_ref()
        .and_then(|v| v.get("version"))
        .and_then(|v| v.as_u64())
        .map(|v| v as u32);
    let clean_shutdown = facts
        .as_ref()
        .and_then(|v| v.get("clean_shutdown"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let host_epoch_last = facts
        .as_ref()
        .and_then(|v| v.get("host_epoch_last"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let state_file = home.join("state").join("state.json");
    let state_sha256 = if state_file.is_file() { Some(sha256_file(&state_file)?) } else { None };
    let state_bytes = fs::metadata(&state_file).ok().map(|m| m.len());
    let stderr_bytes = fs::read(&log_path).unwrap_or_default();
    let ok = state_created
        && state_version == Some(STATE_VERSION)
        && !terminated_by_harness
        && clean_shutdown
        && exit_code == Some(0);

    Ok(ColdStartReport {
        ok,
        exe: exe.display().to_string(),
        home: home.display().to_string(),
        state_created,
        state_version,
        clean_shutdown,
        host_epoch_last,
        state_sha256,
        state_bytes,
        exit_code,
        terminated_by_harness,
        elapsed_ms,
        stderr_log: log_path.display().to_string(),
        stderr_excerpt: excerpt(&stderr_bytes, 8 * 1024),
        state_class_after,
    })
}

/// Convenience for a copy of an existing synthetic home.
pub fn copy_home(src: &Path, dst: &Path) -> Result<PathBuf> {
    crate::hash::copy_tree(src, dst)?;
    Ok(dst.to_path_buf())
}

/// Read the process-wide idle constants from the host contract without
/// substituting a shorter local grace. These are documentation facts for the
/// utility's report; the actual host owns the timing.
pub const IDLE_GRACE_SECS: u64 = 20;
pub const CLOSING_GRACE_SECS: u64 = 5;
