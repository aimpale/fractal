//! Acceptance distinctions for the after-working-window QA lane.
//!
//! Product stores, window text and memory hooks stay with their owners.
//! These functions are the distinctions this lane executes: identity routing,
//! receipt versus application, UI projection, hint provenance and terminal
//! custody. [`bind`] classifies pinned production text so a divergence can be
//! named; it does not patch that text.

pub mod bind;
pub mod custody;
pub mod d4;
pub mod g2;
pub mod s3;
