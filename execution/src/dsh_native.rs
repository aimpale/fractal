//! D3 native dsh adapter — the ordinary shipped `headless` profile as a second
//! main surface.
//!
//! What this module owns:
//! * exact launch plan for the installed CLI (`--profile`, `--json`,
//!   `--session-id`, `--permission-mode`, `--approval-policy`, `--add-dir`,
//!   optional `--patch`), with `DSH_HOME`/`DSH_AGENTS_HOME` additions only;
//! * strict parser for the shipped `--json` run stream;
//! * session/instance-keyed custody, so one cwd or project is not one session;
//! * read-only native projection/history and the bounded durable-log decoder
//!   command plan (the host owns process custody);
//! * an honest capability report: native model/effort are observed, never set.
//!
//! What this module deliberately does not own:
//! * the host process/PTY, `backend.rs` registration, shared DTOs and rendering
//!   (integrator);
//! * a new model loop, GUI input, auth or a new endpoint;
//! * the g4 common tool surface or memory delivery plugin (external owners).
//!
//! The module is self-contained so it compiles both as `crate::dsh_native` and
//! standalone via `execution/tests/dsh_native.rs`.

#![allow(dead_code)] // the integrator's lib/backend glue registers this finished seam
#![allow(unused_imports)] // re-exports are the public seam consumed after integration

// Explicit submodule paths keep the adapter identical whether it is registered
// as `crate::dsh_native` or included standalone by the focused test.
#[path = "dsh_native/capability.rs"]
mod capability;
#[path = "dsh_native/config.rs"]
mod config;
#[path = "dsh_native/error.rs"]
mod error;
#[path = "dsh_native/event.rs"]
mod event;
#[path = "dsh_native/history.rs"]
mod history;
#[path = "dsh_native/plan.rs"]
mod plan;
#[path = "dsh_native/runtime.rs"]
mod runtime;
#[path = "dsh_native/session.rs"]
mod session;
#[path = "dsh_native/util.rs"]
mod util;

pub use capability::{
    CapabilityReport, CancelCapability, CommonCapabilityBinding, HistoryCapability,
    PermissionCapability, SelectionCapability, SurfaceCapability, build_report,
};
pub use config::{
    ADAPTER, ADAPTER_SCHEMA, ApprovalPolicy, COMPATIBILITY_JSON, Compatibility, DshNativeConfig,
    NativeCli, NativeSurface, PermissionPreset, RightsGrant, RightsRequest, SUPPORTED_DSH_VERSION,
    ConfirmedScope, SessionSelection, normalize_version, request_for_confirmed_scope,
};
pub use error::{DshNativeError, Result};
pub use event::{
    CancelDecision, CancelState, ExitObservation, FinalEvent, LiveEvent, LiveSession, NativePhase,
    ToolCallRef, ToolResultRef, ToolStatus, TurnOutcome, TurnReason, TurnStateKind, Usage,
    UsageTotals, parse_live_line,
};
pub use history::{
    AdapterDefaults, ApprovalState, ContextPressure, Effort, EventCounts, InboxState, JobState,
    LogDeliveryReceipt, ModelRoute, NativeHomeReader, NativePermissions, PROJECTION_CACHE_DIR,
    ProjectionUsage, SUPPORTED_PROJECTION_VERSION, SESSION_LOG_FILENAME, SESSION_PLAIN_FILENAME,
    SessionContext, SessionEvent, SessionIdentity, SessionList, SessionListSkip, SessionLogParser,
    SessionProjection, SessionSnapshot, SessionSummary, TranscriptItem, UserQuestionsState,
    parse_jsonl,
};
pub use plan::{LaunchPlan, LaunchRequest, NativeCommandPlan, PatchRef};
pub use runtime::NativeMain;
pub use session::{
    CustodyClaim, CustodyLease, NativeBinding, NativeSessionKey, SessionCustody,
};

use self::util::{sha256_file, same_path};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// One adapter instance is one execution owner. Custody is instance/session
/// keyed, not a project-global lease.
pub struct DshNativeAdapter {
    config: DshNativeConfig,
    compatibility: Compatibility,
    custody: Arc<Mutex<SessionCustody>>,
}

impl DshNativeAdapter {
    pub fn new(config: DshNativeConfig) -> Result<Self> {
        config.validate()?;
        let compatibility = Compatibility::embedded()?;
        Ok(Self {
            config,
            compatibility,
            custody: Arc::new(Mutex::new(SessionCustody::new())),
        })
    }

    pub fn config(&self) -> &DshNativeConfig {
        &self.config
    }

    pub fn compatibility(&self) -> &Compatibility {
        &self.compatibility
    }

    pub fn verify_version(&self, observed: &str) -> Result<()> {
        self.config.verify_version(observed)
    }

