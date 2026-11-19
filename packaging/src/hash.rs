//! Content identity helpers. Every proof names bytes read from the actual file,
//! not a copied registry declaration.

use crate::error::{ReleaseError, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// A practical bound for a release artifact (window EXE is ~53 MiB).
pub const MAX_ARTIFACT_BYTES: u64 = 2 * 1024 * 1024 * 1024;

pub fn sha256_bytes(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let metadata = fs::metadata(path)
        .map_err(|e| ReleaseError::new("artifact_missing", format!("{}: {e}", path.display())))?;
    if !metadata.is_file() {
        return Err(ReleaseError::new("artifact_not_file", path.display().to_string()));
    }
    if metadata.len() > MAX_ARTIFACT_BYTES {
        return Err(ReleaseError::new(
            "artifact_too_large",
            format!("{}: {} bytes", path.display(), metadata.len()),
        ));
    }
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 128 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    Ok(out)
}

pub fn is_sha256_hex(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn is_commit_hex(text: &str) -> bool {
    text.len() == 40 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileFingerprint {
    /// Slash-separated path relative to the fingerprinted root.
    pub rel: String,
    pub bytes: u64,
    pub sha256: String,
}

/// Hash every regular file below `root`. Symlinks are refused: a release or
/// restore proof must not silently leave the named tree.
pub fn fingerprint_tree(root: &Path) -> Result<Vec<FileFingerprint>> {
    let mut out = Vec::new();
    walk(root, root, &mut out)?;
    out.sort_by(|a, b| a.rel.cmp(&b.rel));
    Ok(out)
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<FileFingerprint>) -> Result<()> {
    let mut entries = fs::read_dir(dir)?
        .map(|entry| entry.map_err(|e| ReleaseError::new("tree_read", e.to_string())))
        .collect::<Result<Vec<_>>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.file_type().is_symlink() {
            return Err(ReleaseError::new(
                "symlink_refused",
                format!("{} is a symlink", path.display()),
            ));
        }
        if metadata.is_dir() {
            walk(root, &path, out)?;
        } else if metadata.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|_| ReleaseError::new("tree_scope", path.display().to_string()))?
                .to_string_lossy()
                .replace('\\', "/");
            out.push(FileFingerprint {
                rel,
                bytes: metadata.len(),
                sha256: sha256_file(&path)?,
            });
        } else {
            return Err(ReleaseError::new(
                "non_regular_file_refused",
                path.display().to_string(),
            ));
        }
    }
    Ok(())
}

pub fn copy_tree(src: &Path, dst: &Path) -> Result<()> {
    if dst.exists() {
        return Err(ReleaseError::new("copy_target_exists", dst.display().to_string()));
    }
    fs::create_dir_all(dst)?;
    copy_dir(src, dst)
}

fn copy_dir(src: &Path, dst: &Path) -> Result<()> {
    let mut entries = fs::read_dir(src)?
        .map(|entry| entry.map_err(|e| ReleaseError::new("tree_read", e.to_string())))
        .collect::<Result<Vec<_>>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let from = entry.path();
        let to: PathBuf = dst.join(entry.file_name());
        let metadata = fs::symlink_metadata(&from)?;
        if metadata.file_type().is_symlink() {
            return Err(ReleaseError::new(
                "symlink_refused",
                format!("{} is a symlink", from.display()),
            ));
        }
        if metadata.is_dir() {
            fs::create_dir_all(&to)?;
            copy_dir(&from, &to)?;
        } else if metadata.is_file() {
            fs::copy(&from, &to)?;
        } else {
            return Err(ReleaseError::new(
                "non_regular_file_refused",
                from.display().to_string(),
            ));
        }
    }
    Ok(())
}

/// Keep a bounded diagnostic excerpt without pretending it is the full log.
pub fn excerpt(bytes: &[u8], limit: usize) -> String {
    let take = bytes.len().min(limit);
    let mut text = String::from_utf8_lossy(&bytes[..take]).to_string();
    if bytes.len() > take {
        text.push_str("\n[truncated]");
    }
    text
}
