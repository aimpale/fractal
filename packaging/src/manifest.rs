//! Release manifest identity and artifact verification.
//!
//! The current producer manifest is the existing `releases/<id>/release.json`
//! shape (`source`, `runtime_source`, `artifacts[]`, `profile`). This module
//! accepts those bytes directly and adds no new release registry.

use crate::error::{ReleaseError, Result};
use crate::hash::{is_commit_hex, is_sha256_hex, sha256_file};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ReleaseManifest {
    pub schema: String,
    pub release_id: Option<String>,
    pub source: String,
    pub runtime_source: Option<String>,
    pub profile: Option<String>,
    pub artifacts: Vec<Artifact>,
    pub saved_utc: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Artifact {
    pub path: String,
    pub sha256: String,
    pub bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VerifiedArtifact {
    pub role: String,
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProfileCheck {
    pub path: String,
    pub exists: bool,
    pub is_dir: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VerifyReport {
    pub ok: bool,
    pub manifest_path: String,
    pub manifest_sha256: String,
    pub source: String,
    pub runtime_source: Option<String>,
    pub profile: Option<ProfileCheck>,
    pub host_binary: String,
    pub artifacts: Vec<VerifiedArtifact>,
    pub warnings: Vec<String>,
    pub verified_at_ms: u64,
}

pub fn load_manifest(path: &Path) -> Result<ReleaseManifest> {
    let metadata = fs::metadata(path)
        .map_err(|e| ReleaseError::new("manifest_missing", format!("{}: {e}", path.display())))?;
    if metadata.len() > MAX_MANIFEST_BYTES {
        return Err(ReleaseError::new(
            "manifest_too_large",
            format!("{}: {} bytes", path.display(), metadata.len()),
        ));
    }
    let bytes = fs::read(path)?;
    serde_json::from_slice(&bytes)
        .map_err(|e| ReleaseError::new("manifest_json", format!("{}: {e}", path.display())))
}

pub fn verify_manifest(path: &Path) -> Result<VerifyReport> {
    let manifest_path = fs::canonicalize(path)
        .map_err(|e| ReleaseError::new("manifest_missing", format!("{}: {e}", path.display())))?;
    let manifest = load_manifest(&manifest_path)?;
    let parent = manifest_path
        .parent()
        .ok_or_else(|| ReleaseError::new("manifest_path", "manifest has no parent"))?;

    if !is_commit_hex(&manifest.source) {
        return Err(ReleaseError::new(
            "invalid_source",
            format!("source is not a 40-hex commit: {}", manifest.source),
        ));
    }
    if let Some(runtime) = &manifest.runtime_source {
        if !is_commit_hex(runtime) {
            return Err(ReleaseError::new(
                "invalid_runtime_source",
                format!("runtime_source is not a 40-hex commit: {runtime}"),
            ));
        }
    }
    if manifest.artifacts.is_empty() {
        return Err(ReleaseError::new("manifest_no_artifacts", "artifacts[] is empty"));
    }

    let mut artifacts = Vec::with_capacity(manifest.artifacts.len());
    let mut seen = HashSet::new();
    let mut host_binary: Option<PathBuf> = None;
    let mut warnings = Vec::new();
    for artifact in &manifest.artifacts {
        if artifact.path.trim().is_empty() {
            return Err(ReleaseError::new("artifact_empty_path", "artifact path is empty"));
        }
        if !is_sha256_hex(&artifact.sha256) {
            return Err(ReleaseError::new(
                "artifact_bad_sha256",
                format!("{}: declared sha256 is not 64 hex", artifact.path),
            ));
        }
        let named = Path::new(&artifact.path);
        let resolved = if named.is_absolute() {
            named.to_path_buf()
        } else {
            parent.join(named)
        };
        let canonical = fs::canonicalize(&resolved).map_err(|e| {
            ReleaseError::new("artifact_missing", format!("{}: {e}", resolved.display()))
        })?;
        if !seen.insert(canonical.clone()) {
            return Err(ReleaseError::new(
                "duplicate_artifact",
                canonical.display().to_string(),
            ));
        }
        let metadata = fs::metadata(&canonical)?;
        if !metadata.is_file() {
            return Err(ReleaseError::new(
                "artifact_not_file",
                canonical.display().to_string(),
            ));
        }
        if metadata.len() != artifact.bytes {
            return Err(ReleaseError::new(
                "artifact_size_mismatch",
                format!(
                    "{}: declared {} bytes, actual {}",
                    canonical.display(),
                    artifact.bytes,
                    metadata.len()
                ),
            ));
        }
        let actual_sha = sha256_file(&canonical)?;
        if actual_sha != artifact.sha256.to_ascii_lowercase() {
            return Err(ReleaseError::new(
                "artifact_hash_mismatch",
                format!(
                    "{}: declared {}, actual {}",
                    canonical.display(),
                    artifact.sha256,
                    actual_sha
                ),
            ));
        }
        let name = canonical
            .file_name()
            .map(|n| n.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let role = if name == "fractal.exe" {
            if host_binary.is_none() {
                host_binary = Some(canonical.clone());
            }
            "host_cli"
        } else if name == "fractal-window.exe" {
            "window_client"
        } else {
            "other"
        };
        artifacts.push(VerifiedArtifact {
            role: role.into(),
            path: canonical.display().to_string(),
            bytes: metadata.len(),
            sha256: actual_sha,
        });
    }

    let host_binary = host_binary.ok_or_else(|| {
        ReleaseError::new("host_binary_missing", "artifacts[] has no fractal.exe")
    })?;

    let profile = manifest.profile.as_ref().map(|declared| {
        let named = Path::new(declared);
        let resolved = if named.is_absolute() {
            named.to_path_buf()
        } else {
            parent.join(named)
        };
        let metadata = fs::metadata(&resolved);
        ProfileCheck {
            path: resolved.display().to_string(),
            exists: metadata.is_ok(),
            is_dir: metadata.map(|m| m.is_dir()).unwrap_or(false),
        }
    });
    if let Some(profile) = &profile {
        if !profile.exists || !profile.is_dir {
            return Err(ReleaseError::new(
                "profile_missing",
                format!("profile is not a present directory: {}", profile.path),
            ));
        }
    } else {
        warnings.push("release manifest does not declare a native profile".into());
    }
    if let Some(runtime) = &manifest.runtime_source {
        if !manifest.source.eq_ignore_ascii_case(runtime) {
            warnings.push(format!(
                "runtime_source differs from test-only source: {runtime} vs {}",
                manifest.source
            ));
        }
    }
    if !artifacts.iter().any(|a| a.role == "window_client") {
        warnings.push("release manifest has no fractal-window.exe (CLI-only release)".into());
    }

    Ok(VerifyReport {
        ok: true,
        manifest_path: manifest_path.display().to_string(),
        manifest_sha256: sha256_file(&manifest_path)?,
        source: manifest.source,
        runtime_source: manifest.runtime_source,
        profile,
        host_binary: host_binary.display().to_string(),
        artifacts,
        warnings,
        verified_at_ms: now_ms(),
    })
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
