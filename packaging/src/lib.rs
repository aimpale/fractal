//! Fractal release/recovery utility.
//!
//! The library owns no product database and no second release registry. It
//! verifies the existing release manifest, executes the selected host binary
//! against fresh synthetic homes, checks the existing state/memory readers, and
//! restores through `fractal_mem::Memory::restore`.

pub mod cold;
pub mod error;
pub mod hash;
pub mod home;
pub mod lifetime;
pub mod manifest;
pub mod reader;
pub mod restore;
pub mod state;

pub use error::{ReleaseError, Result};
pub use manifest::{load_manifest, verify_manifest, ReleaseManifest, VerifyReport};
