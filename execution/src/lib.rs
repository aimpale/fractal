//! Fractal common execution authority.
//!
//! The library owns the single per-home host: logical state, native adapter
//! sessions, the demand-host IPC door, and the coordinated Codex(read-only) в†’
//! official dsh(workspace-write) work path. Slint stays in the window crate.

pub mod admission;
pub mod attachments;
pub mod bounded;
mod owned_io;
pub mod backend;
pub mod queue;
pub mod journal;
pub mod viewer;
pub mod client;
pub mod codebox_bridge;
pub mod codex_tool_hint;
pub mod delegation;
pub mod diagnostics;
pub mod dsh_native;
pub mod handoff;
pub mod host;
pub mod history;
mod health;
pub mod instructions;
pub mod install;
pub mod ipc;
pub mod memory;
pub mod model;
#[cfg(windows)]
pub mod managed_terminal;
#[cfg(windows)]
pub mod terminal_wire;
#[cfg(windows)]
pub mod native_bridge;
pub mod native_display;
#[cfg(windows)]
pub mod native_socket;
pub mod passport;
pub mod presentation;
pub mod release_bundle;
pub mod protocol;
pub mod proposal;
pub mod source_impact;
pub mod store;
pub mod work;
pub mod workbench_owner;

pub use presentation::{
    ActivityView, AttachmentRef, CapabilityView, ChatSendResult, ConfigView, DraftAck,
    Cursor, HistoryFragment, HistoryHead, HistoryPage, InstructionDelivery, NativeCommand, Page,
    PermissionView, ProjectSummary, RecoveryView, RuntimeView, SessionSummary, SessionView,
    TimingView,
    DraftSetRequest, ChatSendRequest, ChatConfigRequest, NativeCommandRequest, ContinueRequest,
};

pub use model::{
    AppState, ChatMessage, Choice, CommandReceipt, ConfirmedAddressedReplacement, ModelChoice,
    Project, ReceiptRecord, ResultRef, Session, WorkFactRecord, WorkRecord, MODE_ADDRESSED_RETURN_V1,
    MODE_CHAT, MODE_CODEX_DSH_PRIVATE_V1, STATE_VERSION,
};
