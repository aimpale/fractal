//! Handle-checked local files. Directory handles prevent ancestor replacement
//! during each operation. This is a cooperating same-user boundary.
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp { volume: u64, index: u64, links: u64, size: u64, modified: u64, attributes: u32 }

#[cfg(windows)]
fn stamp(file: &File) -> std::io::Result<Stamp> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the owned handle and ABI-defined output remain live for this call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(Stamp { volume: info.dwVolumeSerialNumber as u64,
        index: (info.nFileIndexHigh as u64) << 32 | info.nFileIndexLow as u64,
        links: info.nNumberOfLinks as u64,
        size: (info.nFileSizeHigh as u64) << 32 | info.nFileSizeLow as u64,
        modified: (info.ftLastWriteTime.dwHighDateTime as u64) << 32 | info.ftLastWriteTime.dwLowDateTime as u64,
        attributes: info.dwFileAttributes })
}
#[cfg(unix)]
fn stamp(file: &File) -> std::io::Result<Stamp> {
    use std::os::unix::fs::MetadataExt;
    let m = file.metadata()?;
    Ok(Stamp { volume:m.dev(), index:m.ino(), links:m.nlink(), size:m.len(),
        modified:m.mtime_nsec() as u64 ^ m.mtime() as u64, attributes:0 })
}
#[cfg(not(any(windows, unix)))]
fn stamp(_: &File) -> std::io::Result<Stamp> { Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "file identity unsupported")) }

