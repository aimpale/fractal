//! Documented Win32 launch: explicit image/stdio/environment, suspended child,
//! private job assignment, then the owned primary thread's ResumeThread.

use super::{NativeProcessSpec, NativeStdin, NativeStdout, NativeStderr, ProcessError};
use std::cmp::Ordering;
use std::ffi::{OsStr, OsString, c_void};
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::mem::{size_of, size_of_val};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::ExitStatusExt;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HANDLE, GetLastError, SetHandleInformation, CloseHandle,
    HANDLE_FLAG_INHERIT, ERROR_BROKEN_PIPE,
    WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::Globalization::CompareStringOrdinal;
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::Environment::{GetEnvironmentStringsW, FreeEnvironmentStringsW};
use windows_sys::Win32::System::JobObjects::{CreateJobObjectW, SetInformationJobObject,
    AssignProcessToJobObject, TerminateJobObject, JobObjectExtendedLimitInformation,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    QueryInformationJobObject, JobObjectBasicAccountingInformation, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::Threading::{CreateProcessW,
    InitializeProcThreadAttributeList, UpdateProcThreadAttribute, DeleteProcThreadAttributeList,
    ResumeThread, GetExitCodeProcess, TerminateProcess, WaitForSingleObject,
    STARTUPINFOEXW, PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
    STARTF_USESTDHANDLES, CREATE_SUSPENDED, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT,
    EXTENDED_STARTUPINFO_PRESENT};
use windows_sys::Win32::System::Threading::{DETACHED_PROCESS, CREATE_NEW_PROCESS_GROUP, CREATE_BREAKAWAY_FROM_JOB};

fn raw(handle: &OwnedHandle) -> HANDLE { handle.as_raw_handle() }
fn os_error(stage: &'static str) -> ProcessError {
    ProcessError::Os(format!("{stage} failed (OS code {})", unsafe { GetLastError() }))
}
fn wide(value: &OsStr) -> Result<Vec<u16>, ProcessError> {
    let mut out: Vec<u16> = value.encode_wide().collect();
    if out.contains(&0) { return Err(ProcessError::Os("native string contains NUL".into())); }
    out.push(0); Ok(out)
}
fn quote_arg(value: &OsStr) -> Result<Vec<u16>, ProcessError> {
    let units: Vec<u16> = value.encode_wide().collect();
    if units.contains(&0) { return Err(ProcessError::Os("native argument contains NUL".into())); }
    let mut out = vec![34];
    let mut slashes = 0usize;
    for unit in units {
        if unit == 92 { slashes += 1; continue; }
        if unit == 34 {
            out.extend(std::iter::repeat_n(92, slashes * 2 + 1));
        } else { out.extend(std::iter::repeat_n(92, slashes)); }
        out.push(unit); slashes = 0;
    }
    out.extend(std::iter::repeat_n(92, slashes * 2)); out.push(34); Ok(out)
}
fn batch_arg(value: &OsStr) -> Result<Vec<u16>, ProcessError> {
    let units: Vec<u16> = value.encode_wide().collect();
    // Cmd expands percent/delayed variables even inside quotes. Task content
    // therefore never belongs here. Unsupported shell-sensitive config fails
    // before process creation, rather than applying guessed shell escaping.
    if units.iter().any(|u| *u < 32 || [34, 37, 33, 38, 124, 60, 62, 94].contains(u))
        || units.last() == Some(&92) {
        return Err(ProcessError::Os("batch configuration argument requires unsupported shell syntax".into()));
    }
    let mut out = vec![34]; out.extend(units); out.push(34); Ok(out)
}

fn system_exe(name: &str) -> Result<PathBuf, ProcessError> {
    let mut buf = vec![0u16; 32768];
    let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n == 0 || n >= buf.len() { return Err(os_error("GetSystemDirectoryW")); }
    Ok(PathBuf::from(OsString::from_wide(&buf[..n])).join(name))
}
fn command_line(spec: &NativeProcessSpec) -> Result<(PathBuf, Vec<u16>), ProcessError> {
    if !spec.program.is_absolute() || !spec.program.is_file() {
        return Err(ProcessError::Os("native program must be an existing absolute image or batch path".into()));
    }
    if !spec.cwd.is_absolute() || !spec.cwd.is_dir() {
        return Err(ProcessError::Os("native cwd must be an existing absolute directory".into()));
    }
    let ext = spec.program.extension().and_then(OsStr::to_str).unwrap_or("").to_ascii_lowercase();
    let (image, mut line, limit) = match ext.as_str() {
        "cmd" | "bat" => {
            let image = system_exe("cmd.exe")?;
            let mut line = quote_arg(image.as_os_str())?;
            line.extend(" /D /V:OFF /S /C \"".encode_utf16());
            line.extend(batch_arg(spec.program.as_os_str())?);
            for arg in &spec.args { line.push(32); line.extend(batch_arg(arg)?); }
            line.push(34);
            (image, line, 8191)
        }
        "exe" => {
            let mut line = quote_arg(spec.program.as_os_str())?;
            for arg in &spec.args { line.push(32); line.extend(quote_arg(arg)?); }
            (spec.program.clone(), line, 32767)
        }
        _ => return Err(ProcessError::Os("native image type is unsupported".into())),
    };
    line.push(0);
    if line.len() > limit { return Err(ProcessError::Os("native command line exceeds supported size".into())); }
    Ok((image, line))
}

type EnvRow = (Vec<u16>, Vec<u16>);
fn env_cmp(a: &[u16], b: &[u16]) -> Result<Ordering, ProcessError> {
    if a.len() > i32::MAX as usize || b.len() > i32::MAX as usize {
        return Err(ProcessError::Os("native environment key exceeds supported size".into()));
    }
    match unsafe { CompareStringOrdinal(a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32, 1) } {
        1 => Ok(Ordering::Less), 2 => Ok(Ordering::Equal), 3 => Ok(Ordering::Greater),
        _ => Err(os_error("CompareStringOrdinal")),
    }
}
fn inherited_env() -> Result<Vec<EnvRow>, ProcessError> {
    struct EnvStrings(*mut u16);
    impl Drop for EnvStrings {
        fn drop(&mut self) { unsafe { FreeEnvironmentStringsW(self.0); } }
    }
    let block = EnvStrings(unsafe { GetEnvironmentStringsW() });
    if block.0.is_null() { return Err(os_error("GetEnvironmentStringsW")); }
    let mut rows = Vec::new();
    let mut offset = 0usize;
    while unsafe { *block.0.add(offset) } != 0 {
        let start = offset;
        while unsafe { *block.0.add(offset) } != 0 {
            offset += 1;
            if offset > 16 * 1024 * 1024 { return Err(ProcessError::Os("native environment exceeds supported size".into())); }
        }
        let entry = unsafe { std::slice::from_raw_parts(block.0.add(start), offset - start) };
        // Preserve Win32's hidden =C: drive-directory entries too.
        let key_start = usize::from(entry.first() == Some(&61));
        let split = entry[key_start..].iter().position(|u| *u == 61)
            .map(|v| v + key_start)
            .ok_or_else(|| ProcessError::Os("invalid inherited environment entry".into()))?;
        rows.push((entry[..split].to_vec(), entry[split+1..].to_vec()));
        offset += 1;
    }
    Ok(rows)
}
fn environment(spec: &NativeProcessSpec) -> Result<Option<Vec<u16>>, ProcessError> {
    if spec.inherit_env && spec.env.is_empty() { return Ok(None); }
    let mut rows = if spec.inherit_env { inherited_env()? } else { Vec::new() };
    for (key, value) in &spec.env {
        let key: Vec<u16> = key.encode_wide().collect();
        if key.is_empty() || key.iter().any(|u| *u == 0 || *u == 61) {
            return Err(ProcessError::Os("invalid native environment override key".into()));
        }
        let mut index = 0;
        while index < rows.len() {
            if env_cmp(&rows[index].0, &key)? == Ordering::Equal { rows.remove(index); }
            else { index += 1; }
        }
        if let Some(value) = value {
            let value: Vec<u16> = value.encode_wide().collect();
            if value.contains(&0) { return Err(ProcessError::Os("native environment value contains NUL".into())); }
            rows.push((key, value));
        }
    }
    // The inherited block is already sorted; inserting the few per-run
    // overrides with a fallible comparator also handles a nonstandard parent.
    let mut sorted: Vec<EnvRow> = Vec::with_capacity(rows.len());
    for row in rows {
        let mut index = sorted.len();
        while index > 0 && env_cmp(&sorted[index-1].0, &row.0)? == Ordering::Greater { index -= 1; }
        sorted.insert(index, row);
    }
    let mut block = Vec::new();
    for (key, value) in sorted {
        block.extend(key); block.push(61); block.extend(value); block.push(0);
    }
    if block.is_empty() { block.push(0); }
    block.push(0); Ok(Some(block))
}

fn pipe(parent_is_reader: bool) -> Result<(OwnedHandle, OwnedHandle), ProcessError> {
    let mut read = null_mut(); let mut write = null_mut();
    let sa = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: null_mut(), bInheritHandle: 1 };
    if unsafe { CreatePipe(&mut read, &mut write, &sa, 0) } == 0 { return Err(os_error("CreatePipe")); }
    // SAFETY: CreatePipe succeeded and transferred two distinct valid handles.
    let read = unsafe { OwnedHandle::from_raw_handle(read) };
    let write = unsafe { OwnedHandle::from_raw_handle(write) };
    let (parent, child) = if parent_is_reader { (read, write) } else { (write, read) };
    if unsafe { SetHandleInformation(raw(&parent), HANDLE_FLAG_INHERIT, 0) } == 0 {
        return Err(os_error("SetHandleInformation"));
    }
    Ok((parent, child))
}
struct Attributes { _storage: Vec<usize>, ptr: *mut c_void }
impl Attributes {
    fn handles(handles: &[HANDLE]) -> Result<Self, ProcessError> {
        let mut size = 0usize;
        unsafe { InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut size); }
        if size == 0 || size > 1024 * 1024 { return Err(os_error("attribute list sizing")); }
        let mut storage = vec![0usize; size.div_ceil(size_of::<usize>())];
        let ptr = storage.as_mut_ptr().cast::<c_void>();
        if unsafe { InitializeProcThreadAttributeList(ptr, 1, 0, &mut size) } == 0 {
            return Err(os_error("InitializeProcThreadAttributeList"));
        }
        let list = Self { _storage: storage, ptr };
        if unsafe { UpdateProcThreadAttribute(ptr, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
            handles.as_ptr().cast(), size_of_val(handles), null_mut(), null()) } == 0 {
            return Err(os_error("UpdateProcThreadAttribute"));
        }
        Ok(list)
    }
}
impl Drop for Attributes { fn drop(&mut self) { unsafe { DeleteProcThreadAttributeList(self.ptr); } } }
fn job() -> Result<OwnedHandle, ProcessError> {
    let handle = unsafe { CreateJobObjectW(null(), null()) };
    if handle.is_null() { return Err(os_error("CreateJobObjectW")); }
    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if unsafe { SetInformationJobObject(raw(&handle), JobObjectExtendedLimitInformation,
        (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(), size_of_val(&limits) as u32) } == 0 {
        return Err(os_error("SetInformationJobObject"));
    }
    Ok(handle)
}

struct PendingChild<'a> { process: &'a OwnedHandle, job: &'a OwnedHandle, pid: u32, admitted: bool }
impl PendingChild<'_> {
    fn reject(&mut self, stage: &'static str, code: u32) -> ProcessError {
        unsafe { TerminateJobObject(raw(self.job), 1); TerminateProcess(raw(self.process), 1); }
        let cleaned = unsafe { WaitForSingleObject(raw(self.process), 2000) } == WAIT_OBJECT_0;
        ProcessError::AfterCreate { stage, code, pid: self.pid, cleanup_confirmed: cleaned }
    }
}
impl Drop for PendingChild<'_> {
    fn drop(&mut self) {
        if !self.admitted {
            unsafe { TerminateJobObject(raw(self.job), 1); TerminateProcess(raw(self.process), 1); }
        }
    }
}
struct PipeReader(File);
impl Read for PipeReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        match self.0.read(out) {
            Err(e) if e.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) => Ok(0),
            other => other,
        }
    }
}

