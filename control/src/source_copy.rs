//! Bounded DB+WAL inspection: SQLite sees only an owned private copy.
//! Adapted from the accepted graph SourcePair helper, without graph/schema code.
//! This rejects changing/unsafe inputs; it does not attest a live SQLite snapshot
//! or defend against hostile same-user filesystem replacement.
use crate::store::{ControlError as MemError, Result};
use rusqlite::{Connection, OpenFlags};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

const MAX_BYTES: u64 = 256 * 1024 * 1024;
const MAX_TIME: Duration = Duration::from_secs(10);
const COPY_NAME: &str = "source.db";

fn refused(message: &str) -> MemError { MemError::Io(message.into()) }

fn reject_alias_chain(path: &Path) -> std::io::Result<()> {
    let absolute = if path.is_absolute() { path.to_path_buf() } else { std::env::current_dir()?.join(path) };
    for component in absolute.ancestors() {
        let metadata = match fs::symlink_metadata(component) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        #[cfg(windows)]
        let reparse = { use std::os::windows::fs::MetadataExt; metadata.file_attributes() & 0x400 != 0 };
        #[cfg(not(windows))]
        let reparse = false;
        if metadata.file_type().is_symlink() || reparse { return Err(std::io::Error::other("aliased source path is unsupported")); }
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
struct Stamp { identity: (u64, u64), bytes: u64, modified: SystemTime }

fn stamp(file: &File) -> std::io::Result<Stamp> {
    let metadata = file.metadata()?;
    if !metadata.is_file() { return Err(std::io::Error::other("source is not regular")); }
    #[cfg(unix)]
    let identity = {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 { return Err(std::io::Error::other("hardlinked source")); }
        (metadata.dev(), metadata.ino())
    };
    #[cfg(windows)]
    let identity = windows::identity(file)?;
    #[cfg(not(any(unix, windows)))]
    let identity = return Err(std::io::Error::other("file identity is unsupported"));
    Ok(Stamp { identity, bytes: metadata.len(), modified: metadata.modified()? })
}

pub(crate) fn identity(file: &File) -> Result<(u64, u64)> { Ok(stamp(file)?.identity) }

pub(crate) fn same_file(file: &File, path: &Path) -> Result<bool> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() { return Ok(false); }
    Ok(identity(file)? == identity(&File::open(path)?)?)
}

struct SourceFile { path: PathBuf, file: File, stamp: Stamp, digest: Option<Vec<u8>> }

impl SourceFile {
    fn open(path: PathBuf) -> Result<Option<Self>> {
        reject_alias_chain(&path)?;
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_symlink() => return Err(refused("symlink source is unsupported")),
            Ok(_) => {},
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        }
        let file = File::open(&path)?;
        let stamp = stamp(&file)?;
        Ok(Some(Self { path, file, stamp, digest: None }))
    }

    fn read(&mut self, out: Option<&Path>, started: Instant) -> Result<Vec<u8>> {
        let mut output = out.map(|path| fs::OpenOptions::new().write(true).create_new(true).open(path)).transpose()?;
        self.file.seek(SeekFrom::Start(0))?;
        let mut digest = Sha256::new();
        let mut bytes = 0_u64;
        let mut chunk = [0_u8; 128 * 1024];
        loop {
            if started.elapsed() > MAX_TIME { return Err(refused("preflight time budget exceeded")); }
            let read = self.file.read(&mut chunk)?;
            if read == 0 { break; }
            bytes = bytes.saturating_add(read as u64);
            if bytes > self.stamp.bytes || bytes > MAX_BYTES { return Err(refused("source grew during bounded preflight")); }
            digest.update(&chunk[..read]);
            if let Some(output) = output.as_mut() { output.write_all(&chunk[..read])?; }
        }
        if bytes != self.stamp.bytes { return Err(refused("source size changed during preflight")); }
        Ok(digest.finalize().to_vec())
    }

    fn verify(&mut self, started: Instant) -> Result<()> {
        reject_alias_chain(&self.path)?;
        if stamp(&self.file)? != self.stamp || stamp(&File::open(&self.path)?)? != self.stamp {
            return Err(refused("source identity/size changed during preflight"));
        }
        let actual = self.read(None, started)?;
        if self.digest.as_ref().is_some_and(|digest| digest != &actual) {
            return Err(refused("source bytes changed during preflight"));
        }
        if stamp(&self.file)? != self.stamp || stamp(&File::open(&self.path)?)? != self.stamp {
            return Err(refused("source changed while its bytes were verified"));
        }
        Ok(())
    }
}

pub(crate) struct SourcePair {
    db: Option<SourceFile>, wal: Option<SourceFile>,
    db_path: PathBuf, wal_path: PathBuf, started: Instant,
}

