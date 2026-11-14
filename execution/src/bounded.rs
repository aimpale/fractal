//! Hard byte caps and owned relative namespaces.
//!
//! Metadata length is not a read bound. Callers open a handle and stop after
//! `limit + 1` bytes. Only `NotFound` is absence. A link, reparse point, or
//! other IO error on an existing required source fails before a dependent
//! effect. This is a cooperating same-user check, not an OS sandbox.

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
        && !name.chars().any(char::is_control)
        && !reserved_name(name)
        && !name.ends_with(' ')
        && !name.ends_with('.')
}

fn reserved_name(name: &str) -> bool {
    let stem=name.split('.').next().unwrap_or("").to_ascii_lowercase();
    matches!(stem.as_str(),"con"|"prn"|"aux"|"nul"|"clock$")
        || (stem.len()==4 && (stem.starts_with("com")||stem.starts_with("lpt"))
            && matches!(stem.as_bytes()[3],b'1'..=b'9'))
}

/// The byte cap and opened identity are checked by the same handle reader.
pub fn read_limited(path: &Path, limit: usize) -> Result<Vec<u8>, ReadFault> {
    match crate::owned_io::read(path, limit) {
        Ok(bytes) => Ok(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(ReadFault::NotFound),
        Err(error) => Err(ReadFault::Failed(error.to_string())),
    }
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
    use sha2::{Digest, Sha256};
    if !safe_component(session_id) { return Err("session id is not an owned path component".into()); }
    let home = crate::owned_io::directory(home, false).map_err(|e| format!("authority home identity: {e}"))?;
    let parent = home.parent().ok_or_else(|| "authority home has no scratch parent".to_string())?;
    let key = format!("{:x}", Sha256::digest(normal_text(&home).as_bytes()));
    Ok(parent.join("fractal-noproject-scratch").join(key).join(session_id))
}
fn normal_text(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\").trim_start_matches(r"\\?\").to_ascii_lowercase()
}
/// Compare the complete home-bound namespace before touching the stored path.
pub fn scratch_matches(home: &Path, session_id: &str, scratch: &str) -> Result<PathBuf, String> {
    let expected = owned_scratch(home, session_id)?;
    let given = Path::new(scratch);
    if !scratch_shape_ok(session_id, scratch) || normal_text(given) != normal_text(&expected) {
        return Err("scratch path is not the home-owned no-project directory".into());
    }
    crate::owned_io::directory(&expected, false).map_err(|e| format!("owned scratch unavailable: {e}"))
}
pub fn scratch_shape_ok(session_id: &str, scratch: &str) -> bool {
    let path=Path::new(scratch);
    if !path.is_absolute() || path.components().any(|c| matches!(c,Component::ParentDir|Component::CurDir)) { return false; }
    let mut parts=path.components().rev();
    match (parts.next(),parts.next(),parts.next()) {
        (Some(Component::Normal(id)),Some(Component::Normal(key)),Some(Component::Normal(dir))) => {
            let key=key.to_string_lossy();
            id==session_id && safe_component(session_id) && dir=="fractal-noproject-scratch"
                && key.len()==64 && key.bytes().all(|b| b.is_ascii_hexdigit())
        }
        _=>false,
    }
}