pub struct OwnedProcess {
    process: OwnedHandle,
    job: OwnedHandle,
    stdin: Option<NativeStdin>,
    stdout: Option<NativeStdout>,
    stderr: Option<NativeStderr>,
    pub pid: u32,
    pub label: String,
}

/// A demand host outlives its viewer and owns its own jobs. Only the selected
/// NUL handle is inherited; the viewer's capture pipes/other inheritable handles
/// cannot keep CLI stdout/stderr open after the CLI exits.
pub fn spawn_detached(spec: &NativeProcessSpec) -> Result<u32, ProcessError> {
    let (_process, pid) = spawn_detached_inner(spec, true)?;
    Ok(pid)
}

fn spawn_detached_inner(spec: &NativeProcessSpec, breakaway: bool) -> Result<(OwnedHandle, u32), ProcessError> {
    let (image, mut line) = command_line(spec)?;
    let image = wide(image.as_os_str())?;
    let cwd = wide(spec.cwd.as_os_str())?;
    let env = environment(spec)?;
    let null_io = OpenOptions::new().read(true).write(true).open("NUL")?;
    let handle = null_io.as_raw_handle();
    if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0 {
        return Err(os_error("host NUL inheritance"));
    }
    let handles = [handle];
    let attributes = Attributes::handles(&handles)?;
    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdInput = handle;
    startup.StartupInfo.hStdOutput = handle;
    startup.StartupInfo.hStdError = handle;
    startup.lpAttributeList = attributes.ptr;
    let mut info = PROCESS_INFORMATION::default();
    let env_ptr = env.as_ref().map(|v| v.as_ptr().cast::<c_void>()).unwrap_or(null());
    if unsafe { CreateProcessW(image.as_ptr(), line.as_mut_ptr(), null(), null(), 1,
        DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | if breakaway { CREATE_BREAKAWAY_FROM_JOB } else { 0 } | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
        env_ptr, cwd.as_ptr(), &startup.StartupInfo, &mut info) } == 0 {
        return Err(os_error("detached host CreateProcessW"));
    }
    // No fallible operation follows successful creation. Closing these process
    // handles deliberately does not terminate the independent host.
    unsafe { CloseHandle(info.hThread); }
    let process = unsafe { OwnedHandle::from_raw_handle(info.hProcess) };
    Ok((process, info.dwProcessId))
}
impl OwnedProcess {
    pub fn spawn(spec: &NativeProcessSpec, label: &str) -> Result<Self, ProcessError> {
        Self::spawn_inner(spec, label, |_, _| Ok(()))
    }
    fn spawn_inner<F>(spec: &NativeProcessSpec, label: &str, before_resume: F) -> Result<Self, ProcessError>
    where F: FnOnce(&OwnedHandle, &OwnedHandle) -> Result<(), u32> {
        let (image, mut line) = command_line(spec)?;
        let image = wide(image.as_os_str())?;
        let cwd = wide(spec.cwd.as_os_str())?;
        let env = environment(spec)?;
        let job = job()?;
        let (stdin_parent, stdin_child) = pipe(false)?;
        let (stdout_parent, stdout_child) = pipe(true)?;
        let (stderr_parent, stderr_child) = pipe(true)?;
        let handles = [raw(&stdin_child), raw(&stdout_child), raw(&stderr_child)];
        let attributes = Attributes::handles(&handles)?;
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = handles[0];
        startup.StartupInfo.hStdOutput = handles[1];
        startup.StartupInfo.hStdError = handles[2];
        startup.lpAttributeList = attributes.ptr;
        let mut info = PROCESS_INFORMATION::default();
        let env_ptr = env.as_ref().map(|v| v.as_ptr().cast::<c_void>()).unwrap_or(null());
        if unsafe { CreateProcessW(image.as_ptr(), line.as_mut_ptr(), null(), null(), 1,
            CREATE_SUSPENDED | CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
            env_ptr, cwd.as_ptr(), &startup.StartupInfo, &mut info) } == 0 {
            return Err(os_error("CreateProcessW"));
        }
        // SAFETY: successful CreateProcessW transfers process and primary
        // thread handles. No reopen-by-PID or guessed thread enumeration.
        let process = unsafe { OwnedHandle::from_raw_handle(info.hProcess) };
        let thread = unsafe { OwnedHandle::from_raw_handle(info.hThread) };
        let mut pending = PendingChild { process: &process, job: &job,
            pid: info.dwProcessId, admitted: false };
        if unsafe { AssignProcessToJobObject(raw(&job), raw(&process)) } == 0 {
            let code = unsafe { GetLastError() };
            return Err(pending.reject("AssignProcessToJobObject", code));
        }
        if let Err(code) = before_resume(&process, &job) {
            return Err(pending.reject("before-resume check", code));
        }
        let previous = unsafe { ResumeThread(raw(&thread)) };
        if previous != 1 {
            let code = if previous == u32::MAX { unsafe { GetLastError() } } else { 0 };
            return Err(pending.reject("ResumeThread state", code));
        }
        pending.admitted = true;
        drop(pending);
        drop(thread);
        // No fallible operation follows ResumeThread. Parent ends are sync
        // File handles, not fabricated ChildStdin/ChildStdout async wrappers.
        Ok(Self { process, job, pid: info.dwProcessId, label: label.to_owned(),
            stdin: Some(Box::new(File::from(stdin_parent))),
            stdout: Some(Box::new(PipeReader(File::from(stdout_parent)))),
            stderr: Some(Box::new(PipeReader(File::from(stderr_parent)))) })
    }
    pub fn take_stdin(&mut self) -> Option<NativeStdin> { self.stdin.take() }
    pub fn take_stdout(&mut self) -> Option<NativeStdout> { self.stdout.take() }
    pub fn take_stderr(&mut self) -> Option<NativeStderr> { self.stderr.take() }
    pub fn try_wait(&mut self) -> Result<Option<ExitStatus>, ProcessError> {
        match unsafe { WaitForSingleObject(raw(&self.process), 0) } {
            WAIT_TIMEOUT => Ok(None),
            WAIT_OBJECT_0 => {
                let mut code = 0;
                if unsafe { GetExitCodeProcess(raw(&self.process), &mut code) } == 0 { return Err(os_error("GetExitCodeProcess")); }
                Ok(Some(ExitStatus::from_raw(code)))
            }
            _ => Err(os_error("WaitForSingleObject")),
        }
    }
    pub fn wait_timeout(&mut self, timeout: Duration) -> Result<Option<ExitStatus>, ProcessError> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(exit) = self.try_wait()? { return Ok(Some(exit)); }
            if Instant::now() >= deadline { return Ok(None); }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    pub fn kill_tree(&mut self) -> Result<(), ProcessError> {
        if unsafe { TerminateJobObject(raw(&self.job), 1) } == 0 { return Err(os_error("TerminateJobObject")); }
        if self.wait_timeout(Duration::from_secs(2))?.is_none() {
            return Err(ProcessError::Os("native termination remains unconfirmed".into()));
        }
        Ok(())
    }
    /// Snapshot of this private job only. Failure is unknown, never zero.
    pub fn active_process_count(&self) -> Result<u32, ProcessError> {
        // SAFETY: this C record contains only integer fields. The owned job
        // handle and correctly-sized writable output remain live for the call.
        let mut info:JOBOBJECT_BASIC_ACCOUNTING_INFORMATION=unsafe {std::mem::zeroed()};
        if unsafe {QueryInformationJobObject(raw(&self.job),JobObjectBasicAccountingInformation,
            (&mut info as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
            size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,null_mut())}==0 {
            return Err(os_error("QueryInformationJobObject"));
        }
        Ok(info.ActiveProcesses)
    }
}
impl Drop for OwnedProcess {
    fn drop(&mut self) {
        // The private job is terminated even when the initial process exited:
        // descendants must not outlive their owner's accepted scope.
        unsafe { TerminateJobObject(raw(&self.job), 1); }
    }
}

pub struct OwnerLease { _file: File, pub name: String }
impl OwnerLease {
    pub fn acquire(home: &Path) -> Result<Self, ProcessError> {
        let home = std::fs::canonicalize(home).map_err(ProcessError::from)?;
        let key = home.as_os_str().to_string_lossy().to_ascii_lowercase();
        let hash = crate::ids::sha256_hex(key.as_bytes());
        let name = format!("FractalControl-home-{}", &hash[..24]);
        // Share-denied file ownership is independent of Windows session-local
        // kernel namespaces and is tied to the filesystem object, not a PID.
        // It is the same cooperating-writer primitive used by the window.
        let file = OpenOptions::new().read(true).write(true).create(true).truncate(false)
            .share_mode(0).open(home.join("owner.lock")).map_err(|e| {
                if matches!(e.raw_os_error(), Some(32 | 33)) {
                    ProcessError::Lease("another cooperating owner holds this home".into())
                } else {
                    ProcessError::Os(format!("owner lease open failed (OS code {:?})", e.raw_os_error()))
                }
            })?;
        Ok(Self { _file: file, name })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use windows_sys::Win32::Foundation::GetHandleInformation;
    use windows_sys::Win32::System::JobObjects::IsProcessInJob;
    use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent};

