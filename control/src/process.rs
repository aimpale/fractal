//! Explicit native process specifications and OS-owned lifetime.
//!
//! Task content travels over stdin, never through a shell command string.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::{Read, Write};
use std::path::PathBuf;
#[cfg(not(windows))]
use std::path::Path;
use std::sync::{Arc, atomic::{AtomicUsize, Ordering}, mpsc::{self, Receiver}};
use std::thread::JoinHandle;
use std::time::Duration;

pub type NativeStdin = Box<dyn Write + Send>;
pub type NativeStdout = Box<dyn Read + Send>;
pub type NativeStderr = Box<dyn Read + Send>;

#[derive(Clone)]
pub struct NativeProcessSpec {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub cwd: PathBuf,
    pub inherit_env: bool,
    pub env: Vec<(OsString, Option<OsString>)>,
}
impl fmt::Debug for NativeProcessSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeProcessSpec").field("argument_count", &self.args.len())
            .field("inherit_env", &self.inherit_env).field("environment_override_count", &self.env.len()).finish()
    }
}

impl NativeProcessSpec {
    pub fn new(program: impl Into<PathBuf>, cwd: impl Into<PathBuf>) -> Self {
        Self { program: program.into(), cwd: cwd.into(), args: Vec::new(),
            inherit_env: true, env: Vec::new() }
    }
    pub fn arg(&mut self, value: impl AsRef<OsStr>) -> &mut Self {
        self.args.push(value.as_ref().to_owned()); self
    }
    pub fn args<I, S>(&mut self, values: I) -> &mut Self
    where I: IntoIterator<Item = S>, S: AsRef<OsStr> {
        self.args.extend(values.into_iter().map(|v| v.as_ref().to_owned())); self
    }
    pub fn env(&mut self, key: impl AsRef<OsStr>, value: impl AsRef<OsStr>) -> &mut Self {
        self.env.push((key.as_ref().to_owned(), Some(value.as_ref().to_owned()))); self
    }
    pub fn env_remove(&mut self, key: impl AsRef<OsStr>) -> &mut Self {
        self.env.push((key.as_ref().to_owned(), None)); self
    }
    pub fn env_clear(&mut self) -> &mut Self { self.inherit_env = false; self }
}

#[derive(Debug)]
pub enum ProcessError {
    Io(String),
    Os(String),
    Lease(String),
    /// A process object existed. Its initial thread was not admitted by this
    /// launcher; callers must not report that no process was ever created.
    AfterCreate { stage: &'static str, code: u32, pid: u32, cleanup_confirmed: bool },
}

impl ProcessError {
    pub fn process_was_created(&self) -> bool { matches!(self, Self::AfterCreate { .. }) }
}
impl fmt::Display for ProcessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(s) | Self::Os(s) | Self::Lease(s) => f.write_str(s),
            Self::AfterCreate { stage, code, pid, cleanup_confirmed } =>
                write!(f, "native child {pid}: {stage} failed (OS code {code}); cleanup_confirmed={cleanup_confirmed}"),
        }
    }
}
impl std::error::Error for ProcessError {}
impl From<std::io::Error> for ProcessError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(format!("native I/O failed (OS code {:?}, kind {:?})", e.raw_os_error(), e.kind()))
    }
}

