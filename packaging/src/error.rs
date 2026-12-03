//! Bounded, explicit errors. A refusal is not an unknown effect and never
//! triggers an automatic retry.

use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseError {
    pub code: String,
    pub detail: String,
}

impl ReleaseError {
    pub fn new(code: impl Into<String>, detail: impl Into<String>) -> Self {
        Self { code: code.into(), detail: detail.into() }
    }
}

impl fmt::Display for ReleaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.detail)
    }
}

impl std::error::Error for ReleaseError {}

impl From<std::io::Error> for ReleaseError {
    fn from(error: std::io::Error) -> Self {
        Self::new("io", error.to_string())
    }
}

impl From<serde_json::Error> for ReleaseError {
    fn from(error: serde_json::Error) -> Self {
        Self::new("json", error.to_string())
    }
}

impl From<rusqlite::Error> for ReleaseError {
    fn from(error: rusqlite::Error) -> Self {
        Self::new("sqlite", error.to_string())
    }
}

impl From<fractal_mem::error::MemError> for ReleaseError {
    fn from(error: fractal_mem::error::MemError) -> Self {
        let code = match &error {
            fractal_mem::error::MemError::FutureSchema { .. } => "future_mem_schema",
            fractal_mem::error::MemError::Incompatible(_) => "incompatible_mem_store",
            fractal_mem::error::MemError::Verify(_) => "mem_verify_failed",
            fractal_mem::error::MemError::NotFound { .. } => "mem_not_found",
            fractal_mem::error::MemError::Conflict { .. } => "mem_conflict",
            fractal_mem::error::MemError::Busy(_) => "mem_busy",
            _ => "mem_error",
        };
        Self::new(code, error.to_string())
    }
}

impl From<fractal_execution::release_bundle::BundleError> for ReleaseError {
    fn from(error: fractal_execution::release_bundle::BundleError) -> Self {
        Self::new(error.code, error.detail)
    }
}

pub type Result<T> = std::result::Result<T, ReleaseError>;