    #[test]
    fn detached_host_inherits_only_nul_and_releases_parent_capture_handles() {
        let dir = tempfile::tempdir().unwrap();
        let sa = SECURITY_ATTRIBUTES { nLength:size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor:null_mut(), bInheritHandle:1 };
        let event = unsafe { CreateEventW(&sa, 1, 0, null()) };
        assert!(!event.is_null());
        let event = unsafe { OwnedHandle::from_raw_handle(event) };
        let mut spec = child_spec(dir.path(), "inherit_check");
        spec.env("FRACTAL_PROCESS_TEST_EVENT", (raw(&event) as usize).to_string());
        // Cargo's own test job disallows breakaway. Test the exact selected-handle
        // path inside that job; production always requests independent lifetime.
        let (process, _) = spawn_detached_inner(&spec, false).unwrap();
        assert_eq!(unsafe { WaitForSingleObject(raw(&process), 5000) }, WAIT_OBJECT_0);
        assert!(dir.path().join("marker").exists(), "owned child did not run its handle probe");
        assert_eq!(unsafe { WaitForSingleObject(raw(&event), 0) }, WAIT_TIMEOUT,
            "an unlisted inheritable parent handle escaped to the detached host");
    }

    const ENTRY: &str = "process::win::tests::owned_child_entry";
    const MODE: &str = "FRACTAL_PROCESS_TEST_MODE";
    const MARKER: &str = "FRACTAL_PROCESS_TEST_MARKER";
    const PAYLOAD: &str = "FRACTAL_PROCESS_TEST_PAYLOAD";

