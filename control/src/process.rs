//! OS-level ownership primitives.
//!
//! On Windows the owner holds a named mutex (existence lease) and each native
//! child is created suspended, assigned to its own job object, then resumed.
//! That means a direct child cannot spawn descendants before it is inside the
//! job.  Descendants created later inherit the job.  We never kill a shared
//! daemon or a process we did not create; `kill_tree` terminates only the job
//! owned by this process.

use crate::evidence::{safe_stderr_summary, truncate_utf8};
use std::fmt;
use std::io::Read;
use std::process::ChildStderr;
use std::thread::JoinHandle;

#[derive(Debug)]
pub enum ProcessError {
    Io(String),
    Os(String),
    Lease(String),
}

impl fmt::Display for ProcessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(m) | Self::Os(m) | Self::Lease(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for ProcessError {}

impl From<std::io::Error> for ProcessError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value.to_string())
    }
}

#[derive(Clone, Debug, Default)]
pub struct StderrInfo {
    pub bytes: usize,
    pub summary: Option<String>,
    pub truncated: bool,
}

pub struct StderrDrain {
    handle: JoinHandle<StderrInfo>,
}

impl StderrDrain {
    pub fn spawn(mut stderr: ChildStderr, cap: usize) -> Self {
        let handle = std::thread::spawn(move || {
            let mut total = 0usize;
            let mut tail: Vec<u8> = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                match stderr.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        total += n;
                        tail.extend_from_slice(&buf[..n]);
                        if tail.len() > cap {
                            let drop = tail.len() - cap;
                            tail.drain(..drop);
                        }
                    }
                    Err(_) => break,
                }
            }
            StderrInfo {
                bytes: total,
                summary: if total == 0 {
                    None
                } else {
                    safe_stderr_summary(&tail)
                },
                truncated: total > tail.len(),
            }
        });
        Self { handle }
    }

    pub fn join(self) -> StderrInfo {
        self.handle.join().unwrap_or_default()
    }
}

#[cfg(windows)]
mod win {
    use super::{ProcessError, StderrDrain};
    use std::ffi::c_void;
    use std::os::windows::process::CommandExt;
    use std::path::Path;
    use std::process::{Child, Command, ExitStatus};
    use std::time::{Duration, Instant};

    type Handle = isize;
    type Bool = i32;

    const ERROR_ALREADY_EXISTS: u32 = 183;
    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: u32 = 9;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
    const PROCESS_SET_QUOTA: u32 = 0x0100;
    const PROCESS_TERMINATE: u32 = 0x0001;
    const PROCESS_SUSPEND_RESUME: u32 = 0x0800;
    const CREATE_SUSPENDED: u32 = 0x0000_0004;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    #[repr(C)]
    #[derive(Default)]
    struct JobBasicLimits {
        per_process_user_time: i64,
        per_job_user_time: i64,
        limit_flags: u32,
        minimum_working_set: usize,
        maximum_working_set: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct IoCounters {
        read_operations: u64,
        write_operations: u64,
        other_operations: u64,
        read_bytes: u64,
        write_bytes: u64,
        other_bytes: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    struct JobExtendedLimits {
        basic: JobBasicLimits,
        io: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attrs: *mut c_void, name: *const u16) -> Handle;
        fn SetInformationJobObject(
            job: Handle,
            class: u32,
            info: *const c_void,
            len: u32,
        ) -> Bool;
        fn AssignProcessToJobObject(job: Handle, process: Handle) -> Bool;
        fn TerminateJobObject(job: Handle, exit_code: u32) -> Bool;
        fn OpenProcess(access: u32, inherit: Bool, pid: u32) -> Handle;
        fn CloseHandle(handle: Handle) -> Bool;
        fn CreateMutexW(attrs: *mut c_void, initial: Bool, name: *const u16) -> Handle;
        fn GetLastError() -> u32;
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtResumeProcess(process: Handle) -> i32;
    }

    pub struct Job {
        handle: Handle,
    }

    impl Job {
        pub fn create() -> Result<Self, ProcessError> {
            let handle = unsafe { CreateJobObjectW(std::ptr::null_mut(), std::ptr::null()) };
            if handle == 0 {
                return Err(ProcessError::Os(format!(
                    "CreateJobObjectW failed: {}",
                    unsafe { GetLastError() }
                )));
            }
            let mut limits = JobExtendedLimits::default();
            limits.basic.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = unsafe {
                SetInformationJobObject(
                    handle,
                    JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                    &limits as *const _ as *const c_void,
                    std::mem::size_of::<JobExtendedLimits>() as u32,
                )
            };
            if ok == 0 {
                let err = unsafe { GetLastError() };
                unsafe { CloseHandle(handle) };
                return Err(ProcessError::Os(format!(
                    "SetInformationJobObject failed: {err}"
                )));
            }
            Ok(Self { handle })
        }

