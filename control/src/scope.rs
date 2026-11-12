//! Conservative local filesystem admission. This is a structural protection for
//! authority files, not a replacement for each native CLI's permission engine.
use crate::model::ExecutionPolicy;
use std::path::{Path, PathBuf};

pub fn canonical_directory(path: &Path) -> Result<PathBuf, String> {
    let metadata = std::fs::symlink_metadata(path).map_err(|_| "scope_directory_unavailable")?;
    if !metadata.is_dir() || is_reparse(&metadata) { return Err("scope_reparse_or_nondirectory".into()); }
    std::fs::canonicalize(path).map_err(|_| "scope_canonicalization_failed".into())
}

fn is_reparse(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)] {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))] { metadata.file_type().is_symlink() }
}

fn folded(path: &Path) -> Vec<String> {
    // Conservative over-denial on case-sensitive directories is safe. Canonical
    // paths are obtained from the filesystem before component comparison.
    path.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect()
}

pub fn separate_home(home: &Path, project: &Path) -> Result<(), String> {
    let home = canonical_directory(home)?;
    let project = canonical_directory(project)?;
    let h = folded(&home); let p = folded(&project);
    if h.starts_with(&p) || p.starts_with(&h) { return Err("authority_project_overlap".into()); }
    for file in ["control.db", "control.db-wal", "control.db-shm"] {
        let file = home.join(file);
        match std::fs::symlink_metadata(&file) {
            Ok(metadata) => {
                if is_reparse(&metadata) || !metadata.is_file() { return Err("authority_file_alias".into()); }
                if link_count(&file)? != 1 { return Err("authority_file_hardlink".into()); }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err("authority_metadata_unknown".into()),
        }
    }
    Ok(())
}

pub fn admit(home: &Path, policy: &ExecutionPolicy, primary_cwd: &Path, worker_cwd: &Path) -> Result<(), String> {
    let project = canonical_directory(Path::new(&policy.project_root))?;
    if canonical_directory(primary_cwd)? != project || canonical_directory(worker_cwd)? != project {
        return Err("cwd_does_not_match_grant".into());
    }
    separate_home(home, &project)?;
    // Do not follow project junctions/symlinks. This bounded first implementation
    // rejects such projects instead of claiming they are safely writable.
    let mut remaining = 10_000usize;
    inspect_tree(&project, 0, &mut remaining)?;
    Ok(())
}

fn inspect_tree(path: &Path, depth: usize, remaining: &mut usize) -> Result<(), String> {
    if depth > 32 { return Err("scope_tree_too_deep".into()); }
    for entry in std::fs::read_dir(path).map_err(|_| "scope_tree_unavailable")? {
        if *remaining == 0 { return Err("scope_tree_too_large".into()); }
        *remaining -= 1;
        let path = entry.map_err(|_| "scope_entry_unavailable")?.path();
        let metadata = std::fs::symlink_metadata(&path).map_err(|_| "scope_entry_unavailable")?;
        if is_reparse(&metadata) { return Err("scope_project_reparse_point".into()); }
        if metadata.is_dir() { inspect_tree(&path, depth + 1, remaining)?; }
    }
    Ok(())
}

#[cfg(windows)]
fn link_count(path: &Path) -> Result<u32, String> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
    let file = std::fs::File::open(path).map_err(|_| "authority_metadata_unknown")?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the owned file handle remains live and the output is an ABI-defined
    // metadata record; no file contents are read or retained.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err("authority_metadata_unknown".into());
    }
    Ok(info.nNumberOfLinks)
}
#[cfg(not(windows))]
fn link_count(_: &Path) -> Result<u32, String> { Err("local_authority_alias_check_unsupported".into()) }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::FilesystemRights;
    #[test]
    fn authority_inside_project_and_cwd_substitution_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project"); std::fs::create_dir(&project).unwrap();
        let inside = project.join("home"); std::fs::create_dir(&inside).unwrap();
        assert!(separate_home(&inside, &project).is_err());
        let home = dir.path().join("home"); std::fs::create_dir(&home).unwrap();
        let policy = ExecutionPolicy { project_root: canonical_directory(&project).unwrap().to_string_lossy().into(), filesystem: FilesystemRights::WorkspaceWrite };
        assert!(admit(&home, &policy, &home, &project).is_err());
        assert!(admit(&home, &policy, &project, &project).is_ok());
    }
    #[test]
    #[cfg(windows)]
    fn authority_hardlink_in_project_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home"); let project = dir.path().join("project");
        std::fs::create_dir(&home).unwrap(); std::fs::create_dir(&project).unwrap();
        std::fs::write(home.join("control.db"), b"fixture").unwrap();
        std::fs::hard_link(home.join("control.db"), project.join("alias")).unwrap();
        assert_eq!(separate_home(&home, &project).unwrap_err(), "authority_file_hardlink");
    }
    #[test]
    #[cfg(windows)]
    fn junction_to_authority_is_rejected_without_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home"); let project = dir.path().join("project");
        std::fs::create_dir(&home).unwrap(); std::fs::create_dir(&project).unwrap();
        let link = project.join("junction");
        let status = std::process::Command::new("cmd.exe").args(["/D", "/C", "mklink", "/J"])
            .arg(&link).arg(&home).stdout(std::process::Stdio::null()).status().unwrap();
        assert!(status.success(), "owned junction fixture must be available");
        let policy = ExecutionPolicy { project_root: canonical_directory(&project).unwrap().to_string_lossy().into(), filesystem: FilesystemRights::WorkspaceWrite };
        let result = admit(&home, &policy, &project, &project);
        // Remove the junction itself, preserving its explicit owned target.
        std::fs::remove_dir(&link).unwrap();
        assert_eq!(result.unwrap_err(), "scope_project_reparse_point");
        assert!(home.is_dir());
    }
}