    #[test]
    fn owned_child_entry() {
        let Ok(mode) = std::env::var(MODE) else { return; };
        let marker = std::env::var_os(MARKER).expect("test marker");
        if mode == "spawn_then_exit" {
            use std::os::windows::process::CommandExt;
            let next_marker = PathBuf::from(&marker).with_extension("grandchild");
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", ENTRY, "--nocapture", "--test-threads=1"])
                .env(MODE, "wait").env(MARKER, next_marker)
                .creation_flags(CREATE_NO_WINDOW).spawn().unwrap();
            std::fs::write(marker, child.id().to_string()).unwrap();
            std::mem::forget(child);
            return;
        }
        if mode == "inherit_check" {
            let handle = std::env::var("FRACTAL_PROCESS_TEST_EVENT").unwrap().parse::<usize>().unwrap();
            unsafe { SetEvent(handle as HANDLE); }
        }
        let value = std::env::var(PAYLOAD).unwrap_or_else(|_| "executed".into());
        std::fs::write(&marker, value.as_bytes()).unwrap();
        if mode == "wait" { std::thread::sleep(Duration::from_secs(25)); }
    }

    fn child_spec(dir: &Path, mode: &str) -> NativeProcessSpec {
        let mut spec = NativeProcessSpec::new(std::env::current_exe().unwrap(), dir);
        spec.args(["--exact", ENTRY, "--nocapture", "--test-threads=1"])
            .env_clear().env(MODE, mode).env(MARKER, dir.join("marker"));
        spec
    }
    fn wait_marker(path: &Path) {
        let end = Instant::now() + Duration::from_secs(5);
        while !path.exists() && Instant::now() < end { std::thread::sleep(Duration::from_millis(10)); }
        assert!(path.exists(), "owned test helper did not become ready");
    }

