//! Stage one explicit user-selected file. The parent directory is not scanned
//! and is not added to a writable scope. Prompt dispatch is a separate command.
//!
//! Reads stop at limit+1. Stage identity is the owned relative namespace.
//! Delete removes only that verified stage copy, never the selected source.

use crate::bounded::{self, ReadFault};
use crate::model::StoredAttachment;
use crate::presentation::AttachmentRef;
use sha2::{Digest, Sha256};
#[cfg(test)]
use std::fs;
use std::path::{Path, PathBuf};

pub const MAX_TEXT_BYTES: usize = 64 * 1024;

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn file_name(path: &Path) -> Result<String, String> {
    let name = path.file_name().ok_or("attachment has no file name")?.to_string_lossy().to_string();
    if !bounded::safe_component(&name) {
        return Err("attachment file name is not a single path component".into());
    }
    Ok(name)
}

fn read_source_text(source: &Path) -> Result<String, String> {
    match bounded::read_utf8_limited(source, MAX_TEXT_BYTES) {
        Ok(text) => Ok(text),
        Err(ReadFault::NotFound) => Err("selected attachment is unavailable".into()),
        Err(ReadFault::Failed(error)) if error.contains("not UTF-8") => {
            Err("binary attachment is unsupported on the current adapters".into())
        }
        Err(ReadFault::Failed(error)) if error.contains("exceeded") => {
            Err("selected attachment exceeds the bounded text size".into())
        }
        Err(ReadFault::Failed(error)) => Err(error),
    }
}

/// Copy one regular UTF-8 file into the session stage. Binary content is
/// refused here because no adapter advertises a binary path.
pub fn stage(home: &Path, session_id: &str, source: &Path, revision: u64) -> Result<StoredAttachment, String> {
    if !bounded::safe_component(session_id) {
        return Err("session id is not an owned path component".into());
    }
    let text = read_source_text(source)?;
    let name = file_name(source)?;
    let sha = digest(text.as_bytes());
    let id = crate::model::new_id("att");
    let rel = PathBuf::from("attachments").join(session_id).join(format!("{id}-{revision}.txt"));
    let rel_text = rel.to_string_lossy().replace('\\', "/");
    let dest = bounded::stage_file(home, session_id, &rel_text)?;
    crate::owned_io::create_new(&dest, text.as_bytes()).map_err(|error| format!("attachment stage write: {error}"))?;
    Ok(StoredAttachment {
        id,
        revision,
        sha256: sha,
        name,
        mime: "text/plain".into(),
        size_bytes: text.len() as u64,
        origin: "explicit_user_file".into(),
        source_path: source.to_string_lossy().to_string(),
        staged_rel: rel_text,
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
    let bytes = match bounded::read_limited(source, MAX_TEXT_BYTES) {
        Ok(bytes) => bytes,
        Err(ReadFault::NotFound) => return Err(format!("attachment {} source is missing", att.id)),
        Err(ReadFault::Failed(error)) => return Err(format!("attachment {} source is unavailable: {error}", att.id)),
    };
    if digest(&bytes) != att.sha256 {
        return Err(format!("attachment {} source changed", att.id));
    }
    Ok(())
}

pub fn read_staged(home: &Path, att: &StoredAttachment) -> Result<String, String> {
    validate_record(&stage_session(att)?, att)?;
    let session = stage_session(att)?;
    let path = bounded::stage_file(home, &session, &att.staged_rel)?;
    let bytes = match bounded::read_limited(&path, MAX_TEXT_BYTES) {
        Ok(bytes) => bytes,
        Err(ReadFault::NotFound) => return Err(format!("staged attachment {} is missing", att.id)),
        Err(ReadFault::Failed(error)) => return Err(format!("staged attachment {} is unavailable: {error}", att.id)),
    };
    if digest(&bytes) != att.sha256 {
        return Err(format!("staged attachment {} hash mismatch", att.id));
    }
    String::from_utf8(bytes).map_err(|_| format!("staged attachment {} is not UTF-8", att.id))
}

fn stage_session(att: &StoredAttachment) -> Result<String, String> {
    let rel = att.staged_rel.replace('\\', "/");
    let mut parts = rel.split('/');
    if parts.next() != Some("attachments") {
        return Err("staged path is outside the session attachment namespace".into());
    }
    let id = parts.next().unwrap_or("");
    if !bounded::safe_component(id) {
        return Err("staged path has no session component".into());
    }
    Ok(id.to_string())
}

pub fn delete_staged(home: &Path, att: &StoredAttachment) -> Result<(), String> {
    let session = stage_session(att)?;
    validate_record(&session, att)?;
    let path = bounded::stage_file(home, &session, &att.staged_rel)?;
    match crate::owned_io::delete(&path, Path::new(&att.source_path)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("attachment cleanup: {error}")),
    }
}

pub fn validate_record(session_id: &str, att: &StoredAttachment) -> Result<(), String> {
    let expected=format!("attachments/{session_id}/{}-{}.txt",att.id,att.revision);
    if !bounded::safe_component(session_id) || !bounded::safe_component(&att.id)
        || att.revision==0 || att.sha256.len()!=64 || !att.sha256.bytes().all(|b| b.is_ascii_hexdigit())
        || att.size_bytes>MAX_TEXT_BYTES as u64 || att.origin!="explicit_user_file"
        || att.mime!="text/plain" || !bounded::safe_component(&att.name)
        || att.staged_rel.replace('\\',"/")!=expected || !Path::new(&att.source_path).is_absolute() {
        return Err("attachment identity is not the exact owned session/file revision".into());
    }
    Ok(())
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

    #[test]
    fn oversize_read_stops_and_a_foreign_stage_is_not_deleted() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let source = tmp.path().join("big.txt");
        fs::write(&source, "x".repeat(MAX_TEXT_BYTES + 50)).unwrap();
        assert!(stage(&home, "session-1", &source, 1).is_err());
        let outside = tmp.path().join("outside.txt");
        fs::write(&outside, "keep").unwrap();
        let mut forged = stage(&home, "session-1", &{
            let ok = tmp.path().join("ok.txt");
            fs::write(&ok, "ok").unwrap();
            ok
        }, 1).unwrap();
        forged.staged_rel = "../outside.txt".into();
        assert!(delete_staged(&home, &forged).is_err());
        assert_eq!(fs::read_to_string(&outside).unwrap(), "keep");
        assert!(read_staged(&home, &forged).is_err());
    }
}
