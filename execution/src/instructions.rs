//! Product instruction reader. Global text is the Root package shipped with
//! the backend. A project passport is only `<project>/fractal.md`.
//!
//! Delivery is a tagged reference on the native prompt. It is not a user turn,
//! not a memory-control command, and not evidence that the model applied it.

use crate::bounded::{self, ReadFault};
use crate::presentation::InstructionDelivery;
use sha2::{Digest, Sha256};
use std::path::Path;

pub const GLOBAL_SOURCE_ID: &str = "fractal.global-instructions.v1";
pub const GLOBAL_SHA256: &str = "b6a77522f8e61ecbb1ae45b519de472a8481e824c8825e1b2153bb8d7bc80535";
pub const GLOBAL_FILE: &str = "GLOBAL-INSTRUCTIONS-v1.md";
pub const GLOBAL_LIMIT: usize = 256 * 1024;
pub const PROJECT_SOURCE_ID: &str = "fractal.project-passport";
pub const PROJECT_FILE: &str = "fractal.md";
pub const PROJECT_LIMIT: usize = 32 * 1024;

/// Compiled fallback for a run with no installed resource directory. The
/// packaged installation ships the same bytes for inspection. Changing the
/// global text requires a matching compiled package hash. Either source is
/// checked before its contents are sent.
const GLOBAL_TEXT: &str = include_str!("../resources/GLOBAL-INSTRUCTIONS-v1.md");

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstructionSnapshot {
    pub deliveries: Vec<InstructionDelivery>,
    pub reference_block: String,
    /// Hash of the project passport that this snapshot bound, when one existed.
    pub project_sha256: Option<String>,
    pub project_required: bool,
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn delivery(
    source_id: &str,
    origin: &str,
    scope: &str,
    revision: &str,
    sha: &str,
    status: &str,
    omission: Option<&str>,
) -> InstructionDelivery {
    InstructionDelivery {
        source_id: source_id.into(),
        origin: origin.into(),
        scope: scope.into(),
        revision: revision.into(),
        sha256: sha.into(),
        status: status.into(),
        adapter_path: Some("prompt.reference_context".into()),
        omission: omission.map(str::to_string),
    }
}

fn read_project(path: &Path) -> Result<Option<(String, String)>, String> {
    let file = path.join(PROJECT_FILE);
    let text = match bounded::read_utf8_limited(&file, PROJECT_LIMIT) {
        Ok(text) => text,
        Err(ReadFault::NotFound) => return Ok(None),
        Err(ReadFault::Failed(error)) if error.contains("exceeded") => {
            return Err("project passport exceeds 32KiB".into());
        }
        Err(ReadFault::Failed(error)) if error.contains("not UTF-8") => {
            return Err("project passport is not UTF-8".into());
        }
        Err(ReadFault::Failed(error)) => return Err(format!("project passport unreadable: {error}")),
    };
    let sha = digest(text.as_bytes());
    Ok(Some((text, sha)))
}

/// The global text for this run: an explicit path, else the installed resource,
/// else the compiled copy. An installed file with unexpected bytes is a hard
/// error rather than a silent fallback, so a tampered or stale package cannot
/// masquerade as the frozen instructions.
fn global_text(explicit: Option<&Path>) -> Result<String, String> {
    let candidate = explicit
        .map(Path::to_path_buf)
        .or_else(|| crate::install::find_resource(GLOBAL_FILE));
    let Some(path) = candidate else {
        return Ok(GLOBAL_TEXT.to_string());
    };
    let bytes = std::fs::read(&path)
        .map_err(|error| format!("global instructions unreadable at {}: {error}", path.display()))?;
    if bytes.len() > GLOBAL_LIMIT {
        return Err(format!("global instructions exceed {GLOBAL_LIMIT} bytes at {}", path.display()));
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| format!("global instructions are not UTF-8 at {}", path.display()))?;
    let sha = digest(text.as_bytes());
    if sha != GLOBAL_SHA256 {
        return Err(format!(
            "installed global instructions do not match the frozen package hash at {}",
            path.display()
        ));
    }
    Ok(text)
}

/// Read the current allowed sources. A missing passport is an omission.
/// An existing passport that cannot be used is a hard error before send.
pub fn load(project: Option<&Path>) -> Result<InstructionSnapshot, String> {
    load_with(project, None)
}

/// As [`load`], with an explicit installed global-instruction file. Without an
/// explicit file the packaged resource next to the installation is used; a run
/// with no resource directory falls back to the compiled copy.
pub fn load_with(project: Option<&Path>, global_file: Option<&Path>) -> Result<InstructionSnapshot, String> {
    let global_source = global_text(global_file)?;
    let global_bytes = global_source.as_bytes();
    let global_sha = digest(global_bytes);
    if global_sha != GLOBAL_SHA256 {
        return Err("shipped global instructions do not match the frozen package hash".into());
    }
    let global_text = global_source.as_str();
    let mut deliveries = vec![delivery(
        GLOBAL_SOURCE_ID, "product", "global", "v1", &global_sha, "staged", None,
    )];
    let mut sections = vec![format!("[global {GLOBAL_SOURCE_ID} sha256={global_sha}]\n{global_text}")];
    let mut project_sha256 = None;
    let mut project_required = false;
    match project {
        None => {
            deliveries.push(delivery(
                PROJECT_SOURCE_ID, "project", "none", "", "", "omitted", Some("no_project"),
            ));
        }
        Some(path) => match read_project(path)? {
            None => deliveries.push(delivery(
                PROJECT_SOURCE_ID, "project", "project", "", "", "omitted", Some("absent"),
            )),
            Some((text, sha)) => {
                project_required = true;
                project_sha256 = Some(sha.clone());
                deliveries.push(delivery(
                    PROJECT_SOURCE_ID, "project", "project", &sha, &sha, "staged", None,
                ));
                sections.push(format!("[project {PROJECT_FILE} sha256={sha}]\n{text}"));
            }
        },
    }
    let reference_block = format!(
        "[Fractal reference context]\n{}\n[/Fractal reference context]",
        sections.join("\n\n")
    );
    Ok(InstructionSnapshot { deliveries, reference_block, project_sha256, project_required })
}

/// Re-read immediately before the native prompt. A changed or lost required
/// passport fails the attempt. Absence stays optional.
pub fn recheck(snapshot: &InstructionSnapshot, project: Option<&Path>) -> Result<(), String> {
    let current = load(project)?;
    if snapshot.project_required {
        match (&snapshot.project_sha256, &current.project_sha256) {
            (Some(before), Some(after)) if before == after => Ok(()),
            (Some(_), Some(_)) => Err("project passport changed; send the attempt again after review".into()),
            _ => Err("project passport became unavailable; no dependent send".into()),
        }
    } else if current.project_required {
        Err("project passport appeared after admission; review it before send".into())
    } else {
        Ok(())
    }
}

/// Local adapter enqueue. This is not native acceptance.
pub fn mark_submitted(snapshot: &InstructionSnapshot) -> Vec<InstructionDelivery> {
    snapshot.deliveries.iter().map(|item| {
        let mut item = item.clone();
        if item.status == "staged" { item.status = "submitted".into(); }
        item
    }).collect()
}

/// Adapter accepted the prompt that carried the reference. Applied and
/// accepted remain distinct and are not inferred here.
pub fn mark_delivered(deliveries: &[InstructionDelivery]) -> Vec<InstructionDelivery> {
    deliveries.iter().map(|item| {
        let mut item = item.clone();
        if item.status == "submitted" { item.status = "delivered".into(); }
        item
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shipped_global_package_matches_the_frozen_hash_and_no_project_skips_passport() {
        let snap = load(None).unwrap();
        assert_eq!(snap.deliveries[0].sha256, GLOBAL_SHA256);
        assert!(snap.deliveries.iter().any(|d| d.omission.as_deref() == Some("no_project")));
        assert!(!snap.reference_block.contains("fractal.md"));
        assert!(snap.reference_block.contains("[Fractal reference context]"));
    }

    #[test]
    fn installed_global_resource_is_used_and_a_tampered_copy_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let resource = tmp.path().join(GLOBAL_FILE);
        std::fs::write(&resource, GLOBAL_TEXT).unwrap();
        let snap = load_with(None, Some(&resource)).unwrap();
        assert_eq!(snap.deliveries[0].sha256, GLOBAL_SHA256);

        std::fs::write(&resource, "replacement text\n").unwrap();
        let error = load_with(None, Some(&resource)).unwrap_err();
        assert!(error.contains("do not match"), "unexpected error: {error}");
    }

    #[test]
    fn absent_passport_is_optional_and_a_changed_passport_blocks_the_next_send() {
        let tmp = tempfile::tempdir().unwrap();
        let missing = load(Some(tmp.path())).unwrap();
        assert!(missing.deliveries.iter().any(|d| d.omission.as_deref() == Some("absent")));
        assert!(recheck(&missing, Some(tmp.path())).is_ok());
        std::fs::write(tmp.path().join("fractal.md"), "rule one\n").unwrap();
        let bound = load(Some(tmp.path())).unwrap();
        assert!(bound.project_required);
        std::fs::write(tmp.path().join("fractal.md"), "rule two\n").unwrap();
        assert!(recheck(&bound, Some(tmp.path())).is_err());
        std::fs::remove_file(tmp.path().join("fractal.md")).unwrap();
        assert!(recheck(&bound, Some(tmp.path())).is_err());
    }

    #[test]
    fn oversize_or_non_utf8_passport_is_required_unavailable() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("fractal.md"), vec![0xff, 0xfe]).unwrap();
        assert!(load(Some(tmp.path())).is_err());
        std::fs::write(tmp.path().join("fractal.md"), "x".repeat(PROJECT_LIMIT + 1)).unwrap();
        assert!(load(Some(tmp.path())).is_err());
    }
}