    #[test]
    fn owned_job_count_observes_a_survivor_after_primary_exit_and_confirmed_cleanup() {
        let dir=tempfile::tempdir().unwrap();
        let mut child=OwnedProcess::spawn(&child_spec(dir.path(),"spawn_then_exit"),"job-count-fixture").unwrap();
        wait_marker(&dir.path().join("marker"));
        assert!(child.wait_timeout(Duration::from_secs(5)).unwrap().is_some());
        assert!(child.active_process_count().unwrap()>0,"a surviving owned child is not an idle/empty job");
        child.kill_tree().unwrap();
        let deadline=Instant::now()+Duration::from_secs(2);
        loop {
            let active=child.active_process_count().unwrap();
            if active==0 {break;}
            assert!(Instant::now()<deadline,"owned descendants did not retire");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn private_job_is_assigned_before_primary_thread_runs() {
        let dir = tempfile::Builder::new().prefix("fractal native π ").tempdir().unwrap();
        let marker = dir.path().join("marker");
        let spec = child_spec(dir.path(), "marker");
        let mut child = OwnedProcess::spawn_inner(&spec, "test", |process, job| {
            let mut belongs = 0;
            assert_ne!(unsafe { IsProcessInJob(raw(process), raw(job), &mut belongs) }, 0);
            assert_ne!(belongs, 0);
            let mut flags = 0;
            assert_ne!(unsafe { GetHandleInformation(raw(job), &mut flags) }, 0);
            assert_eq!(flags & HANDLE_FLAG_INHERIT, 0);
            std::thread::sleep(Duration::from_millis(25));
            assert!(!marker.exists(), "user code ran while the primary thread was suspended");
            Ok(())
        }).unwrap();
        assert!(child.wait_timeout(Duration::from_secs(10)).unwrap().unwrap().success());
        assert_eq!(std::fs::read(marker).unwrap(), b"executed");
    }

    #[test]
    fn rejection_before_resume_reaps_own_suspended_child() {
        let dir = tempfile::tempdir().unwrap();
        let mut observed = None;
        let result = OwnedProcess::spawn_inner(&child_spec(dir.path(), "marker"), "test", |process, _| {
            observed = Some(process.try_clone().unwrap());
            Err(1234)
        });
        let error = match result { Err(error) => error, Ok(_) => panic!("injected rejection admitted child") };
        assert!(matches!(error, ProcessError::AfterCreate { cleanup_confirmed: true, .. }));
        assert!(error.process_was_created());
        assert_eq!(unsafe { WaitForSingleObject(raw(observed.as_ref().unwrap()), 2000) }, WAIT_OBJECT_0);
        assert!(!dir.path().join("marker").exists());
    }

    #[test]
    fn dropping_one_scope_kills_it_and_preserves_another() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let first = OwnedProcess::spawn(&child_spec(a.path(), "wait"), "first").unwrap();
        let observed = first.process.try_clone().unwrap();
        let mut second = OwnedProcess::spawn(&child_spec(b.path(), "wait"), "second").unwrap();
        wait_marker(&a.path().join("marker")); wait_marker(&b.path().join("marker"));
        drop(first);
        assert_eq!(unsafe { WaitForSingleObject(raw(&observed), 3000) }, WAIT_OBJECT_0);
        assert!(second.try_wait().unwrap().is_none());
        second.kill_tree().unwrap();
    }

    #[test]
    fn exited_initial_process_does_not_leave_its_descendant_alive() {
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_QUERY_LIMITED_INFORMATION};
        let dir = tempfile::tempdir().unwrap();
        let mut initial = OwnedProcess::spawn(&child_spec(dir.path(), "spawn_then_exit"), "test").unwrap();
        wait_marker(&dir.path().join("marker"));
        wait_marker(&dir.path().join("marker").with_extension("grandchild"));
        assert!(initial.wait_timeout(Duration::from_secs(5)).unwrap().unwrap().success());
        let pid = std::fs::read_to_string(dir.path().join("marker")).unwrap().parse::<u32>().unwrap();
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        assert!(!handle.is_null());
        let descendant = unsafe { OwnedHandle::from_raw_handle(handle) };
        let mut belongs = 0;
        assert_ne!(unsafe { IsProcessInJob(raw(&descendant), raw(&initial.job), &mut belongs) }, 0);
        assert_ne!(belongs, 0);
        assert_eq!(unsafe { WaitForSingleObject(raw(&descendant), 0) }, WAIT_TIMEOUT);
        drop(initial);
        assert_eq!(unsafe { WaitForSingleObject(raw(&descendant), 3000) }, WAIT_OBJECT_0);
    }

