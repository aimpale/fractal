//! Stage one explicit user-selected file. The parent directory is not scanned
//! and is not added to a writable scope. Prompt dispatch is a separate command.

use crate::model::StoredAttachment;
use crate::presentation::AttachmentRef;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};

pub const MAX_TEXT_BYTES: usize = 64 * 1024;

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn file_name(path: &Path) -> Result<String, String> {
    let name = path.file_name().ok_or("attachment has no file name")?.to_string_lossy().to_string();
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\']) {
        return Err("attachment file name is not a single path component".into());
    }
    Ok(name)
}

/// Copy one regular UTF-8 file into the session stage. Binary content is
/// refused here because no adapter advertises a binary path.
pub fn stage(home: &Path, session_id: &str, source: &Path, revision: u64) -> Result<StoredAttachment, String> {
    let meta = fs::symlink_metadata(source).map_err(|_| "selected attachment is unavailable".to_string())?;
    if !meta.is_file() { return Err("selected attachment is not a regular file".into()); }
    if meta.len() as usize > MAX_TEXT_BYTES { return Err("selected attachment exceeds the bounded text size".into()); }
    let bytes = fs::read(source).map_err(|_| "selected attachment could not be read".to_string())?;
    if bytes.len() > MAX_TEXT_BYTES { return Err("selected attachment exceeds the bounded text size".into()); }
    let text = String::from_utf8(bytes.clone()).map_err(|_| "binary attachment is unsupported on the current adapters".to_string())?;
    let name = file_name(source)?;
    let sha = digest(text.as_bytes());
    let id = crate::model::new_id("att");
    let rel = PathBuf::from("attachments").join(session_id).join(format!("{id}-{revision}.txt"));
    let dest = home.join(&rel);
    if let Some(parent) = dest.parent() { fs::create_dir_all(parent).map_err(|e| format!("attachment stage: {e}"))?; }
    fs::write(&dest, text.as_bytes()).map_err(|e| format!("attachment stage write: {e}"))?;
    Ok(StoredAttachment {
        id,
        revision,
        sha256: sha,
        name,
        mime: "text/plain".into(),
        size_bytes: text.len() as u64,
        origin: "explicit_user_file".into(),
        source_path: source.to_string_lossy().to_string(),
        staged_rel: rel.to_string_lossy().replace('\\', "/"),
    })
}

pub fn to_ref(att: &StoredAttachment) -> AttachmentRef {
    AttachmentRef {
        id: att.id.clone(),
        revision: att.revision,
        sha256: att.sha256.clone(),
        name: att.name.clone(),
        mime: att.mime.clone(),
        size_bytes: att.size_bytes,
        origin: att.origin.clone(),
    }
}

/// The source must still match the staged hash before a dependent prompt.
/// The bytes that are sent are the staged copy, not a later reread for replay.
pub fn verify_source(att: &StoredAttachment) -> Result<(), String> {
    let source = Path::new(&att.source_path);
    let bytes = fs::read(source).map_err(|_| format!("attachment {} source is missing", att.id))?;
    if digest(&bytes) != att.sha256 {
        return Err(format!("attachment {} source changed", att.id));
    }
    Ok(())
}

pub fn read_staged(home: &Path, att: &StoredAttachment) -> Result<String, String> {
    let path = home.join(att.staged_rel.replace('/', std::path::MAIN_SEPARATOR_STR));
    let bytes = fs::read(&path).map_err(|_| format!("staged attachment {} is missing", att.id))?;
    if digest(&bytes) != att.sha256 { return Err(format!("staged attachment {} hash mismatch", att.id)); }
    String::from_utf8(bytes).map_err(|_| format!("staged attachment {} is not UTF-8", att.id))
}

pub fn delete_staged(home: &Path, att: &StoredAttachment) -> Result<(), String> {
    let path = home.join(att.staged_rel.replace('/', std::path::MAIN_SEPARATOR_STR));
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("attachment cleanup: {e}")),
    }
}

pub fn reference_block(name: &str, sha: &str, body: &str) -> String {
    format!("[Fractal attachment name={name} sha256={sha} origin=explicit_user_file]\n{body}\n[/Fractal attachment]")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_binds_exact_bytes_and_a_changed_source_fails_before_use() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let source = tmp.path().join("note.txt");
        fs::create_dir_all(&home).unwrap();
        fs::write(&source, "rule body").unwrap();
        let staged = stage(&home, "session-1", &source, 1).unwrap();
        assert_eq!(read_staged(&home, &staged).unwrap(), "rule body");
        verify_source(&staged).unwrap();
        fs::write(&source, "changed").unwrap();
        assert!(verify_source(&staged).is_err());
        assert_eq!(read_staged(&home, &staged).unwrap(), "rule body");
        fs::remove_file(&source).unwrap();
        assert!(verify_source(&staged).is_err());
    }

    #[test]
    fn directory_and_binary_are_refused_without_staging() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        assert!(stage(&home, "s", tmp.path(), 1).is_err());
        let bin = tmp.path().join("blob.bin");
        fs::write(&bin, [0u8, 159, 146, 150]).unwrap();
        assert!(stage(&home, "s", &bin, 1).is_err());
        assert!(fs::read_dir(home.join("attachments")).is_err());
    }
}