fn reparse(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)] { use std::os::windows::fs::MetadataExt; metadata.file_attributes() & 0x400 != 0 }
    #[cfg(not(windows))] { metadata.file_type().is_symlink() }
}
fn local_absolute(path: &Path) -> std::io::Result<()> {
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::CurDir | Component::ParentDir)) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "an absolute path without parent components is required"));
    }
    #[cfg(windows)] {
        use std::path::Prefix;
        if !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))) {
            return Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "only local disk files are supported"));
        }
    }
    Ok(())
}
fn metadata_handle(path: &Path, directory: bool) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    #[cfg(windows)] {
        use std::os::windows::fs::OpenOptionsExt;
        options.access_mode(0).share_mode(1 | 2).custom_flags(0x0020_0000 | if directory {0x0200_0000} else {0});
    }
    #[cfg(not(windows))] { let _=directory; options.read(true); }
    options.open(path)
}
/// Hold every existing directory, without enumerating any parent directory.
fn ancestors(directory: &Path, create: bool) -> std::io::Result<Vec<File>> {
    local_absolute(directory)?;
    let mut current = PathBuf::new();
    let mut held = Vec::new();
    for component in directory.components() {
        current.push(component.as_os_str());
        if matches!(component, Component::Prefix(_)) { continue; }
        if !current.has_root() { continue; }
        let metadata = match fs::symlink_metadata(&current) {
            Ok(value) => value,
            Err(error) if create && error.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(&current)?;
                fs::symlink_metadata(&current)?
            }
            Err(error) => return Err(error),
        };
        if !metadata.is_dir() || reparse(&metadata) {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "owned ancestor is a link, reparse point, or non-directory"));
        }
        let handle = metadata_handle(&current, true)?;
        let actual = handle.metadata()?;
        if !actual.is_dir() || reparse(&actual) {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "opened ancestor is not a regular directory"));
        }
        held.push(handle);
    }
    Ok(held)
}
fn regular_stamp(file: &File) -> std::io::Result<Stamp> {
    let metadata = file.metadata()?;
    let value = stamp(file)?;
    if !metadata.is_file() || reparse(&metadata) || value.attributes & 0x400 != 0 || value.links != 1 {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "regular single-link file required"));
    }
    Ok(value)
}
pub fn read(path: &Path, limit: usize) -> std::io::Result<Vec<u8>> {
    read_mode(path,limit,false)
}
/// Authority snapshots are atomically replaced by their writer. Keep the opened
/// version readable without denying the writer its leaf rename.
pub fn read_snapshot(path:&Path,limit:usize)->std::io::Result<Vec<u8>> {
    read_mode(path,limit,true)
}
fn read_mode(path:&Path,limit:usize,share_replace:bool)->std::io::Result<Vec<u8>> {
    local_absolute(path)?;
    let parent = path.parent().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "file has no parent"))?;
    let _held = ancestors(parent, false)?;
    let named = fs::symlink_metadata(path)?;
    if !named.is_file() || reparse(&named) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "regular file required; links and reparse points are refused"));
    }
    let before_handle = if share_replace {
        let mut options=OpenOptions::new();
        #[cfg(windows)] { use std::os::windows::fs::OpenOptionsExt; options.access_mode(0).share_mode(7).custom_flags(0x0020_0000); }
        #[cfg(not(windows))] {options.read(true);}
        options.open(path)?
    } else {metadata_handle(path, false)?};
    let before = regular_stamp(&before_handle)?;
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)] { use std::os::windows::fs::OpenOptionsExt; options.share_mode(if share_replace {7}else{1}).custom_flags(0x0020_0000); }
    let mut file = options.open(path)?;
    let opened = regular_stamp(&file)?;
    if (before.volume,before.index) != (opened.volume,opened.index) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "file identity changed before read"));
    }
    let length = limit.checked_add(1).ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid read limit"))?;
    let mut bytes = vec![0; length];
    let mut used = 0;
    while used < length {
        match file.read(&mut bytes[used..]) {
            Ok(0) => break,
            Ok(count) => used += count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    if used > limit { return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "read exceeded byte limit")); }
    if regular_stamp(&file)? != opened { return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "file changed during read")); }
    bytes.truncate(used);
    Ok(bytes)
}
pub fn create_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    local_absolute(path)?;
    let _held = ancestors(path.parent().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput,"stage has no parent"))?, true)?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(windows)] { use std::os::windows::fs::OpenOptionsExt; options.share_mode(1).custom_flags(0x0020_0000); }
    let mut file = options.open(path)?;
    let created=regular_stamp(&file)?;
    let result=(|| { file.write_all(bytes)?; file.sync_all()?; regular_stamp(&file)?; Ok(()) })();
    if result.is_err() {
        drop(file);
        if let Ok(check)=metadata_handle(path,false) {
            let same=stamp(&check).is_ok_and(|s| (s.volume,s.index)==(created.volume,created.index));
            drop(check);
            if same { let _=fs::remove_file(path); }
        }
    }
    result
}
pub fn directory(path: &Path, create: bool) -> std::io::Result<PathBuf> {
    let _held = ancestors(path, create)?;
    fs::canonicalize(path)
}
pub fn delete(path: &Path, selected_source: &Path) -> std::io::Result<()> {
    local_absolute(path)?;
    let _held = ancestors(path.parent().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput,"stage has no parent"))?, false)?;
    let file = metadata_handle(path, false)?;
    let identity = regular_stamp(&file)?;
    if let Ok(source) = metadata_handle(selected_source, false) {
        let other = stamp(&source)?;
        if (identity.volume,identity.index) == (other.volume,other.index) {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput,"selected source cannot be deleted"));
        }
    }
    drop(file);
    // The single host writer owns stage names; parent handles remain held.
    // Re-check identity after dropping the leaf's delete-sharing lock.
    let check = metadata_handle(path, false)?;
    let actual = regular_stamp(&check)?;
    if (identity.volume,identity.index) != (actual.volume,actual.index) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData,"stage identity changed before delete"));
    }
    drop(check);
    fs::remove_file(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn captured_read_is_bounded_and_hardlink_alias_is_refused() {
        let root=tempfile::tempdir().unwrap(); let file=root.path().join("one");
        fs::write(&file,b"abcdef").unwrap();
        assert!(read(&file,3).is_err()); assert_eq!(read(&file,6).unwrap(),b"abcdef");
        let alias=root.path().join("two"); fs::hard_link(&file,&alias).unwrap();
        assert!(read(&alias,6).is_err()); assert!(delete(&alias,&file).is_err());
        assert_eq!(fs::read(&file).unwrap(),b"abcdef");
    }
    #[test]
    fn owned_snapshot_read_is_bounded_and_refuses_a_hardlink_alias() {
        let root=tempfile::tempdir().unwrap(); let file=root.path().join("state.json");
        fs::write(&file,b"v1").unwrap();
        assert_eq!(read_snapshot(&file,2).unwrap(),b"v1");
        assert!(read_snapshot(&file,1).is_err());
        let alias=root.path().join("state-alias"); fs::hard_link(&file,&alias).unwrap();
        assert!(read_snapshot(&alias,2).is_err());
    }
    #[test]
    fn stage_create_never_truncates_an_existing_file() {
        let root=tempfile::tempdir().unwrap(); let file=root.path().join("stage/file");
        create_new(&file,b"keep").unwrap(); assert!(create_new(&file,b"replace").is_err());
        assert_eq!(read(&file,20).unwrap(),b"keep"); assert!(delete(&file,&file).is_err());
        delete(&file,&root.path().join("source-not-there")).unwrap(); assert!(!file.exists());
    }

    #[test]
    #[cfg(windows)]
    fn ancestor_junction_cannot_read_write_or_delete_an_external_owned_fixture() {
        use std::os::windows::process::CommandExt;
        let root=tempfile::tempdir().unwrap();
        let outside=root.path().join("external-fixture");fs::create_dir(&outside).unwrap();
        let sentinel=outside.join("sentinel");fs::write(&sentinel,b"keep external bytes").unwrap();
        let alias=root.path().join("alias");
        let quote=|p:&Path|p.to_string_lossy().replace('\'',"''");
        let command=format!("New-Item -ItemType Junction -Path '{}' -Target '{}' -ErrorAction Stop | Out-Null",quote(&alias),quote(&outside));
        let status=std::process::Command::new("powershell.exe").args(["-NoProfile","-NonInteractive","-Command",&command])
            .creation_flags(0x08000000).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().unwrap();
        assert!(status.success(),"owned junction fixture could not be created; no false passed gate");
        assert!(read(&alias.join("sentinel"),100).is_err());
        assert!(delete(&alias.join("sentinel"),&root.path().join("selected-source")).is_err());
        assert!(create_new(&alias.join("new-stage"),b"must not appear").is_err());
        assert_eq!(fs::read(&sentinel).unwrap(),b"keep external bytes");
        assert!(!outside.join("new-stage").exists());
        fs::remove_dir(&alias).unwrap();
    }
}
