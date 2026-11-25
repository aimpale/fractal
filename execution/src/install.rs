//! Installation-relative discovery for the shipped run.
//!
//! The product must run from an arbitrary installation directory, not from the
//! development tree. Runtime paths are resolved in this order:
//!
//! 1. an explicit environment setting (`FRACTAL_*`),
//! 2. a path relative to the installation root (`FRACTAL_INSTALL_ROOT`, else
//!    the directory of the running executable),
//! 3. the ordinary per-user location (`%USERPROFILE%`) for user data only.
//!
//! Nothing here embeds a developer checkout path. A missing runtime setting is
//! reported by the owner (`DshConfig::validate`) instead of being silently
//! replaced with a machine-specific development path.

use std::path::{Path, PathBuf};

pub const INSTALL_ROOT_ENV: &str = "FRACTAL_INSTALL_ROOT";
pub const RESOURCE_DIR_ENV: &str = "FRACTAL_RESOURCE_DIR";

/// Explicit installation root, else the directory holding the running
/// executable. The packaged layout puts the version directory above `bin`, so
/// callers that need the version root use [`version_root`].
pub fn install_root() -> Option<PathBuf> {
    nonempty(std::env::var_os(INSTALL_ROOT_ENV)).map(PathBuf::from).or_else(|| {
        std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf))
    })
}

/// The version directory for the packaged layout (`<version>/bin/<exe>`), else
/// the installation root itself.
pub fn version_root() -> Option<PathBuf> {
    let root = install_root()?;
    let is_bin = root.file_name().is_some_and(|name| name.eq_ignore_ascii_case("bin"));
    Some(if is_bin { root.parent().map(Path::to_path_buf).unwrap_or(root) } else { root })
}

/// Candidate resource directories for one root. Explicit override first, then
/// the packaged `resources/` and source-resource (`src/`) layouts.
pub fn resource_dirs_for(root: &Path, override_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(dir) = override_dir {
        if !dir.as_os_str().is_empty() {
            dirs.push(dir.to_path_buf());
        }
    }
    dirs.push(root.join("resources"));
    dirs.push(root.join("src"));
    dirs.push(root.join("resources").join("native"));
    dirs
}

pub fn resource_dirs() -> Vec<PathBuf> {
    let override_dir = nonempty(std::env::var_os(RESOURCE_DIR_ENV)).map(PathBuf::from);
    match version_root() {
        Some(root) => resource_dirs_for(&root, override_dir.as_deref()),
        None => override_dir.into_iter().collect(),
    }
}

/// Find a shipped resource by its installation-relative name.
pub fn find_resource(relative: &str) -> Option<PathBuf> {
    find_resource_in(&resource_dirs(), relative)
}

pub fn find_resource_in(dirs: &[PathBuf], relative: &str) -> Option<PathBuf> {
    dirs.iter().map(|dir| dir.join(relative)).find(|path| path.is_file())
}

/// Find a shipped directory (for example a self-contained `dsh-home`).
pub fn find_dir(relative: &str) -> Option<PathBuf> {
    find_dir_in(&resource_dirs(), relative)
}

pub fn find_dir_in(dirs: &[PathBuf], relative: &str) -> Option<PathBuf> {
    dirs.iter().map(|dir| dir.join(relative)).find(|path| path.is_dir())
}

/// Search `PATH` (with `PATHEXT`) for an executable. No machine-specific
/// install path is assumed.
pub fn find_executable(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let has_extension = Path::new(name).extension().is_some();
    let extensions: Vec<String> = if has_extension {
        vec![String::new()]
    } else {
        std::env::var_os("PATHEXT")
            .map(|value| {
                value
                    .to_string_lossy()
                    .split(';')
                    .filter(|ext| !ext.is_empty())
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .filter(|exts| !exts.is_empty())
            .unwrap_or_else(|| vec![".EXE".into(), ".CMD".into(), ".BAT".into()])
    };
    for dir in std::env::split_paths(&path) {
        for ext in &extensions {
            let candidate = dir.join(format!("{name}{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Ordinary per-user home for user-owned data (profiles, Workbench homes).
/// This is user data, not a development-tree location.
pub fn user_home() -> Option<PathBuf> {
    nonempty(std::env::var_os("USERPROFILE"))
        .or_else(|| nonempty(std::env::var_os("HOME")))
        .map(PathBuf::from)
}

fn nonempty(value: Option<std::ffi::OsString>) -> Option<std::ffi::OsString> {
    value.filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resource_directories_cover_packaged_and_source_layouts_without_dev_paths() {
        let root = Path::new("Q:/versions/candidate");
        let dirs = resource_dirs_for(root, None);
        assert_eq!(dirs[0], root.join("resources"));
        assert_eq!(dirs[1], root.join("src"));
        assert!(dirs.iter().all(|dir| !dir.to_string_lossy().contains("fractal/dev")));
        let override_dir = Path::new("Q:/synthetic-resources");
        assert_eq!(resource_dirs_for(root, Some(override_dir))[0], override_dir);
    }

    #[test]
    fn find_resource_uses_the_first_existing_candidate() {
        let temp = tempfile::tempdir().unwrap();
        let first = temp.path().join("resources");
        let second = temp.path().join("src");
        std::fs::create_dir_all(first.join("native")).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        std::fs::write(second.join("only-here.md"), "x").unwrap();
        std::fs::write(first.join("native/overlay.yml"), "y").unwrap();
        let dirs = vec![first, second];
        assert_eq!(
            find_resource_in(&dirs, "native/overlay.yml").unwrap(),
            temp.path().join("resources").join("native/overlay.yml")
        );
        assert!(find_resource_in(&dirs, "only-here.md").unwrap().ends_with("only-here.md"));
        assert!(find_resource_in(&dirs, "absent.md").is_none());
    }

    #[test]
    fn version_root_strips_only_a_bin_directory() {
        let root = Path::new("Q:/versions/candidate");
        assert_eq!(version_root_for(root), root);
        assert_eq!(version_root_for(&root.join("bin")), root);
    }

    fn version_root_for(root: &Path) -> PathBuf {
        let is_bin = root.file_name().is_some_and(|name| name.eq_ignore_ascii_case("bin"));
        if is_bin { root.parent().map(Path::to_path_buf).unwrap_or(root.to_path_buf()) } else { root.to_path_buf() }
    }
}