    #[test]
    fn only_selected_stdio_handles_are_inherited() {
        let dir = tempfile::tempdir().unwrap();
        let sa = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: null_mut(), bInheritHandle: 1 };
        let handle = unsafe { CreateEventW(&sa, 1, 0, null()) };
        assert!(!handle.is_null());
        let event = unsafe { OwnedHandle::from_raw_handle(handle) };
        let mut spec = child_spec(dir.path(), "inherit_check");
        spec.env("FRACTAL_PROCESS_TEST_EVENT", (raw(&event) as usize).to_string());
        let mut child = OwnedProcess::spawn(&spec, "test").unwrap();
        assert!(child.wait_timeout(Duration::from_secs(10)).unwrap().unwrap().success());
        assert_eq!(unsafe { WaitForSingleObject(raw(&event), 0) }, WAIT_TIMEOUT,
            "a deliberately inheritable parent event escaped the stdio handle allowlist");
    }

    #[test]
    fn environment_overrides_are_child_only_case_insensitive_and_unicode() {
        let before = std::env::var_os(PAYLOAD);
        let dir = tempfile::tempdir().unwrap();
        let mut spec = child_spec(dir.path(), "marker");
        spec.env("fractal_process_test_payload", "first").env(PAYLOAD, "значение √");
        let mut child = OwnedProcess::spawn(&spec, "test").unwrap();
        assert!(child.wait_timeout(Duration::from_secs(10)).unwrap().unwrap().success());
        assert_eq!(std::fs::read_to_string(dir.path().join("marker")).unwrap(), "значение √");
        assert_eq!(std::env::var_os(PAYLOAD), before);
    }

