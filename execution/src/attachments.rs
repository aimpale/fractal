//! Stage one explicit user-selected file. The parent directory is not scanned
//! and is not added to a writable scope. Prompt dispatch is a separate command.
//!
//! Reads stop at limit+1. Stage identity is the owned relative namespace.
//! Delete removes only that verified stage copy, never the selected source.
//! The staged body is the file's own bytes, not its path.

use crate::bounded::{self, ReadFault};
use crate::model::StoredAttachment;
use crate::presentation::AttachmentRef;
use sha2::{Digest, Sha256};
#[cfg(test)]
use std::fs;
use std::path::{Path, PathBuf};

/// Per-file UTF-8 cap. The 95_343-byte countercase and a 512_000-byte ordinary
/// project document fit. The next byte is an explicit refusal, not a shorter copy.
pub const MAX_TEXT_BYTES: usize = 512 * 1024;

/// Default Codex app-server write bound. `backend::spawn_command` uses
/// `BoundedWriter::spawn_with_limit(stdin, 1024 * 1024)` unless
/// `FRACTAL_CODEX_SOCKET` selects the socket writer. `Proc::write` sends one
/// JSON line plus `\n` and rejects a longer buffer. IPC `MAX_FRAME_BYTES` is
/// the same count but `attachment.prepare` carries `path` and `chat.send`
/// carries `AttachmentRef` only.
pub const NATIVE_STDIN_FRAME_BYTES: usize = 1024 * 1024;

/// `host::command_attachment_prepare` rejects a ninth file
/// (`session.attachments.len() >= 8`). Slot count stays in the host.
pub const HOST_ATTACHMENT_SLOT_LIMIT: usize = 8;

/// The `turn/start` object `backend::send_codex_request` writes. `id` may be
/// `u64::MAX` when the actor has not assigned it yet: a real id is shorter.
pub struct CodexStdioFrame<'a> {
    pub id: u64,
    pub thread_id: &'a str,
    pub model: &'a str,
    pub effort: &'a str,
    pub input_text: &'a str,
}

/// Exact bytes of one default-carrier stdin line, including the trailing newline.
pub fn codex_stdio_frame(frame: &CodexStdioFrame<'_>) -> Result<String, String> {
    let params = serde_json::json!({
        "threadId": frame.thread_id,
        "input": [{"type": "text", "text": frame.input_text, "text_elements": []}],
        "model": frame.model,
        "effort": frame.effort,
    });
    let message = serde_json::json!({"id": frame.id, "method": "turn/start", "params": params});
    let mut text = serde_json::to_string(&message).map_err(|error| format!("turn frame: {error}"))?;
    text.push('\n');
    Ok(text)
}

/// Refuse a composed prompt that the default stdio writer cannot accept whole.
pub fn admit_codex_stdio_frame(frame: &CodexStdioFrame<'_>) -> Result<usize, String> {
    let text = codex_stdio_frame(frame)?;
    let len = text.len();
    if len > NATIVE_STDIN_FRAME_BYTES {
        return Err(format!(
            "composed native stdin frame is {len} bytes and exceeds {NATIVE_STDIN_FRAME_BYTES}; draft preserved"
        ));
    }
    Ok(len)
}

/// Necessary condition only. The shell is the smallest `turn/start` line:
/// id 0 and empty thread, model, and effort. A pass does not mean a later
/// composed prompt will fit. The host or backend must call
/// `admit_codex_stdio_frame` with the real id, thread, model, effort, and
/// input before it consumes the draft.
fn admit_attachment_minimum_frame(block: &str) -> Result<(), String> {
    admit_codex_stdio_frame(&CodexStdioFrame {
        id: 0,
        thread_id: "",
        model: "",
        effort: "",
        input_text: block,
    })?;
    Ok(())
}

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
    if revision == 0 {
        return Err("attachment revision must be positive".into());
    }
    if !bounded::safe_component(session_id) {
        return Err("session id is not an owned path component".into());
    }
    let text = read_source_text(source)?;
    let name = file_name(source)?;
    let sha = digest(text.as_bytes());
    let block = reference_block(&name, &sha, &text);
    admit_attachment_minimum_frame(&block)?;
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
    if bytes.len() as u64 != att.size_bytes {
        return Err(format!("attachment {} size does not match metadata", att.id));
    }
    Ok(())
}