impl SourcePair {
    pub(crate) fn connection(&mut self) -> Result<OwnedConnection> {
        if self.empty() { return Err(refused("inspection requires an existing database")); }
        let mut builder = tempfile::Builder::new();
        builder.prefix("fractal-control-observer-");
        #[cfg(unix)] {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o700));
        }
        let scratch = builder.tempdir()?;
        #[cfg(windows)] windows::make_private(scratch.path())?;
        for (source, name) in [(&mut self.db, COPY_NAME), (&mut self.wal, "source.db-wal")] {
            if let Some(source) = source {
                source.digest = Some(source.read(Some(&scratch.path().join(name)), self.started)?);
            }
        }
        self.verify()?;
        let mut conn = Connection::open_with_flags(scratch.path().join(COPY_NAME), OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
        conn.busy_timeout(Duration::from_millis(250))?;
        let started = self.started;
        conn.progress_handler(1000, Some(move || started.elapsed() > MAX_TIME))?;
        self.verify()?;
        Ok(OwnedConnection { conn:Some(conn), scratch:Some(scratch) })
    }
    pub(crate) fn open(path: &Path, started: Instant) -> Result<Self> {
        let db = SourceFile::open(path.to_path_buf())?;
        let wal_path = PathBuf::from(format!("{}-wal", path.display()));
        let wal = SourceFile::open(wal_path.clone())?;
        let pair = Self { db, wal, db_path: path.to_path_buf(), wal_path, started };
        if pair.bytes() > MAX_BYTES { return Err(refused("preflight DB+WAL exceeds 256 MiB")); }
        if pair.empty() && pair.wal.is_some() { return Err(refused("WAL without a nonempty database")); }
        match fs::symlink_metadata(format!("{}-journal", path.display())) {
            Ok(_) => return Err(refused("rollback journal requires separate recovery; original not opened by SQLite")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {},
            Err(error) => return Err(error.into()),
        }
        Ok(pair)
    }

    pub(crate) fn bytes(&self) -> u64 {
        self.db.as_ref().map_or(0, |file| file.stamp.bytes)
            .saturating_add(self.wal.as_ref().map_or(0, |file| file.stamp.bytes))
    }
    pub(crate) fn empty(&self) -> bool { self.db.as_ref().is_none_or(|file| file.stamp.bytes == 0) }
    pub(crate) fn db_identity(&self) -> Result<(u64, u64)> {
        self.db.as_ref().map(|file| file.stamp.identity).ok_or_else(|| refused("database is absent"))
    }
    pub(crate) fn db_hash(&self) -> Option<String> {
        self.db.as_ref()?.digest.as_ref().map(|digest|
            digest.iter().map(|byte| format!("{byte:02x}")).collect())
    }

    pub(crate) fn verify(&mut self) -> Result<()> {
        for file in [&mut self.db, &mut self.wal].into_iter().flatten() { file.verify(self.started)?; }
        for (absent, path) in [(self.db.is_none(), &self.db_path), (self.wal.is_none(), &self.wal_path)] {
            if absent { match fs::symlink_metadata(path) {
                Ok(_) => return Err(refused("source DB/WAL appeared during preflight")),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {},
                Err(error) => return Err(error.into()),
            }}
        }
        for file in [&self.db, &self.wal].into_iter().flatten() {
            if stamp(&File::open(&file.path)?)? != file.stamp {
                return Err(refused("source pair changed during final validation"));
            }
        }
        Ok(())
    }

    pub(crate) fn inspect<T>(&mut self, writable: bool,
        reader: impl FnOnce(&Connection, &Path) -> Result<T>) -> Result<T> {
        if self.empty() { return Err(refused("inspection requires an existing nonempty database")); }
        let mut builder = tempfile::Builder::new();
        builder.prefix("fractal-control-preflight-");
        #[cfg(unix)] {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o700));
        }
        let scratch = builder.tempdir()?;
        let result = (|| {
            #[cfg(windows)] windows::make_private(scratch.path())?;
            for (source, name) in [(&mut self.db, COPY_NAME), (&mut self.wal, "source.db-wal")] {
                if let Some(source) = source {
                    source.digest = Some(source.read(Some(&scratch.path().join(name)), self.started)?);
                }
            }
            self.verify()?;
            let flags = if writable { OpenFlags::SQLITE_OPEN_READ_WRITE } else { OpenFlags::SQLITE_OPEN_READ_ONLY };
            let mut conn = Connection::open_with_flags(scratch.path().join(COPY_NAME), flags | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
            conn.busy_timeout(Duration::from_millis(250))?;
            let started = self.started;
            conn.progress_handler(1000, Some(move || started.elapsed() > MAX_TIME))?;
            let value = reader(&conn, &scratch.path().join(COPY_NAME))?;
            drop(conn);
            self.verify()?;
            Ok(value)
        })();
        let path = scratch.path().to_path_buf();
        if let Err(error) = scratch.close() {
            return Err(MemError::Io(format!("owned preflight cleanup pending at {}: {error}", path.display())));
        }
        result
    }
}

pub(crate) struct OwnedConnection { conn: Option<Connection>, scratch: Option<tempfile::TempDir> }
impl OwnedConnection {
    pub(crate) fn live(conn: Connection) -> Self { Self { conn:Some(conn), scratch:None } }
}
impl std::ops::Deref for OwnedConnection {
    type Target = Connection;
    fn deref(&self) -> &Connection { self.conn.as_ref().unwrap() }
}
impl std::ops::DerefMut for OwnedConnection {
    fn deref_mut(&mut self) -> &mut Connection { self.conn.as_mut().unwrap() }
}
impl Drop for OwnedConnection {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            if let Err((conn, _error)) = conn.close() {
                drop(conn);
                eprintln!("control observer connection cleanup failed; owned-copy cleanup will be attempted");
            }
        }
        if let Some(scratch) = self.scratch.take() {
            let path = scratch.path().to_path_buf();
            if let Err(error) = scratch.close() {
                eprintln!("control observer owned-copy cleanup pending at {}: {error}", path.display());
            }
        }
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::ffi::c_void;
    use std::os::windows::{ffi::OsStrExt, io::AsRawHandle};
    type Handle = *mut c_void;
    #[repr(C)] #[derive(Default)]
    struct Info { attributes: u32, times: [u32; 6], volume: u32,
        size_high: u32, size_low: u32, links: u32, index_high: u32, index_low: u32 }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandle(handle: Handle, info: *mut Info) -> i32;
        fn GetCurrentProcess() -> Handle;
        fn CloseHandle(handle: Handle) -> i32;
        fn LocalFree(memory: Handle) -> Handle;
    }
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn OpenProcessToken(process: Handle, access: u32, token: *mut Handle) -> i32;
        fn GetTokenInformation(token: Handle, class: u32, buffer: Handle, size: u32, needed: *mut u32) -> i32;
        fn ConvertSidToStringSidW(sid: Handle, text: *mut *mut u16) -> i32;
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(text: *const u16, revision: u32, descriptor: *mut Handle, size: *mut u32) -> i32;
        fn GetSecurityDescriptorDacl(descriptor: Handle, present: *mut i32, acl: *mut Handle, defaulted: *mut i32) -> i32;
        fn SetNamedSecurityInfoW(path: *mut u16, kind: u32, flags: u32, owner: Handle, group: Handle, acl: Handle, sacl: Handle) -> u32;
    }
    pub(super) fn identity(file: &File) -> std::io::Result<(u64, u64)> {
        let mut info = Info::default();
        // SAFETY: retained live handle and documented 52-byte file-info ABI.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        if info.attributes & 0x410 != 0 || info.links != 1 {
            return Err(std::io::Error::other("reparse, directory or hardlinked source"));
        }
        Ok((info.volume as u64, (u64::from(info.index_high) << 32) | u64::from(info.index_low)))
    }
    pub(super) fn make_private(path: &Path) -> std::io::Result<()> {
        let mut token: Handle = std::ptr::null_mut();
        // SAFETY: out pointer is valid; TOKEN_QUERY only, no token mutation.
        if unsafe { OpenProcessToken(GetCurrentProcess(), 8, &mut token) } == 0 { return Err(std::io::Error::last_os_error()); }
        let result = (|| {
            let mut needed = 0;
            unsafe { GetTokenInformation(token, 1, std::ptr::null_mut(), 0, &mut needed); }
            if needed == 0 || needed > 65536 { return Err(std::io::Error::other("token user size unavailable")); }
            let mut buffer = vec![0_u64; (needed as usize + 7) / 8];
            // TOKEN_USER starts with a SID pointer; u64 storage supplies alignment.
            if unsafe { GetTokenInformation(token, 1, buffer.as_mut_ptr().cast(), needed, &mut needed) } == 0 {
                return Err(std::io::Error::last_os_error());
            }
            let sid = unsafe { *(buffer.as_ptr().cast::<Handle>()) };
            let mut text: *mut u16 = std::ptr::null_mut();
            if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 { return Err(std::io::Error::last_os_error()); }
            let mut length = 0;
            while length < 256 && unsafe { *text.add(length) } != 0 { length += 1; }
            let sid_text = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, length) });
            unsafe { LocalFree(text.cast()); }
            let sddl: Vec<u16> = format!("D:P(A;OICI;FA;;;{sid_text})").encode_utf16().chain(Some(0)).collect();
            let mut descriptor: Handle = std::ptr::null_mut();
            if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), 1, &mut descriptor, std::ptr::null_mut()) } == 0 {
                return Err(std::io::Error::last_os_error());
            }
            let mut present = 0; let mut defaulted = 0; let mut acl: Handle = std::ptr::null_mut();
            let got = unsafe { GetSecurityDescriptorDacl(descriptor, &mut present, &mut acl, &mut defaulted) };
            let mut wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
            let code = if got != 0 && present != 0 && !acl.is_null() {
                // SE_FILE_OBJECT; protected DACL, inheritable to SQLite sidecars.
                unsafe { SetNamedSecurityInfoW(wide.as_mut_ptr(), 1, 4 | 0x8000_0000,
                    std::ptr::null_mut(), std::ptr::null_mut(), acl, std::ptr::null_mut()) }
            } else { 1338 };
            unsafe { LocalFree(descriptor); }
            if code != 0 { return Err(std::io::Error::from_raw_os_error(code as i32)); }
            Ok(())
        })();
        unsafe { CloseHandle(token); }
        result
    }
}