        pub fn terminate(&self, exit_code: u32) {
            unsafe {
                TerminateJobObject(self.handle, exit_code);
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }

    pub struct OwnedProcess {
        child: Child,
        job: Job,
        pub pid: u32,
        pub label: String,
        finished: bool,
    }

    impl OwnedProcess {
        /// Spawn suspended, assign to a private job, then resume.  A failure at
        /// any step kills only this child and returns an error; no process is
        /// left running outside the job.
        pub fn spawn(cmd: &mut Command, label: &str) -> Result<Self, ProcessError> {
            cmd.creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW);
            let mut child = cmd.spawn()?;
            let pid = child.id();
            let job = match Job::create() {
                Ok(job) => job,
                Err(e) => {
                    let _ = child.kill();
                    return Err(e);
                }
            };
            let process = unsafe {
                OpenProcess(
                    PROCESS_SET_QUOTA | PROCESS_TERMINATE | PROCESS_SUSPEND_RESUME,
                    0,
                    pid,
                )
            };
            if process == 0 {
                let err = unsafe { GetLastError() };
                let _ = child.kill();
                return Err(ProcessError::Os(format!(
                    "OpenProcess({pid}) failed: {err}"
                )));
            }
            let assigned = unsafe { AssignProcessToJobObject(job.handle, process) };
            if assigned == 0 {
                let err = unsafe { GetLastError() };
                unsafe {
                    CloseHandle(process);
                }
                let _ = child.kill();
                return Err(ProcessError::Os(format!(
                    "AssignProcessToJobObject({pid}) failed: {err} (a nested/unsupported job may be in effect)"
                )));
            }
            let resumed = unsafe { NtResumeProcess(process) };
            unsafe {
                CloseHandle(process);
            }
            if resumed < 0 {
                let _ = child.kill();
                return Err(ProcessError::Os(format!(
                    "NtResumeProcess({pid}) failed: {resumed}"
                )));
            }
            Ok(Self {
                child,
                job,
                pid,
                label: label.to_string(),
                finished: false,
            })
        }

        pub fn take_stdin(&mut self) -> Option<std::process::ChildStdin> {
            self.child.stdin.take()
        }

        pub fn take_stdout(&mut self) -> Option<std::process::ChildStdout> {
            self.child.stdout.take()
        }

        pub fn take_stderr(&mut self) -> Option<std::process::ChildStderr> {
            self.child.stderr.take()
        }

        pub fn try_wait(&mut self) -> Result<Option<ExitStatus>, ProcessError> {
            let result = self.child.try_wait()?;
            if result.is_some() {
                self.finished = true;
            }
            Ok(result)
        }

        pub fn wait_timeout(
            &mut self,
            timeout: Duration,
        ) -> Result<Option<ExitStatus>, ProcessError> {
            let deadline = Instant::now() + timeout;
            loop {
                if let Some(status) = self.try_wait()? {
                    return Ok(Some(status));
                }
                if Instant::now() >= deadline {
                    return Ok(None);
                }
                std::thread::sleep(Duration::from_millis(40));
            }
        }

        pub fn kill_tree(&mut self) -> Result<(), ProcessError> {
            self.job.terminate(1);
            let _ = self.child.kill();
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                match self.child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(25));
                    }
                    _ => break,
                }
            }
            self.finished = true;
            Ok(())
        }
    }

    impl Drop for OwnedProcess {
        fn drop(&mut self) {
            if !self.finished {
                self.job.terminate(1);
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }
    }

    pub struct OwnerLease {
        handle: Handle,
        pub name: String,
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    impl OwnerLease {
        pub fn acquire(home: &Path) -> Result<Self, ProcessError> {
            let canonical = std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
            let key = canonical.to_string_lossy().to_ascii_lowercase();
            let hash = crate::ids::sha256_hex(key.as_bytes());
            let name = format!("Local\\FractalControl-{}", &hash[..24]);
            let name_w = wide(&name);
            let handle = unsafe { CreateMutexW(std::ptr::null_mut(), 0, name_w.as_ptr()) };
            if handle == 0 {
                return Err(ProcessError::Lease(format!(
                    "CreateMutexW failed: {}",
                    unsafe { GetLastError() }
                )));
            }
            if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
                unsafe {
                    CloseHandle(handle);
                }
                return Err(ProcessError::Lease(format!(
                    "another owner already holds {name}"
                )));
            }
            Ok(Self { handle, name })
        }
    }

    impl Drop for OwnerLease {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }

    pub fn drain_stderr(reader: std::process::ChildStderr, cap: usize) -> StderrDrain {
        StderrDrain::spawn(reader, cap)
    }
}

