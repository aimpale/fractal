//! Fractal control backend: a small owner of logical work, authority and native
//! attempt/result lifecycle around existing native CLI loops.
//!
//! This crate intentionally does not implement an agent loop, an ACP/MCP
//! universal adapter, a scheduler, a daemon, or a second fork loop.  Native
//! CLIs keep their own loops, tools and auth.  The owner records only the
//! authority and the durable handoff around them.

pub mod authority;
pub mod codex;
pub mod dsh;
pub mod evidence;
pub mod ids;
pub mod model;
pub mod process;
pub mod route;
pub mod runtime;
pub mod scheduler;
pub mod scope;
pub mod store;
mod source_copy;
pub mod transport;

pub use authority::{AuthorityError, Owner};
pub use model::*;
pub use store::{ControlError, Store};
