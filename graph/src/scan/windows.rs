//! Windows reads are checked on the opened object, before any source bytes.
//! Directory handles deny write/delete while a recursive visit is active, so
//! an already checked descendant cannot be replaced by a junction mid-visit.
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle};
use std::path::Path;
use crate::policy::{denied_component, Policy};

const REPARSE: u32 = 0x400;
const DIRECTORY: u32 = 0x10;
const OPEN_REPARSE: u32 = 0x0020_0000;
const BACKUP_SEMANTICS: u32 = 0x0200_0000;

#[repr(C)]
#[derive(Default)]
struct FileInfo {
    attributes: u32,
    times: [u32; 6],
    volume: u32,
    size_high: u32,
    size_low: u32,
    links: u32,
    index_high: u32,
    index_low: u32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetFileInformationByHandle(handle: *mut std::ffi::c_void, info: *mut FileInfo) -> i32;
    fn GetFinalPathNameByHandleW(handle: *mut std::ffi::c_void, buffer: *mut u16, size: u32, flags: u32) -> u32;
}

fn denied() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "opened object is outside the allowed source boundary")
}

fn open_object(path: &Path, directory: bool) -> io::Result<(File, std::path::PathBuf)> {
    let mut options = OpenOptions::new();
    // Directory share mode prevents rename/reparse replacement; children remain
    // editable. File bytes are read through this same checked, bounded handle.
    options.read(true).share_mode(if directory { 1 } else { 3 })
        .custom_flags(OPEN_REPARSE | if directory { BACKUP_SEMANTICS } else { 0 });
    let file = options.open(path)?;
    let mut info = FileInfo::default();
    // SAFETY: the File owns a live handle and info has the documented Win32 ABI.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.attributes & REPARSE != 0 || (info.attributes & DIRECTORY != 0) != directory
        || (!directory && info.links != 1) {
        return Err(denied());
    }
    let mut buffer = vec![0u16; 512];
    let final_path = loop {
        // SAFETY: buffer is writable for its length; the handle is live. No
        // source bytes are read by this metadata query.
        let length = unsafe { GetFinalPathNameByHandleW(file.as_raw_handle(), buffer.as_mut_ptr(), buffer.len() as u32, 0) };
        if length == 0 { return Err(io::Error::last_os_error()); }
        if length as usize >= buffer.len() {
            if length > 32768 { return Err(denied()); }
            buffer.resize(length as usize + 1, 0);
            continue;
        }
        buffer.truncate(length as usize);
        break super::strip_verbatim(std::path::PathBuf::from(OsString::from_wide(&buffer)));
    };
    if crate::policy::protected_namespace(&final_path) { return Err(denied()); }
    Ok((file, final_path))
}

pub(super) fn open_control(path: &Path) -> io::Result<File> {
    let (file, final_path) = open_object(path, false)?;
    if crate::policy::is_denied_file_name(&final_path.file_name().unwrap_or_default().to_string_lossy()) {
        return Err(denied());
    }
    Ok(file)
}

pub(super) fn open_checked(root: &Path, path: &Path, policy: &Policy, directory: bool) -> io::Result<File> {
    let (file, final_path) = open_object(path, directory)?;
    let root_key = super::path_key(root);
    let final_key = super::path_key(&final_path);
    if final_key != root_key && !final_key.starts_with(&(root_key + "/")) { return Err(denied()); }
    let relative: std::path::PathBuf = final_path.components().skip(root.components().count())
        .map(|component| component.as_os_str()).collect();
    let relative = relative.to_string_lossy().replace('\\', "/");
    if denied_component(&relative, directory) || policy.is_denied_path(&relative, directory) {
        return Err(denied());
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn directory_guard_blocks_replacement_but_allows_child_edits() {
        assert_eq!(std::mem::size_of::<FileInfo>(), 52);
        let temp = tempfile::tempdir().unwrap();
        let root = super::super::canonical_plain(temp.path()).unwrap();
        let child = root.join("child"); fs::create_dir(&child).unwrap();
        let policy = Policy::for_root(&root);
        let guard = open_checked(&root, &child, &policy, true).unwrap();
        fs::write(child.join("normal.rs"), "pub fn edited() {}\n").unwrap();
        assert!(fs::rename(&child, root.join("replaced")).is_err());
        drop(guard);
        fs::rename(&child, root.join("replaced")).unwrap();
    }

    #[test]
    fn hardlink_alias_and_outside_handle_are_rejected_before_reading() {
        let temp = tempfile::tempdir().unwrap();
        let root = super::super::canonical_plain(temp.path()).unwrap();
        let other = tempfile::tempdir().unwrap();
        let outside = other.path().join("synthetic.rs");
        fs::write(&outside, "SYNTHETIC_OUTSIDE_CANARY").unwrap();
        let policy = Policy::for_root(&root);
        assert!(open_checked(&root, &outside, &policy, false).is_err());
        fs::hard_link(&outside, root.join("linked.rs")).unwrap();
        assert!(open_checked(&root, &root.join("linked.rs"), &policy, false).is_err());
    }
}