#[cfg(not(windows))]
mod fallback {
    use super::{ProcessError, StderrDrain};
    use std::path::Path;
    use std::process::{Child, Command, ExitStatus};
    use std::time::{Duration, Instant};

    pub struct OwnerLease {
        pub name: String,
    }

    impl OwnerLease {
        pub fn acquire(_home: &Path) -> Result<Self, ProcessError> {
            Err(ProcessError::Lease(
                "this candidate's exclusive owner lease is implemented on Windows only".into(),
            ))
        }
    }

    pub struct OwnedProcess {
        child: Child,
        pub pid: u32,
        pub label: String,
        finished: bool,
    }

    impl OwnedProcess {
        pub fn spawn(cmd: &mut Command, label: &str) -> Result<Self, ProcessError> {
            let child = cmd.spawn()?;
            let pid = child.id();
            Ok(Self {
                child,
                pid,
                label: label.into(),
                finished: false,
            })
        }

        pub fn take_stdin(&mut self) -> Option<std::process::ChildStdin> {
            self.child.stdin.take()
        }

        pub fn take_stdout(&mut self) -> Option<std::process::ChildStdout> {
            self.child.stdout.take()
        }

        pub fn take_stderr(&mut self) -> Option<std::process::ChildStderr> {
            self.child.stderr.take()
        }

        pub fn try_wait(&mut self) -> Result<Option<ExitStatus>, ProcessError> {
            let result = self.child.try_wait()?;
            if result.is_some() {
                self.finished = true;
            }
            Ok(result)
        }

        pub fn wait_timeout(
            &mut self,
            timeout: Duration,
        ) -> Result<Option<ExitStatus>, ProcessError> {
            let deadline = Instant::now() + timeout;
            loop {
                if let Some(status) = self.try_wait()? {
                    return Ok(Some(status));
                }
                if Instant::now() >= deadline {
                    return Ok(None);
                }
                std::thread::sleep(Duration::from_millis(40));
            }
        }

        pub fn kill_tree(&mut self) -> Result<(), ProcessError> {
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.finished = true;
            Ok(())
        }
    }

    pub fn drain_stderr(reader: std::process::ChildStderr, cap: usize) -> StderrDrain {
        StderrDrain::spawn(reader, cap)
    }
}

#[cfg(windows)]
pub use win::{OwnerLease, OwnedProcess, drain_stderr};
#[cfg(not(windows))]
pub use fallback::{OwnerLease, OwnedProcess, drain_stderr};

/// Truncate an in-memory diagnostic without retaining raw native output.
pub fn bounded_diagnostic(text: &str) -> String {
    truncate_utf8(text, 1024)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    use std::process::Command;
    use std::time::Duration;

    #[test]
    fn lease_is_exclusive_and_released_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let first = OwnerLease::acquire(dir.path()).expect("first lease");
        assert!(OwnerLease::acquire(dir.path()).is_err());
        drop(first);
        assert!(OwnerLease::acquire(dir.path()).is_ok());
    }

    #[cfg(windows)]
    #[test]
    fn suspended_child_is_assigned_and_kill_tree_ends_it() {
        let mut cmd = Command::new("cmd.exe");
        cmd.args(["/c", "ping", "-n", "30", "127.0.0.1"]).stdout(std::process::Stdio::null());
        let mut child = OwnedProcess::spawn(&mut cmd, "job-test").expect("spawn owned child");
        std::thread::sleep(Duration::from_millis(400));
        assert!(child.try_wait().unwrap().is_none(), "child should be running");
        child.kill_tree().expect("kill tree");
        let status = child
            .wait_timeout(Duration::from_secs(2))
            .expect("wait");
        assert!(status.is_some(), "owned child must be terminal after kill");
    }
}
