//! Release manifest identity and artifact verification.
//!
//! The bundle shape is verified by the single validator in the execution
//! authority (`fractal_execution::release_bundle`). This module keeps the
//! packaging API stable and maps its bounded errors into `ReleaseError`;
//! there is no second, differently strict validator.

use crate::error::{ReleaseError, Result};
use std::path::{Path, PathBuf};

pub use fractal_execution::release_bundle::{
    Artifact, ProfileCheck, ReleaseManifest, VerifiedArtifact, VerifyReport, artifact_role, now_ms,
    MAX_MANIFEST_BYTES,
};

/// One manifest inspection whose per-artifact and whole-bundle outcomes carry
/// the packaging error type. The digest stays available even when decoding or
/// verification fails, exactly as the shared validator reports it.
pub struct ManifestInspection {
    pub sha256: String,
    pub artifacts: Vec<(PathBuf, Result<VerifiedArtifact>)>,
    pub verification: Result<VerifyReport>,
}

fn map_error(error: fractal_execution::release_bundle::BundleError) -> ReleaseError {
    ReleaseError::new(error.code, error.detail)
}

pub fn load_manifest(path: &Path) -> Result<ReleaseManifest> {
    fractal_execution::release_bundle::load_manifest(path).map_err(map_error)
}

pub fn verify_manifest(path: &Path) -> Result<VerifyReport> {
    fractal_execution::release_bundle::verify_manifest(path).map_err(map_error)
}

pub fn inspect_manifest(path: &Path) -> Result<ManifestInspection> {
    let inspection = fractal_execution::release_bundle::inspect_manifest(path).map_err(map_error)?;
    Ok(ManifestInspection {
        sha256: inspection.sha256,
        artifacts: inspection
            .artifacts
            .into_iter()
            .map(|(path, result)| (path, result.map_err(map_error)))
            .collect(),
        verification: inspection.verification.map_err(map_error),
    })
}
