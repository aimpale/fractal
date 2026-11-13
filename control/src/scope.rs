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

pub fn roots_overlap(first: &Path, second: &Path) -> Result<bool, String> {
    let first = folded(&canonical_directory(first)?);
    let second = folded(&canonical_directory(second)?);
    Ok(first.starts_with(&second) || second.starts_with(&first))
}

pub fn separate_home(home: &Path, project: &Path) -> Result<(), String> {
    let home = canonical_directory(home)?;
    let project = canonical_directory(project)?;
    let h = folded(&home); let p = folded(&project);
    if h.starts_with(&p) || p.starts_with(&h) { return Err("authority_project_overlap".into()); }
    inspect_authority(&home, 0, &mut 10_000)?;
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
    let entries = match std::fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) if depth > 0 && error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err("scope_tree_unavailable".into()),
    };
    for entry in entries {
        if *remaining == 0 { return Err("scope_tree_too_large".into()); }
        *remaining -= 1;
        let path = entry.map_err(|_| "scope_entry_unavailable")?.path();
        inspect_project_entry(&path, depth, remaining)?;
    }
    Ok(())
}

fn inspect_project_entry(path: &Path, depth: usize, remaining: &mut usize) -> Result<(), String> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        // An entry removed after enumeration cannot be followed/written. Native
        // atomic writes legitimately do this; other errors remain fail closed.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err("scope_entry_unavailable".into()),
    };
    if is_reparse(&metadata) { return Err("scope_project_reparse_point".into()); }
    if metadata.is_dir() { inspect_tree(path, depth + 1, remaining)?; }
    Ok(())
}

fn inspect_authority(path: &Path, depth: usize, remaining: &mut usize) -> Result<(), String> {
    if depth > 32 { return Err("authority_tree_too_deep".into()); }
    let entries = match std::fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) if depth > 0 && error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err("authority_metadata_unknown".into()),
    };
    for entry in entries {
        if *remaining == 0 { return Err("authority_tree_too_large".into()); }
        *remaining -= 1;
        let path = entry.map_err(|_| "authority_metadata_unknown")?.path();
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err("authority_metadata_unknown".into()),
        };
        if is_reparse(&metadata) { return Err("authority_file_alias".into()); }
        if metadata.is_dir() { inspect_authority(&path, depth + 1, remaining)?; }
        else if link_count(&path)?.is_some_and(|count| count != 1) { return Err("authority_file_hardlink".into()); }
    }
    Ok(())
}

#[cfg(windows)]
fn link_count(path: &Path) -> Result<Option<u32>, String> {
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
    // Metadata-only access also works for the held share-denied writer lease.
    // It grants no read/write access to authority bytes.
    let file = match std::fs::OpenOptions::new().access_mode(0).share_mode(7).open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("authority_metadata_unknown".into()),
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the owned file handle remains live and the output is an ABI-defined
    // metadata record; no file contents are read or retained.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err("authority_metadata_unknown".into());
    }
    Ok(Some(info.nNumberOfLinks))
}
#[cfg(not(windows))]
fn link_count(_: &Path) -> Result<Option<u32>, String> { Err("local_authority_alias_check_unsupported".into()) }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::FilesystemRights;
    #[test]
    fn disappearing_atomic_write_entry_is_not_an_alias_or_authority_failure() {
        let dir = tempfile::tempdir().unwrap();
        let temporary = dir.path().join("summary.json.tmp");
        std::fs::write(&temporary, b"owned output").unwrap();
        let captured = std::fs::read_dir(dir.path()).unwrap().next().unwrap().unwrap().path();
        std::fs::remove_file(&temporary).unwrap();
        assert!(inspect_project_entry(&captured, 0, &mut 10).is_ok());
    }
    #[test]
    #[cfg(windows)]
    fn state_and_memory_authority_hardlinks_are_refused_as_well_as_control_database() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home"); let project = dir.path().join("project");
        std::fs::create_dir(&home).unwrap(); std::fs::create_dir(&project).unwrap();
        for relative in ["state/state.json", "mem/store.db", "command-journal-v1.jsonl"] {
            let path = home.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"owned authority fixture").unwrap();
            let alias = project.join("authority-alias");
            std::fs::hard_link(&path, &alias).unwrap();
            assert_eq!(separate_home(&home, &project).unwrap_err(), "authority_file_hardlink");
            std::fs::remove_file(alias).unwrap();
            assert!(separate_home(&home, &project).is_ok());
        }
    }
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
