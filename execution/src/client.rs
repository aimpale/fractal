//! Demand-host launch and attach.

use crate::ipc::{canonical_home, Client};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const DETACHED_PROCESS: u32 = 0x0000_0008;
#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
#[cfg(windows)]
const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;

/// Attach to the live host or spawn one detached from any viewer-owned
/// kill-on-close job. Native children are then owned by the host, not the GUI.
pub fn ensure_host(home: &Path, role: &str) -> Result<Client, String> {
    let home = canonical_home(home).map_err(|e| format!("authority home cannot be opened: {e}"))?;
    if let Ok(client) = Client::attach(&home, role) {
        return Ok(client);
    }
    spawn_host(&home)?;
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut last = String::new();
    while Instant::now() < deadline {
        match Client::attach(&home, role) {
            Ok(client) => return Ok(client),
            Err(e) => last = e.to_string(),
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    Err(format!(
        "demand host did not publish its endpoint within 20s: {last}; home={}",
        home.display()
    ))
}

pub fn host_executable() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("FRACTAL_HOST_EXE") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Ok(path);
        }
        return Err(format!("FRACTAL_HOST_EXE is not a file: {}", path.display()));
    }
    let current = std::env::current_exe().map_err(|e| format!("current exe unavailable: {e}"))?;
    let stem = current
        .file_stem()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if stem == "fractal" {
        return Ok(current);
    }
    if let Some(parent) = current.parent() {
        let sibling = parent.join("fractal.exe");
        if sibling.is_file() {
            return Ok(sibling);
        }
    }
    Err("fractal.exe host binary not found next to this viewer; set FRACTAL_HOST_EXE".into())
}

fn spawn_host(home: &Path) -> Result<(), String> {
    let exe = host_executable()?;
    let mut first = Command::new(&exe);
    first
        .arg("host")
        .arg("--home")
        .arg(home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    first.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB);
    #[cfg(windows)]
    {
        match first.spawn() {
            Ok(_) => return Ok(()),
            Err(e) if e.raw_os_error() == Some(5) => {
                // Some host jobs disallow breakaway. The detached process is
                // still not a viewer-owned kill-on-close child; if the job itself
                // forbids detach, this fallback surfaces the platform limit.
                let mut second = Command::new(&exe);
                second
                    .arg("host")
                    .arg("--home")
                    .arg(home)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
                second.spawn().map_err(|e| format!("cannot start host {}: {e}", exe.display()))?;
                return Ok(());
            }
            Err(e) => return Err(format!("cannot start host {}: {e}", exe.display())),
        }
    }
    #[cfg(not(windows))]
    {
        first.spawn().map_err(|e| format!("cannot start host {}: {e}", exe.display()))?;
        Ok(())
    }
}