#[derive(Clone, Debug, Default)]
pub struct StderrInfo {
    pub bytes: usize,
    pub summary: Option<String>,
    pub truncated: bool,
    pub complete: bool,
}
pub struct StderrDrain {
    handle: JoinHandle<()>,
    result: Receiver<StderrInfo>,
    bytes: Arc<AtomicUsize>,
}
impl StderrDrain {
    pub fn spawn(mut stderr: NativeStderr, _cap: usize) -> Self {
        let (tx, result) = mpsc::sync_channel(1);
        let bytes = Arc::new(AtomicUsize::new(0));
        let count = bytes.clone();
        let handle = std::thread::spawn(move || {
            let mut total = 0usize;
            let mut buf = [0u8; 4096];
            let mut failed = false;
            loop {
                match stderr.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => { total = total.saturating_add(n); count.store(total, Ordering::Relaxed); }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => { failed = true; break; }
                }
            }
            let info = StderrInfo { bytes: total,
                summary: if failed { Some("native stderr read failed; details excluded".into()) }
                    else if total > 0 { Some("native service output; details excluded".into()) }
                    else { None },
                // No source text is retained, including text without secret keywords.
                truncated: total > 0, complete: !failed };
            let _ = tx.send(info);
        });
        Self { handle, result, bytes }
    }
    pub fn join(self) -> StderrInfo { self.join_with_timeout(Duration::from_millis(500)) }
    fn join_with_timeout(self, timeout: Duration) -> StderrInfo {
        match self.result.recv_timeout(timeout) {
            Ok(info) => { let _ = self.handle.join(); info }
            Err(_) => StderrInfo { bytes: self.bytes.load(Ordering::Relaxed),
                summary: Some("native stderr drain incomplete; details excluded".into()),
                truncated: true, complete: false },
        }
        // A timed-out reader is detached. Dropping its owned native process
        // closes the private job and unblocks inherited pipe writers; never
        // wait for this reader before allowing process cleanup to occur.
    }
}
pub fn drain_stderr(reader: NativeStderr, cap: usize) -> StderrDrain {
    StderrDrain::spawn(reader, cap)
}

#[cfg(windows)]
#[path = "win_spawn.rs"]
mod win;
#[cfg(windows)]
pub use win::{OwnedProcess, OwnerLease, spawn_detached};

#[cfg(not(windows))]
mod unsupported {
    use super::*;
    use std::process::ExitStatus;
    use std::time::Duration;
    pub struct OwnerLease { pub name: String }
    impl OwnerLease {
        pub fn acquire(_: &Path) -> Result<Self, ProcessError> {
            Err(ProcessError::Lease("exclusive owner is supported on Windows only".into()))
        }
    }
    pub struct OwnedProcess { pub pid: u32, pub label: String }
    impl OwnedProcess {
        pub fn spawn(_: &NativeProcessSpec, _: &str) -> Result<Self, ProcessError> {
            Err(ProcessError::Os("owned native launch is supported on Windows only".into()))
        }
        pub fn take_stdin(&mut self) -> Option<NativeStdin> { None }
        pub fn take_stdout(&mut self) -> Option<NativeStdout> { None }
        pub fn take_stderr(&mut self) -> Option<NativeStderr> { None }
        pub fn try_wait(&mut self) -> Result<Option<ExitStatus>, ProcessError> {
            Err(ProcessError::Os("native process is unavailable".into()))
        }
        pub fn wait_timeout(&mut self, _: Duration) -> Result<Option<ExitStatus>, ProcessError> { self.try_wait() }
        pub fn kill_tree(&mut self) -> Result<(), ProcessError> {
            Err(ProcessError::Os("owned native process is unavailable".into()))
        }
        pub fn active_process_count(&self) -> Result<u32, ProcessError> {
            Err(ProcessError::Os("owned job observation is unsupported".into()))
        }
    }
}
#[cfg(not(windows))]
pub use unsupported::{OwnedProcess, OwnerLease};

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stderr_does_not_retain_unlabelled_secret() {
        let info = drain_stderr(Box::new(std::io::Cursor::new(b"CANARY_9354\n".to_vec())), 4096).join();
        assert_eq!(info.bytes, 12);
        assert!(info.complete);
        assert!(!info.summary.as_deref().unwrap().contains("CANARY_9354"));
    }
    #[test]
    fn incomplete_drain_does_not_hold_process_cleanup() {
        use std::sync::{Condvar, Mutex};
        struct Gate(Arc<(Mutex<bool>, Condvar)>);
        impl Read for Gate {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                let (lock, ready) = &*self.0;
                let mut released = lock.lock().unwrap();
                while !*released { released = ready.wait(released).unwrap(); }
                Ok(0)
            }
        }
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let drain = drain_stderr(Box::new(Gate(gate.clone())), 0);
        let info = drain.join_with_timeout(Duration::from_millis(15));
        assert!(!info.complete);
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
    }
}
