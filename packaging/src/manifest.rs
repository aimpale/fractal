//! Release manifest identity and artifact verification.
//!
//! The current producer manifest is the existing `releases/<id>/release.json`
//! shape (`source`, `runtime_source`, `artifacts[]`, `runtime_resources[]`,
//! `profile`). This module accepts those bytes directly and adds no new
//! release registry. `artifacts[]` names the release EXEs; `runtime_resources[]`
//! names the committed files copied under `resources/`. Both groups are
//! byte-checked, but only `artifacts[]` can fill the host and window roles.

use crate::error::{ReleaseError, Result};
use crate::hash::{is_commit_hex, is_sha256_hex, sha256_bytes, sha256_file};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::io::Read;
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
    pub runtime_resources: Vec<Artifact>,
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

pub fn artifact_role(path: &Path) -> &'static str {
    let name = path.file_name().unwrap_or_default();
    if name.eq_ignore_ascii_case("fractal.exe") {
        "host_cli"
    } else if name.eq_ignore_ascii_case("fractal-window.exe") {
        "window_client"
    } else {
        "other"
    }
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
    pub runtime_resources: Vec<VerifiedArtifact>,
    pub warnings: Vec<String>,
    pub verified_at_ms: u64,
}

fn manifest_io_error(path: &Path, error: std::io::Error) -> ReleaseError {
    let code = if error.kind() == std::io::ErrorKind::NotFound { "manifest_missing" } else { "manifest_io" };
    ReleaseError::new(code, format!("{}: {error}", path.display()))
}

fn read_manifest(path: &Path) -> Result<Vec<u8>> {
    let file = fs::File::open(path).map_err(|e| manifest_io_error(path, e))?;
    let mut bytes = Vec::new();
    file.take(MAX_MANIFEST_BYTES + 1).read_to_end(&mut bytes).map_err(|e| manifest_io_error(path, e))?;
    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(ReleaseError::new(
            "manifest_too_large",
            format!("{}: exceeds {} bytes", path.display(), MAX_MANIFEST_BYTES),
        ));
    }
    Ok(bytes)
}

fn parse_manifest(path: &Path, bytes: &[u8]) -> Result<ReleaseManifest> {
    serde_json::from_slice(bytes)
        .map_err(|e| ReleaseError::new("manifest_json", format!("{}: {e}", path.display())))
}

pub fn load_manifest(path: &Path) -> Result<ReleaseManifest> {
    parse_manifest(path, &read_manifest(path)?)
}

/// Byte-check one declared file and reserve its canonical path.
///
/// Artifacts and runtime resources share this pass, so a resource is never
/// accepted on a weaker check than an EXE. `kind` keeps diagnostics precise
/// (`artifact_hash_mismatch` vs `resource_hash_mismatch`).
fn verify_declared(
    parent: &Path,
    item: &Artifact,
    kind: &str,
    seen: &mut HashSet<PathBuf>,
) -> Result<(PathBuf, u64, String)> {
    if item.path.trim().is_empty() {
        return Err(ReleaseError::new(
            format!("{kind}_empty_path"),
            format!("{kind} path is empty"),
        ));
    }
    if !is_sha256_hex(&item.sha256) {
        return Err(ReleaseError::new(
            format!("{kind}_bad_sha256"),
            format!("{}: declared sha256 is not 64 hex", item.path),
        ));
    }
    let named = Path::new(&item.path);
    let resolved = if named.is_absolute() {
        named.to_path_buf()
    } else {
        parent.join(named)
    };
    let canonical = fs::canonicalize(&resolved).map_err(|e| {
        ReleaseError::new(
            format!("{kind}_missing"),
            format!("{}: {e}", resolved.display()),
        )
    })?;
    if !seen.insert(canonical.clone()) {
        return Err(ReleaseError::new(
            format!("duplicate_{kind}"),
            canonical.display().to_string(),
        ));
    }
    let metadata = fs::metadata(&canonical)?;
    if !metadata.is_file() {
        return Err(ReleaseError::new(
            format!("{kind}_not_file"),
            canonical.display().to_string(),
        ));
    }
    if metadata.len() != item.bytes {
        return Err(ReleaseError::new(
            format!("{kind}_size_mismatch"),
            format!(
                "{}: declared {} bytes, actual {}",
                canonical.display(),
                item.bytes,
                metadata.len()
            ),
        ));
    }
    let actual_sha = sha256_file(&canonical)?;
    if actual_sha != item.sha256.to_ascii_lowercase() {
        return Err(ReleaseError::new(
            format!("{kind}_hash_mismatch"),
            format!(
                "{}: declared {}, actual {}",
                canonical.display(),
                item.sha256,
                actual_sha
            ),
        ));
    }
    Ok((canonical, metadata.len(), actual_sha))
}

