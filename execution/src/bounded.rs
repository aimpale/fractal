//! Hard byte caps and owned relative namespaces.
//!
//! Metadata length is not a read bound. Callers open a handle and stop after
//! `limit + 1` bytes. Only `NotFound` is absence. A link, reparse point, or
//! other IO error on an existing required source fails before a dependent
//! effect. This is a cooperating same-user check, not an OS sandbox.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

#[derive(Debug)]
pub enum ReadFault {
    NotFound,
    Failed(String),
}

impl ReadFault {
    pub fn is_not_found(&self) -> bool {
        matches!(self, ReadFault::NotFound)
    }

    pub fn message(&self) -> String {
        match self {
            ReadFault::NotFound => "path not found".into(),
            ReadFault::Failed(text) => text.clone(),
        }
    }
}

pub fn safe_component(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 120
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        && !name.ends_with(' ')
        && !name.ends_with('.')
}

#[cfg(windows)]
fn is_reparse(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_reparse(meta: &fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

fn open_nofollow(path: &Path) -> std::io::Result<File> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options.open(path)
}

/// Read at most `limit` bytes. One extra byte detects overflow without
/// consuming the rest of a growing file.
pub fn read_limited(path: &Path, limit: usize) -> Result<Vec<u8>, ReadFault> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Err(ReadFault::NotFound),
        Err(error) => return Err(ReadFault::Failed(format!("metadata: {error}"))),
    };
    if is_reparse(&meta) || meta.file_type().is_symlink() {
        return Err(ReadFault::Failed("path is a link or reparse point".into()));
    }
    if !meta.is_file() {
        return Err(ReadFault::Failed("path is not a regular file".into()));
    }
    let mut file = match open_nofollow(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Err(ReadFault::NotFound),
        Err(error) => return Err(ReadFault::Failed(format!("open: {error}"))),
    };
    let handle = file.metadata().map_err(|error| ReadFault::Failed(format!("handle metadata: {error}")))?;
    if is_reparse(&handle) || handle.file_type().is_symlink() || !handle.is_file() {
        return Err(ReadFault::Failed("opened handle is not a regular file".into()));
    }
    let mut buf = vec![0u8; limit.saturating_add(1)];
    let mut filled = 0usize;
    while filled < buf.len() {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(ReadFault::Failed(format!("read: {error}"))),
        }
    }
    if filled > limit {
        return Err(ReadFault::Failed(format!("read exceeded {limit} bytes")));
    }
    buf.truncate(filled);
    Ok(buf)
}

pub fn read_utf8_limited(path: &Path, limit: usize) -> Result<String, ReadFault> {
    let bytes = read_limited(path, limit)?;
    String::from_utf8(bytes).map_err(|_| ReadFault::Failed("content is not UTF-8".into()))
}

/// `attachments/{session_id}/{file}` with a single generated component each.
/// The returned path is lexical. Callers still refuse a reparse at open time.
pub fn stage_file(home: &Path, session_id: &str, staged_rel: &str) -> Result<PathBuf, String> {
    if !safe_component(session_id) {
        return Err("session id is not an owned path component".into());
    }
    let rel = staged_rel.replace('\\', "/");
    if rel.starts_with('/') || Path::new(&rel).is_absolute() {
        return Err("staged path is absolute".into());
    }
    let parts: Vec<&str> = rel.split('/').filter(|part| !part.is_empty()).collect();
    if parts.len() != 3 || parts[0] != "attachments" || parts[1] != session_id || !safe_component(parts[2]) {
        return Err("staged path is outside the session attachment namespace".into());
    }
    if parts.iter().any(|part| *part == "." || *part == "..") {
        return Err("staged path escapes the session attachment namespace".into());
    }
    Ok(home.join("attachments").join(session_id).join(parts[2]))
}

pub fn owned_scratch(home: &Path, session_id: &str) -> Result<PathBuf, String> {
    if !safe_component(session_id) {
        return Err("session id is not an owned path component".into());
    }
    let parent = home.parent().ok_or_else(|| "authority home has no parent for a neutral scratch".to_string())?;
    Ok(parent.join("fractal-noproject-scratch").join(session_id))
}

fn normal_text(path: &Path) -> String {
    let text = path.to_string_lossy().replace('/', "\\");
    let stripped = text.trim_start_matches(r"\\?\UNC\").trim_start_matches(r"\\?\");
    stripped.to_ascii_lowercase()
}

/// The stored scratch must be the neutral per-session directory owned beside
/// the authority home. A matching shape elsewhere, `..`, or a reparse is refused
/// before any read or delete.
pub fn scratch_matches(home: &Path, session_id: &str, scratch: &str) -> Result<PathBuf, String> {
    let expected = owned_scratch(home, session_id)?;
    let given = PathBuf::from(scratch);
    if scratch.is_empty() {
        return Err("no-project session has no scratch directory".into());
    }
    if !given.is_absolute() || given.components().any(|component| matches!(component, Component::ParentDir | Component::CurDir)) {
        return Err("scratch path is not an owned absolute directory".into());
    }
    if given.exists() {
        let meta = fs::symlink_metadata(&given).map_err(|error| format!("scratch metadata: {error}"))?;
        if is_reparse(&meta) || meta.file_type().is_symlink() {
            return Err("scratch path is a link or reparse point".into());
        }
        let found = fs::canonicalize(&given).map_err(|error| format!("scratch canonical: {error}"))?;
        if expected.exists() {
            let want = fs::canonicalize(&expected).map_err(|error| format!("owned scratch canonical: {error}"))?;
            if found != want {
                return Err("scratch path is not the owned no-project directory".into());
            }
        } else if normal_text(&found) != normal_text(&expected) {
            return Err("scratch path is not the owned no-project directory".into());
        }
        return Ok(found);
    }
    if normal_text(&given) != normal_text(&expected) {
        return Err("scratch path is not the owned no-project directory".into());
    }
    Ok(expected)
}

pub fn scratch_shape_ok(session_id: &str, scratch: &str) -> bool {
    let path = Path::new(scratch);
    if !path.is_absolute() || path.components().any(|component| matches!(component, Component::ParentDir | Component::CurDir)) {
        return false;
    }
    let mut parts = path.components().rev();
    match (parts.next(), parts.next()) {
        (Some(Component::Normal(file)), Some(Component::Normal(dir))) => {
            file == session_id && dir == "fractal-noproject-scratch" && safe_component(session_id)
        }
        _ => false,
    }
}
