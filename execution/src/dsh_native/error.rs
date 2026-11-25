//! Typed failures for the isolated native dsh adapter.

use super::config::{ApprovalPolicy, PermissionPreset};
use std::fmt;
use std::path::PathBuf;

pub type Result<T> = std::result::Result<T, DshNativeError>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DshNativeError {
    InvalidConfig {
        field: String,
        reason: String,
    },
    MissingPath {
        kind: String,
        path: PathBuf,
    },
    NotAFile {
        kind: String,
        path: PathBuf,
    },
    NotADirectory {
        kind: String,
        path: PathBuf,
    },
    UnsupportedProfile {
        profile: String,
        reason: String,
    },
    UnsupportedVersion {
        expected: String,
        observed: String,
    },
    Compatibility {
        reason: String,
    },
    PermissionDenied {
        preset: PermissionPreset,
        approval: ApprovalPolicy,
    },
    AdditionalDirDenied {
        path: PathBuf,
    },
    PatchDenied {
        path: PathBuf,
    },
    PatchMissing {
        path: PathBuf,
    },
    InvalidSessionId {
        session_id: String,
    },
    SessionUnavailable {
        session_id: String,
    },
    SessionMismatch {
        assigned: String,
        observed: String,
    },
    CwdMismatch {
        expected: PathBuf,
        observed: PathBuf,
    },
    CustodyRefused {
        session_id: String,
        owner: String,
    },
    UnboundSession,
    LiveProtocol {
        detail: String,
    },
    OversizedLine {
        bytes: u64,
        limit: u64,
    },
    History {
        session_id: String,
        reason: String,
    },
    DecoderRequired {
        path: PathBuf,
    },
    UnsupportedProjectionVersion {
        observed: u64,
        supported: u64,
    },
    Io {
        path: PathBuf,
        reason: String,
    },
}

impl fmt::Display for DshNativeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig { field, reason } => {
                write!(formatter, "invalid native dsh config field {field}: {reason}")
            }
            Self::MissingPath { kind, path } => {
                write!(formatter, "missing native dsh {kind}: {}", path.display())
            }
            Self::NotAFile { kind, path } => {
                write!(formatter, "native dsh {kind} is not a file: {}", path.display())
            }
            Self::NotADirectory { kind, path } => {
                write!(
                    formatter,
                    "native dsh {kind} is not a directory: {}",
                    path.display()
                )
            }
            Self::UnsupportedProfile { profile, reason } => {
                write!(formatter, "native dsh profile {profile} is not supported: {reason}")
            }
            Self::UnsupportedVersion { expected, observed } => write!(
                formatter,
                "native dsh version mismatch: expected {expected}, observed {observed}"
            ),
            Self::Compatibility { reason } => {
                write!(formatter, "native dsh compatibility contract is invalid: {reason}")
            }
            Self::PermissionDenied { preset, approval } => write!(
                formatter,
                "native rights grant does not allow {} with approval {}",
                preset.as_str(),
                approval.as_str()
            ),
            Self::AdditionalDirDenied { path } => {
                write!(formatter, "native rights grant does not allow additional dir {}", path.display())
            }
            Self::PatchDenied { path } => {
                write!(formatter, "native profile patch is outside the allowed roots: {}", path.display())
            }
            Self::PatchMissing { path } => {
                write!(formatter, "native profile patch does not exist: {}", path.display())
            }
            Self::InvalidSessionId { session_id } => {
                write!(formatter, "invalid native session id: {session_id:?}")
            }
            Self::SessionUnavailable { session_id } => {
                write!(formatter, "native session is not available for adoption: {session_id}")
            }
            Self::SessionMismatch { assigned, observed } => write!(
                formatter,
                "native session custody mismatch: assigned {assigned}, observed {observed}"
            ),
            Self::CwdMismatch { expected, observed } => write!(
                formatter,
                "native session cwd mismatch: expected {}, observed {}",
                expected.display(),
                observed.display()
            ),
            Self::CustodyRefused { session_id, owner } => write!(
                formatter,
                "native session {session_id} is already owned by {owner}"
            ),
            Self::UnboundSession => {
                write!(formatter, "native dsh event arrived before the session binding")
            }
            Self::LiveProtocol { detail } => {
                write!(formatter, "native dsh live protocol fault: {detail}")
            }
            Self::OversizedLine { bytes, limit } => {
                write!(formatter, "native dsh line is {bytes} bytes, over the {limit} byte limit")
            }
            Self::History { session_id, reason } => {
                write!(formatter, "native dsh history for {session_id}: {reason}")
            }
            Self::DecoderRequired { path } => write!(
                formatter,
                "native dsh log {} is zstd-compressed; a supported decoder is required",
                path.display()
            ),
            Self::UnsupportedProjectionVersion { observed, supported } => write!(
                formatter,
                "native dsh projection version {observed} is not supported (reader supports {supported})"
            ),
            Self::Io { path, reason } => {
                write!(formatter, "native dsh I/O at {}: {reason}", path.display())
            }
        }
    }
}

impl std::error::Error for DshNativeError {}
