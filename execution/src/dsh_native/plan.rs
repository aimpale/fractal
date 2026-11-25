//! Launch request/plan for the ordinary headless dsh surface.
//!
//! The plan is data-only. The host owns process creation, `.cmd` quoting,
//! stdin writes, timeout and teardown; this adapter never creates a second
//! model loop or an unsupported endpoint.

use super::config::{
    ApprovalPolicy, Compatibility, DshNativeConfig, MAX_PATCHES, MAX_TASK_BYTES, NativeSurface,
    PermissionPreset, RightsRequest, SessionSelection,
};
use super::error::{DshNativeError, Result};
use super::history::NativePermissions;
use super::session::{CustodyClaim, NativeSessionKey};
use super::util::{same_path, truncate_utf8};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LaunchRequest {
    pub surface: NativeSurface,
    pub session: SessionSelection,
    pub task: String,
    pub rights: RightsRequest,
    #[serde(default)]
    pub patches: Vec<PathBuf>,
}

impl LaunchRequest {
    pub fn validate(&self, config: &DshNativeConfig, compatibility: &Compatibility) -> Result<()> {
        if self.task.trim().is_empty() {
            return Err(DshNativeError::InvalidConfig {
                field: "task".into(),
                reason: "must not be empty".into(),
            });
        }
        if self.task.len() > MAX_TASK_BYTES {
            return Err(DshNativeError::InvalidConfig {
                field: "task".into(),
                reason: format!(
                    "{} bytes over the {} byte limit",
                    self.task.len(),
                    MAX_TASK_BYTES
                ),
            });
        }
        self.rights_checked()?;
        config.grant.permits(&self.rights)?;
        if self.patches.len() > MAX_PATCHES {
            return Err(DshNativeError::InvalidConfig {
                field: "patches".into(),
                reason: format!("{} patches over the {} limit", self.patches.len(), MAX_PATCHES),
            });
        }
        for patch in &self.patches {
            if !patch.is_absolute() {
                return Err(DshNativeError::InvalidConfig {
                    field: "patches".into(),
                    reason: format!("patch path {} is not absolute", patch.display()),
                });
            }
            if !patch.is_file() {
                return Err(DshNativeError::PatchMissing { path: patch.clone() });
            }
            if config.allowed_patch_roots.is_empty()
                || !config
                    .allowed_patch_roots
                    .iter()
                    .any(|root| same_path(root, patch) || is_under(root, patch))
            {
                return Err(DshNativeError::PatchDenied { path: patch.clone() });
            }
        }
        if let Some(surface) = compatibility.surface(self.surface.as_str()) {
            if surface.support != "supported" {
                return Err(DshNativeError::UnsupportedProfile {
                    profile: config.profile.clone(),
                    reason: format!(
                        "surface {} is {:?}: {}",
                        surface.name, surface.support, surface.reason
                    ),
                });
            }
        } else {
            return Err(DshNativeError::Compatibility {
                reason: format!("surface {} is not declared", self.surface.as_str()),
            });
        }
        if let SessionSelection::Resume { session_id } = &self.session {
            if !super::util::safe_session_id(session_id) {
                return Err(DshNativeError::InvalidSessionId {
                    session_id: session_id.clone(),
                });
            }
        }
        Ok(())
    }

    fn rights_checked(&self) -> Result<()> {
        if !PermissionPreset::ALL.contains(&self.rights.preset) {
            return Err(DshNativeError::PermissionDenied {
                preset: self.rights.preset,
                approval: self.rights.approval,
            });
        }
        if !ApprovalPolicy::ALL.contains(&self.rights.approval) {
            return Err(DshNativeError::PermissionDenied {
                preset: self.rights.preset,
                approval: self.rights.approval,
            });
        }
        Ok(())
    }
}

fn is_under(root: &std::path::Path, child: &std::path::Path) -> bool {
    let (Ok(root), Ok(child)) = (
        std::fs::canonicalize(root),
        std::fs::canonicalize(child),
    ) else {
        return false;
    };
    child.starts_with(root)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PatchRef {
    pub path: PathBuf,
    pub sha256: String,
    pub bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NativeCommandPlan {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    /// Environment additions only. The host merges these without replacing
    /// its managed environment (including the launcher-provided cargo target).
    pub env: Vec<(String, String)>,
    pub display: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LaunchPlan {
    pub command: NativeCommandPlan,
    pub stdin: Vec<u8>,
    pub surface: NativeSurface,
    pub selection: SessionSelection,
    pub expected_session_id: Option<String>,
    pub session_key: NativeSessionKey,
    pub claim: CustodyClaim,
    pub patches: Vec<PatchRef>,
    /// The stored native permissions when this plan resumes a saved session;
    /// the host can show a rights change instead of silently applying one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resumed_permissions: Option<NativePermissions>,
    pub display: String,
}

impl LaunchPlan {
    pub fn task(&self) -> Option<String> {
        String::from_utf8(self.stdin.clone()).ok()
    }

    pub fn bounded_task(&self) -> String {
        let text = String::from_utf8_lossy(&self.stdin);
        let trimmed = text.trim_end_matches(['\r', '\n']);
        let (bounded, _) = truncate_utf8(trimmed, MAX_TASK_BYTES);
        bounded
    }
}