    #[test]
    fn sync_pipe_io_and_broken_pipe_eof_are_normalized() {
        let dir = tempfile::tempdir().unwrap();
        let mut spec = NativeProcessSpec::new(system_exe("findstr.exe").unwrap(), dir.path());
        spec.arg(".");
        let mut child = OwnedProcess::spawn(&spec, "test").unwrap();
        let mut input = child.take_stdin().unwrap();
        let mut output = child.take_stdout().unwrap();
        let stderr = child.take_stderr().unwrap();
        input.write_all(b"alpha line\r\nbeta line\r\n").unwrap(); drop(input);
        let mut text = String::new(); output.read_to_string(&mut text).unwrap();
        assert!(text.contains("alpha line") && text.contains("beta line"));
        assert!(child.wait_timeout(Duration::from_secs(5)).unwrap().unwrap().success());
        let info = super::super::drain_stderr(stderr, 0).join();
        assert!(info.complete);
    }

    #[test]
    fn batch_with_spaces_runs_and_shell_sensitive_arguments_fail_before_create() {
        let dir = tempfile::Builder::new().prefix("fractal batch π ").tempdir().unwrap();
        let batch = dir.path().join("safe probe.cmd");
        std::fs::write(&batch, b"@echo off\r\n@echo fixture_ok\r\n").unwrap();
        let mut spec = NativeProcessSpec::new(&batch, dir.path());
        let mut child = OwnedProcess::spawn(&spec, "test").unwrap();
        drop(child.take_stdin());
        let mut text = String::new(); child.take_stdout().unwrap().read_to_string(&mut text).unwrap();
        assert!(child.wait_timeout(Duration::from_secs(5)).unwrap().unwrap().success());
        assert!(text.contains("fixture_ok"));
        spec.arg("bad%PATH%");
        let error = match OwnedProcess::spawn(&spec, "test") { Err(e) => e, Ok(_) => panic!("shell expansion accepted") };
        assert!(!error.process_was_created());
        assert!(command_line(&NativeProcessSpec::new("cmd.exe", dir.path())).is_err());
    }

    #[test]
    fn crt_quoting_keeps_empty_quotes_and_trailing_slashes() {
        let text = |s: &str| String::from_utf16(&quote_arg(OsStr::new(s)).unwrap()).unwrap();
        assert_eq!(text(""), "\"\"");
        assert_eq!(text("two words"), "\"two words\"");
        assert_eq!(text("a\"b"), "\"a\\\"b\"");
        assert_eq!(text("C:\\tail\\"), "\"C:\\tail\\\\\"");
    }

    #[test]
    fn owner_existence_lease_releases_with_last_handle() {
        let dir = tempfile::tempdir().unwrap();
        let first = OwnerLease::acquire(dir.path()).unwrap();
        assert!(OwnerLease::acquire(dir.path()).is_err());
        drop(first);
        drop(OwnerLease::acquire(dir.path()).unwrap());
    }
}