/// The digest remains available even when decoding or verification fails.
/// Each declared executable has its own outcome, independent of its neighbours.
pub struct ManifestInspection {
    pub sha256: String,
    pub artifacts: Vec<(PathBuf, Result<VerifiedArtifact>)>,
    pub verification: Result<VerifyReport>,
}

pub fn inspect_manifest(path: &Path) -> Result<ManifestInspection> {
    inspect(path, true)
}

pub fn verify_manifest(path: &Path) -> Result<VerifyReport> {
    inspect(path, false)?.verification
}

fn inspect(path: &Path, collect_artifacts: bool) -> Result<ManifestInspection> {
    let manifest_path = fs::canonicalize(path).map_err(|e| manifest_io_error(path, e))?;
    let bytes = read_manifest(&manifest_path)?;
    let sha256 = sha256_bytes(&bytes);
    let mut artifacts = Vec::new();
    let verification = parse_manifest(&manifest_path, &bytes).and_then(|manifest| {
        verify_contents(&manifest_path, manifest, &sha256, collect_artifacts.then_some(&mut artifacts))
    });
    Ok(ManifestInspection { sha256, artifacts, verification })
}

fn verify_contents(
    manifest_path: &Path,
    manifest: ReleaseManifest,
    manifest_sha256: &str,
    mut inspection: Option<&mut Vec<(PathBuf, Result<VerifiedArtifact>)>>,
) -> Result<VerifyReport> {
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
    let mut runtime_resources = Vec::with_capacity(manifest.runtime_resources.len());
    let mut seen = HashSet::new();
    let mut warnings = Vec::new();
    let mut first_error = None;
    for artifact in &manifest.artifacts {
        let result = verify_declared(parent, artifact, "artifact", &mut seen).map(|(path, bytes, sha256)| {
            VerifiedArtifact { role: artifact_role(&path).into(), path: path.display().to_string(), bytes, sha256 }
        });
        if let Some(checks) = &mut inspection {
            checks.push((parent.join(&artifact.path), result.clone()));
        }
        match result {
            Ok(verified) => artifacts.push(verified),
            Err(error) if inspection.is_none() => return Err(error),
            Err(error) => { first_error.get_or_insert(error); }
        }
    }
    if let Some(error) = first_error {
        return Err(error);
    }

    // Resources use the same byte pass but never enter the artifact roles
    // above: a resource named fractal.exe cannot satisfy the host check.
    for resource in &manifest.runtime_resources {
        let (canonical, bytes, actual_sha) =
            verify_declared(parent, resource, "resource", &mut seen)?;
        runtime_resources.push(VerifiedArtifact {
            role: "runtime_resource".into(),
            path: canonical.display().to_string(),
            bytes,
            sha256: actual_sha,
        });
    }

    let host_binary = artifacts.iter().find(|a| a.role == "host_cli").map(|a| a.path.clone()).ok_or_else(|| {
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
        manifest_sha256: manifest_sha256.into(),
        source: manifest.source,
        runtime_source: manifest.runtime_source,
        profile,
        host_binary,
        artifacts,
        runtime_resources,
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
