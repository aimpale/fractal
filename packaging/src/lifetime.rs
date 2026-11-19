//! Last-client lifetime evidence.
//!
//! The host and one real IPC client run in this process so the test can attach
//! under the same security boundary. A live client is held past the host's
//! 20-second idle grace; only after the client drops does the host enter
//! Closing and exit. The caller must run this in a dedicated process because a
//! refused attach leaves the in-process host thread until process exit.

use crate::error::{ReleaseError, Result};
use crate::hash::sha256_file;
use fractal_execution::host::{self, HostOptions};
use fractal_execution::ipc::Client;
use fractal_execution::store;
use fractal_execution::STATE_VERSION;
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Serialize)]
pub struct LifetimeReport {
    pub ok: bool,
    pub home: String,
    pub client_attached: bool,
    pub client_snapshot_ok: bool,
    pub held_ms: u128,
    pub exit_after_release_ms: u128,
    pub clean_shutdown: bool,
    pub host_epoch_last: u64,
    pub state_version: Option<u32>,
    pub state_sha256: Option<String>,
    pub state_bytes: Option<u64>,
    pub host_result: String,
}

fn fresh_home(home: &Path) -> Result<()> {
    if home.exists() {
        if !home.is_dir() {
            return Err(ReleaseError::new("home_not_directory", home.display().to_string()));
        }
        if fs::read_dir(home)?.next().is_some() {
            return Err(ReleaseError::new(
                "lifetime_home_not_empty",
                format!("{} already contains files", home.display()),
            ));
        }
    } else {
        fs::create_dir_all(home)?;
    }
    Ok(())
}

fn host_result_label(result: &std::result::Result<(), String>) -> String {
    match result {
        Ok(()) => "ok".into(),
        Err(error) => format!("error: {error}"),
    }
}

/// Start the real host, attach one real client, hold it across the idle grace,
/// drop it, and require a clean host exit.
pub fn run_last_client(
    home: &PathBuf,
    cwd: &Path,
    hold: Duration,
    attach_timeout: Duration,
    exit_timeout: Duration,
) -> Result<LifetimeReport> {
    fresh_home(home)?;
    let host_home = home.clone();
    let host_cwd = cwd.to_path_buf();
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("release-last-client-host".into())
        .spawn(move || {
            let result = host::run(HostOptions {
                home: host_home,
                cwd: Some(host_cwd),
                recovery_grace: Duration::from_secs(30),
            });
            let _ = tx.send(result);
        })
        .map_err(|e| ReleaseError::new("host_thread_spawn", e.to_string()))?;

    let attach_deadline = Instant::now() + attach_timeout;
    let mut last_attach_error = String::new();
    let mut client = None;
    while Instant::now() < attach_deadline {
        match Client::attach(home, "release-last-client") {
            Ok(attached) => {
                client = Some(attached);
                break;
            }
            Err(error) => {
                last_attach_error = error.to_string();
            }
        }
        match rx.try_recv() {
            Ok(result) => {
                return Err(ReleaseError::new(
                    "host_exited_before_client",
                    format!("host result: {}; attach: {last_attach_error}", host_result_label(&result)),
                ));
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                return Err(ReleaseError::new(
                    "host_thread_lost",
                    format!("host thread ended before attach: {last_attach_error}"),
                ));
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let Some(client) = client else {
        return Err(ReleaseError::new(
            "live_attach_unavailable",
            format!("no client could attach within {attach_timeout:?}: {last_attach_error}"),
        ));
    };

    let snapshot = client
        .snapshot()
        .map_err(|e| ReleaseError::new("client_snapshot_failed", e.to_string()))?;
    let client_snapshot_ok = snapshot.receipt.outcome == "accepted";

    let held_start = Instant::now();
    while held_start.elapsed() < hold {
        match rx.try_recv() {
            Ok(result) => {
                return Err(ReleaseError::new(
                    "host_exited_with_client_attached",
                    format!("host result: {}", host_result_label(&result)),
                ));
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                return Err(ReleaseError::new(
                    "host_thread_lost_with_client_attached",
                    "host thread ended while its client was attached",
                ));
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let held_ms = held_start.elapsed().as_millis();
    drop(client);
    let released = Instant::now();
    let host_outcome = rx.recv_timeout(exit_timeout).map_err(|_| {
        ReleaseError::new(
            "host_did_not_exit_after_last_client",
            format!("no host exit within {exit_timeout:?} after the last client dropped"),
        )
    })?;
    let exit_after_release_ms = released.elapsed().as_millis();
    let host_result = host_result_label(&host_outcome);
    host_outcome.map_err(|e| ReleaseError::new("host_failed", e))?;

    let facts = store::inspect_offline(home)
        .map_err(|e| ReleaseError::new("state_unreadable_after_exit", e.to_string()))?;
    let version = facts.get("version").and_then(|v| v.as_u64()).map(|v| v as u32);
    let clean_shutdown = facts
        .get("clean_shutdown")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let host_epoch_last = facts
        .get("host_epoch_last")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let state_file = home.join("state").join("state.json");
    let state_sha256 = if state_file.is_file() { Some(sha256_file(&state_file)?) } else { None };
    let state_bytes = fs::metadata(&state_file).ok().map(|m| m.len());
    if !client_snapshot_ok {
        return Err(ReleaseError::new(
            "client_snapshot_not_accepted",
            "the attached client did not receive an accepted snapshot",
        ));
    }
    if version != Some(STATE_VERSION) {
        return Err(ReleaseError::new(
            "state_version_after_exit",
            format!("state version {version:?}, expected {STATE_VERSION}"),
        ));
    }
    if !clean_shutdown {
        return Err(ReleaseError::new(
            "shutdown_not_clean",
            "host exited after the last client but clean_shutdown is false",
        ));
    }
    Ok(LifetimeReport {
        ok: true,
        home: home.display().to_string(),
        client_attached: true,
        client_snapshot_ok,
        held_ms,
        exit_after_release_ms,
        clean_shutdown,
        host_epoch_last,
        state_version: version,
        state_sha256,
        state_bytes,
        host_result,
    })
}