    pub fn plan(&self, request: &LaunchRequest) -> Result<LaunchPlan> {
        request.validate(&self.config, &self.compatibility)?;
        let reader = NativeHomeReader::new(&self.config.home)?;
        let instance_id = uuid::Uuid::new_v4().to_string();
        let (session_key, expected_session_id, resumed_permissions) = match &request.session {
            SessionSelection::New => (
                NativeSessionKey::new(
                    format!("pending-{instance_id}"),
                    &self.config.cwd,
                    &self.config.profile,
                )?,
                None,
                None,
            ),
            SessionSelection::Resume { session_id } => {
                let projection = reader.projection(session_id).map_err(|error| match error {
                    DshNativeError::History { .. } => DshNativeError::SessionUnavailable {
                        session_id: session_id.clone(),
                    },
                    other => other,
                })?;
                if !same_path(&projection.cwd, &self.config.cwd) {
                    return Err(DshNativeError::CwdMismatch {
                        expected: self.config.cwd.clone(),
                        observed: projection.cwd.clone(),
                    });
                }
                if let Some(working_directory) = &projection.working_directory {
                    if !same_path(working_directory, &self.config.cwd) {
                        return Err(DshNativeError::CwdMismatch {
                            expected: self.config.cwd.clone(),
                            observed: working_directory.clone(),
                        });
                    }
                }
                (
                    NativeSessionKey::new(
                        session_id,
                        &self.config.cwd,
                        &self.config.profile,
                    )?,
                    Some(session_id.to_string()),
                    projection.permissions.clone(),
                )
            }
        };
        let mut patches = Vec::with_capacity(request.patches.len());
        for patch in &request.patches {
            let (sha256, bytes) = sha256_file(patch).map_err(|reason| DshNativeError::Io {
                path: patch.clone(),
                reason,
            })?;
            patches.push(PatchRef {
                path: patch.clone(),
                sha256,
                bytes,
            });
        }
        let mut args = vec![
            "--profile".to_string(),
            self.config.profile.clone(),
        ];
        for patch in &request.patches {
            args.push("--patch".to_string());
            args.push(patch.display().to_string());
        }
        if request.surface.is_json() {
            args.push("--json".to_string());
        }
        if let Some(session_id) = &expected_session_id {
            args.push("--session-id".to_string());
            args.push(session_id.clone());
        }
        args.push("--permission-mode".to_string());
        args.push(request.rights.preset.as_str().to_string());
        args.push("--approval-policy".to_string());
        args.push(request.rights.approval.as_str().to_string());
        for dir in &request.rights.additional_dirs {
            args.push("--add-dir".to_string());
            args.push(dir.display().to_string());
        }
        args.push("-".to_string());
        let mut env = vec![(
            "DSH_HOME".to_string(),
            self.config.home.display().to_string(),
        )];
        if let Some(agents_home) = &self.config.agents_home {
            env.push((
                "DSH_AGENTS_HOME".to_string(),
                agents_home.display().to_string(),
            ));
        }
        let display = format!(
            "{} <task on stdin>",
            config::command_display(&self.config.cli.program, &args)
        );
        let mut claim = CustodyClaim::new(self.config.owner_epoch, &self.config.terminal_token);
        if let Some(renderer) = &self.config.renderer_token {
            claim = claim.with_renderer(renderer.clone());
        }
        let mut stdin = request.task.clone().into_bytes();
        stdin.push(b'\n');
        Ok(LaunchPlan {
            command: NativeCommandPlan {
                program: self.config.cli.program.clone(),
                args,
                cwd: self.config.cwd.clone(),
                env,
                display: display.clone(),
            },
            stdin,
            surface: request.surface,
            selection: request.session.clone(),
            expected_session_id,
            session_key,
            claim,
            patches,
            display,
            resumed_permissions,
        })
    }

    pub fn attach(&self, plan: LaunchPlan) -> Result<NativeMain> {
        NativeMain::new(plan, self.custody.clone())
    }

    pub fn capabilities(
        &self,
        projection: Option<&SessionProjection>,
        snapshot: Option<&SessionSnapshot>,
    ) -> CapabilityReport {
        capability::build_report(&self.config, &self.compatibility, projection, snapshot)
    }

    pub fn list_sessions(&self) -> Result<SessionList> {
        Ok(NativeHomeReader::new(&self.config.home)?.list())
    }

    pub fn projection(&self, session_id: &str) -> Result<SessionProjection> {
        NativeHomeReader::new(&self.config.home)?.projection(session_id)
    }

    pub fn locate_log(&self, session_id: &str) -> Result<Option<PathBuf>> {
        NativeHomeReader::new(&self.config.home)?.locate_log(session_id)
    }

    pub fn read_plain_log(&self, session_id: &str) -> Result<Option<String>> {
        NativeHomeReader::new(&self.config.home)?.read_plain_log(session_id)
    }

    pub fn node_zstd_command(
        &self,
        node: &std::path::Path,
        session_id: &str,
    ) -> Result<NativeCommandPlan> {
        NativeHomeReader::new(&self.config.home)?.node_zstd_command(node, session_id)
    }

    pub fn parse_session_log(&self, jsonl: &str) -> SessionSnapshot {
        parse_jsonl(jsonl)
    }

    pub fn custody_len(&self) -> usize {
        self.custody
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .len()
    }
}
