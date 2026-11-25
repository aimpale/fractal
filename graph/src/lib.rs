//! fgraph: read-only, deterministic impact projection for Fractal.
//!
//! The accepted index is a derivative SQLite projection. Project files and Git
//! metadata are only read. Query answers always carry a versioned envelope with
//! snapshot freshness, declared coverage and explicit unknowns.

pub mod build;
pub mod extract;
pub mod fallback;
pub mod fragment;
pub mod index;
pub mod model;
pub mod policy;
pub mod resolve;
pub mod scan;
pub mod service;

pub use model::{Envelope, INDEX_SCHEMA, ENVELOPE_SCHEMA};