pub fn read_staged(home: &Path, att: &StoredAttachment) -> Result<String, String> {
    read_staged_in(home, &stage_session(att)?, att)
}

/// Read the staged body only when `session_id` is the record's own session.
pub fn read_staged_in(home: &Path, session_id: &str, att: &StoredAttachment) -> Result<String, String> {
    validate_record(session_id, att)?;
    let path = bounded::stage_file(home, session_id, &att.staged_rel)?;
    let bytes = match bounded::read_limited(&path, MAX_TEXT_BYTES) {
        Ok(bytes) => bytes,
        Err(ReadFault::NotFound) => return Err(format!("staged attachment {} is missing", att.id)),
        Err(ReadFault::Failed(error)) => return Err(format!("staged attachment {} is unavailable: {error}", att.id)),
    };
    if digest(&bytes) != att.sha256 {
        return Err(format!("staged attachment {} hash mismatch", att.id));
    }
    if bytes.len() as u64 != att.size_bytes {
        return Err(format!("staged attachment {} size does not match metadata", att.id));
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
        let original = "x".repeat(MAX_TEXT_BYTES + 50);
        fs::write(&source, &original).unwrap();
        let error = stage(&home, "session-1", &source, 1).unwrap_err();
        assert!(error.contains("exceeds the bounded text size"));
        assert_eq!(fs::read(&source).unwrap(), original.as_bytes());
        assert!(fs::read_dir(home.join("attachments")).is_err());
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

    fn exact_document(len: usize, token: &str) -> Vec<u8> {
        let head = format!("HEAD-начало-{token}\n");
        let mid = format!("MID-середина-{token}\n");
        let tail = format!("TAIL-хвост-конец-{token}\nПравило файла целиком: хвост обязателен.\n");
        let (head, mid, tail) = (head.as_bytes(), mid.as_bytes(), tail.as_bytes());
        assert!(mid.len() < 20_000 && head.len() < 4_000 && tail.len() < 4_000);
        let mut buf = vec![b'x'; len];
        buf[..head.len()].copy_from_slice(head);
        let mid_at = 40_000;
        buf[mid_at..mid_at + mid.len()].copy_from_slice(mid);
        // A 2-byte character sits on the old 65_536 boundary. A reader that
        // stopped there would split it or drop the tail.
        buf[65_535] = 0xD1;
        buf[65_536] = 0x8F;
        let tail_at = len - tail.len();
        assert!(tail_at > 65_537 && mid_at + mid.len() < 65_535);
        buf[tail_at..].copy_from_slice(tail);
        String::from_utf8(buf.clone()).expect("marked document is UTF-8");
        buf
    }

    fn stage_exact(home: &Path, session: &str, name: &str, revision: u64, bytes: &[u8]) -> StoredAttachment {
        let source = home.join(name);
        fs::write(&source, bytes).unwrap();
        let staged = stage(home, session, &source, revision).unwrap();
        assert_eq!(staged.revision, revision);
        assert_eq!(staged.size_bytes, bytes.len() as u64);
        assert_eq!(staged.name, name);
        assert_eq!(staged.sha256.len(), 64);
        staged
    }

    #[test]
    fn whole_documents_keep_boundaries_metadata_and_the_neighbor() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let small = exact_document(95_343, "case-95343");
        let large = exact_document(512_000, "case-512000");
        assert_eq!(small.len(), 95_343);
        assert_eq!(large.len(), 512_000);
        let main = stage_exact(&home, "session-main", "note-95343.txt", 7, &small);
        let neighbor = stage_exact(&home, "session-neighbor", "note-512000.txt", 4, &large);
        let neighbor_bytes = fs::read(home.join(&neighbor.staged_rel)).unwrap();
        validate_record("session-main", &main).unwrap();
        validate_record("session-neighbor", &neighbor).unwrap();
        assert!(validate_record("session-neighbor", &main).is_err());
        assert!(validate_record("session-main", &neighbor).is_err());
        assert!(read_staged_in(&home, "session-neighbor", &main).is_err());
        assert_eq!(fs::read(home.join(&neighbor.staged_rel)).unwrap(), neighbor_bytes);

        for (session, staged, original) in [
            ("session-main", &main, &small),
            ("session-neighbor", &neighbor, &large),
        ] {
            verify_source(staged).unwrap();
            let body = read_staged_in(&home, session, staged).unwrap();
            assert_eq!(body.as_bytes(), original.as_slice());
            assert!(body.starts_with("HEAD-начало-"));
            assert!(body.contains("MID-середина-"));
            assert!(body.contains('я'));
            assert!(body.ends_with("Правило файла целиком: хвост обязателен.\n"));
            assert_eq!(body.as_bytes()[65_535], 0xD1);
            assert_eq!(body.as_bytes()[65_536], 0x8F);
            let block = reference_block(&staged.name, &staged.sha256, &body);
            assert!(block.contains(&body));
            assert!(!block.contains(&staged.source_path));
            let wire = codex_stdio_frame(&CodexStdioFrame {
                id: 17,
                thread_id: session,
                model: "fixture-model",
                effort: "low",
                input_text: &block,
            }).unwrap();
            assert!(wire.len() <= NATIVE_STDIN_FRAME_BYTES);
            let parsed: serde_json::Value = serde_json::from_str(wire.trim_end()).unwrap();
            assert_eq!(parsed["method"], "turn/start");
            let decoded = parsed["params"]["input"][0]["text"].as_str().unwrap();
            assert_eq!(decoded, block);
            assert!(decoded.contains("Правило файла целиком: хвост обязателен."));
            let with_prompt = format!("{block}\n\nиспользуй прикреплённый материал целиком");
            assert!(admit_codex_stdio_frame(&CodexStdioFrame {
                id: u64::MAX,
                thread_id: session,
                model: "fixture-model",
                effort: "low",
                input_text: &with_prompt,
            }).is_ok());
        }

        let joined = format!(
            "{}\n\n{}\n\n{}",
            reference_block(&neighbor.name, &neighbor.sha256, &String::from_utf8(large.clone()).unwrap()),
            reference_block(&neighbor.name, &neighbor.sha256, &String::from_utf8(large.clone()).unwrap()),
            reference_block(&neighbor.name, &neighbor.sha256, &String::from_utf8(large).unwrap()),
        );
        let overflow = admit_codex_stdio_frame(&CodexStdioFrame {
            id: 1,
            thread_id: "session-main",
            model: "fixture-model",
            effort: "low",
            input_text: &joined,
        }).unwrap_err();
        assert!(overflow.contains("draft preserved"));
        assert!(overflow.contains(&NATIVE_STDIN_FRAME_BYTES.to_string()));

        let mut lied = main.clone();
        lied.size_bytes -= 1;
        assert!(verify_source(&lied).unwrap_err().contains("size does not match metadata"));
        assert!(read_staged_in(&home, "session-main", &lied).unwrap_err().contains("size does not match metadata"));
        assert_eq!(read_staged_in(&home, "session-main", &main).unwrap().as_bytes(), small.as_slice());

        let staged_path = home.join(&main.staged_rel);
        let mut tampered = fs::read(&staged_path).unwrap();
        tampered[10] ^= 0x01;
        fs::write(&staged_path, &tampered).unwrap();
        assert!(read_staged_in(&home, "session-main", &main).unwrap_err().contains("hash mismatch"));
        fs::write(&staged_path, &small).unwrap();

        delete_staged(&home, &main).unwrap();
        assert!(!staged_path.exists());
        assert_eq!(fs::read(home.join("note-95343.txt")).unwrap(), small);
        assert_eq!(fs::read(home.join(&neighbor.staged_rel)).unwrap(), neighbor_bytes);
        assert_eq!(fs::read(home.join("note-512000.txt")).unwrap(), exact_document(512_000, "case-512000"));
    }

    #[test]
    fn revision_zero_and_an_unsendable_escape_do_not_create_a_stage() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let source = tmp.path().join("note.txt");
        fs::write(&source, "rule body").unwrap();
        let error = stage(&home, "session-1", &source, 0).unwrap_err();
        assert!(error.contains("positive"));
        assert_eq!(fs::read_to_string(&source).unwrap(), "rule body");
        assert!(fs::read_dir(home.join("attachments")).is_err());

        let quotes = tmp.path().join("quotes.txt");
        let body = "\"".repeat(MAX_TEXT_BYTES);
        fs::write(&quotes, &body).unwrap();
        let error = stage(&home, "session-1", &quotes, 1).unwrap_err();
        assert!(error.contains("native stdin frame"));
        assert!(error.contains("draft preserved"));
        assert_eq!(fs::read(&quotes).unwrap(), body.as_bytes());
        assert!(fs::read_dir(home.join("attachments")).is_err());
    }
}
