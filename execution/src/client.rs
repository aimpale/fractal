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
    forward_launch_args(&mut first);
    #[cfg(windows)]
    first.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB);
    #[cfg(windows)]
    {
        let cwd = std::env::current_dir().map_err(|e| format!("host cwd unavailable: {e}"))?;
        let mut spec = fractal_control::process::NativeProcessSpec::new(&exe, cwd);
        spec.args(first.get_args());
        fractal_control::process::spawn_detached(&spec)
            .map_err(|e| format!("cannot start independent host {}: {e}", exe.display()))?;
        return Ok(());
    }
    #[cfg(not(windows))]
    {
        first.spawn().map_err(|e| format!("cannot start host {}: {e}", exe.display()))?;
        Ok(())
    }
}

fn forward_launch_args(command: &mut Command) {
    let args = std::env::args().collect::<Vec<_>>();
    for name in ["--codex-home", "--cwd"] {
        let prefix = format!("{name}=");
        let value = args.iter().enumerate().find_map(|(i, arg)| {
            arg.strip_prefix(&prefix).map(str::to_string)
                .or_else(|| (arg == name).then(|| args.get(i + 1).cloned()).flatten())
        });
        if let Some(value) = value.filter(|v| !v.is_empty()) { command.arg(name).arg(value); }
    }
}
