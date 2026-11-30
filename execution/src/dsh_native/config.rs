//! Native dsh profile, rights and compatibility contract.
//!
//! The adapter does not set the model or effort env/config. The ordinary CLI
//! owns its loop and its native profile; the adapter only builds the exact
//! supported launch and reads the native observations back.

use super::error::{DshNativeError, Result};
use super::util::{read_bounded, safe_profile_name};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const ADAPTER: &str = "dsh-native";
pub const ADAPTER_SCHEMA: &str = "fractal.d3.native_dsh.v1";
pub const SUPPORTED_DSH_VERSION: &str = "0.2.2-rc.1";
pub const COMPATIBILITY_SCHEMA: &str = "fractal.d3.native_dsh.compatibility.v1";
pub const COMPATIBILITY_JSON: &str =
    include_str!("../../resources/native-dsh/compatibility.json");

pub const MAX_EVENT_LINE_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_FINAL_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_TEXT_EVENT_BYTES: usize = 256 * 1024;
pub const MAX_TOOL_RESULT_BYTES: usize = 64 * 1024;
pub const MAX_TOOL_INPUT_BYTES: usize = 64 * 1024;
pub const MAX_TASK_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_PATCHES: usize = 8;
pub const MAX_ADDITIONAL_DIRS: usize = 16;
pub const MAX_SESSIONS_LISTED: usize = 4096;
pub const MAX_TRANSCRIPT_ITEMS: usize = 10_000;
pub const MAX_TRANSCRIPT_TEXT_BYTES: usize = 16 * 1024;
pub const MAX_PROJECTION_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_PLAIN_LOG_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_TOOL_CALLS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionPreset {
    ReadOnly,
    WorkspaceWrite,
    DangerFullAccess,
}

impl PermissionPreset {
    pub const ALL: [Self; 3] = [Self::ReadOnly, Self::WorkspaceWrite, Self::DangerFullAccess];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::WorkspaceWrite => "workspace-write",
            Self::DangerFullAccess => "danger-full-access",
        }
    }

    pub fn sandbox_mode(self) -> &'static str {
        self.as_str()
    }

    pub fn default_approval(self) -> ApprovalPolicy {
        match self {
            Self::ReadOnly | Self::WorkspaceWrite => ApprovalPolicy::Ask,
            Self::DangerFullAccess => ApprovalPolicy::Never,
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|preset| preset.as_str() == value)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalPolicy {
    Ask,
    Never,
}

impl ApprovalPolicy {
    pub const ALL: [Self; 2] = [Self::Ask, Self::Never];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Never => "never",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|policy| policy.as_str() == value)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeSurface {
    /// One task per process; newline-delimited run events on stdout.
    HeadlessJson,
    /// One task per process; the final answer on stdout.
    HeadlessText,
}

impl NativeSurface {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::HeadlessJson => "headless_json",
            Self::HeadlessText => "headless_text",
        }
    }

    pub fn is_json(self) -> bool {
        matches!(self, Self::HeadlessJson)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SessionSelection {
    New,
    Resume { session_id: String },
}

impl SessionSelection {
    pub fn session_id(&self) -> Option<&str> {
        match self {
            Self::New => None,
            Self::Resume { session_id } => Some(session_id),
        }
    }
}

/// The dsh request that reproduces a confirmed origin scope exactly.
///
/// The launch is headless, so it has no prompt channel: approval stays `never`
/// and a would-be `ask` can only become a refusal, never a silent grant. Only
/// `read-only` over this workspace and a write confined to this one workspace
/// directory are representable; extra roots, unbounded access and an
/// unconfirmed binding are refused visibly instead of guessed or widened.
/// The confirmed origin scope as portable data, so this module also compiles
/// standalone (its integration test target has no host admission types).
pub enum ConfirmedScope<'a> {
    ReadOnly { root: &'a Path },
    Limited { roots: &'a [PathBuf] },
    Unbounded,
}

pub fn request_for_confirmed_scope(
    scope: ConfirmedScope<'_>,
    confirmed: bool,
    cwd: &Path,
) -> std::result::Result<RightsRequest, String> {
    use ConfirmedScope as ScopeKind;
    if !confirmed {
        return Err("область Codex не подтверждена; dsh не получит угаданных прав".into());
    }
    let at_cwd = |root: &Path| comparable(root) == comparable(cwd);
    let request = |preset| RightsRequest {
        preset,
        approval: ApprovalPolicy::Never,
        additional_dirs: Vec::new(),
    };
    match scope {
        ScopeKind::ReadOnly { root } if at_cwd(root) => Ok(request(PermissionPreset::ReadOnly)),
        ScopeKind::ReadOnly { root } => Err(format!(
            "read-only Codex был ограничен каталогом {}; это не каталог сессии",
            root.display()
        )),
        ScopeKind::Limited { roots } if roots.len() == 1 && at_cwd(&roots[0]) => {
            Ok(request(PermissionPreset::WorkspaceWrite))
        }
        ScopeKind::Limited { roots } if roots.len() == 1 => Err(format!(
            "Codex писал только в {}; dsh получил бы другой каталог",
            roots[0].display()
        )),
        ScopeKind::Limited { roots } => Err(format!(
            "подтверждённая запись Codex покрывает {} каталога; dsh ограничился бы одним",
            roots.len()
        )),
        ScopeKind::Unbounded => Err(
            "подтверждённая область Codex не ограничена каталогом; у dsh нет такого режима".into(),
        ),
    }
}

/// Two paths name the same directory only when both resolve to it. A path that
/// does not resolve still compares lexically, so a missing directory refuses
/// instead of accidentally matching a different one.
fn comparable(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NativeCli {
    pub program: PathBuf,
    #[serde(default)]
    pub expected_version: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RightsRequest {
    pub preset: PermissionPreset,
    pub approval: ApprovalPolicy,
    #[serde(default)]
    pub additional_dirs: Vec<PathBuf>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RightsGrant {
    pub allowed_presets: Vec<PermissionPreset>,
    pub allowed_approvals: Vec<ApprovalPolicy>,
    #[serde(default)]
    pub additional_dirs: Vec<PathBuf>,
}

impl RightsGrant {
    pub fn workspace_write_only() -> Self {
        Self {
            allowed_presets: vec![PermissionPreset::WorkspaceWrite],
            allowed_approvals: vec![ApprovalPolicy::Never],
            additional_dirs: Vec::new(),
        }
    }

    pub fn allows(&self, preset: PermissionPreset, approval: ApprovalPolicy) -> bool {
        self.allowed_presets.contains(&preset) && self.allowed_approvals.contains(&approval)
    }

    pub fn permits(&self, request: &RightsRequest) -> Result<()> {
        if !self.allows(request.preset, request.approval) {
            return Err(DshNativeError::PermissionDenied {
                preset: request.preset,
                approval: request.approval,
            });
        }
        if request.additional_dirs.len() > MAX_ADDITIONAL_DIRS {
            return Err(DshNativeError::InvalidConfig {
                field: "rights.additional_dirs".into(),
                reason: format!(
                    "{} additional dirs over the {} limit",
                    request.additional_dirs.len(),
                    MAX_ADDITIONAL_DIRS
                ),
            });
        }
        for requested in &request.additional_dirs {
            if !requested.is_absolute() {
                return Err(DshNativeError::AdditionalDirDenied {
                    path: requested.clone(),
                });
            }
            if !self
                .additional_dirs
                .iter()
                .any(|granted| super::util::same_path(granted, requested))
            {
                return Err(DshNativeError::AdditionalDirDenied {
                    path: requested.clone(),
                });
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DshNativeConfig {
    pub cli: NativeCli,
    /// The execution owner's own native dsh home. The host must pass the
    /// isolated/synthetic home; this adapter never invents one.
    pub home: PathBuf,
    #[serde(default)]
    pub agents_home: Option<PathBuf>,
    pub cwd: PathBuf,
    pub profile: String,
    pub grant: RightsGrant,
    #[serde(default)]
    pub allowed_patch_roots: Vec<PathBuf>,
    #[serde(default)]
    pub owner_epoch: u64,
    pub terminal_token: String,
    #[serde(default)]
    pub renderer_token: Option<String>,
}

impl DshNativeConfig {
    pub fn validate(&self) -> Result<()> {
        if !self.cli.program.is_absolute() {
            return Err(DshNativeError::InvalidConfig {
                field: "cli.program".into(),
                reason: "must be an absolute installed CLI path".into(),
            });
        }
        if !self.cli.program.is_file() {
            return Err(DshNativeError::NotAFile {
                kind: "cli.program".into(),
                path: self.cli.program.clone(),
            });
        }
        if let Some(expected) = &self.cli.expected_version {
            if expected.trim().is_empty() {
                return Err(DshNativeError::InvalidConfig {
                    field: "cli.expected_version".into(),
                    reason: "must not be empty".into(),
                });
            }
            if expected != SUPPORTED_DSH_VERSION {
                return Err(DshNativeError::UnsupportedVersion {
                    expected: SUPPORTED_DSH_VERSION.into(),
                    observed: expected.clone(),
                });
            }
        }
        if !self.home.is_absolute() {
            return Err(DshNativeError::InvalidConfig {
                field: "home".into(),
                reason: "must be an absolute directory".into(),
            });
        }
        if !self.home.is_dir() {
            return Err(DshNativeError::NotADirectory {
                kind: "home".into(),
                path: self.home.clone(),
            });
        }
        if let Some(agents_home) = &self.agents_home {
            if !agents_home.is_absolute() || !agents_home.is_dir() {
                return Err(DshNativeError::NotADirectory {
                    kind: "agents_home".into(),
                    path: agents_home.clone(),
                });
            }
        }
        if !self.cwd.is_absolute() {
            return Err(DshNativeError::InvalidConfig {
                field: "cwd".into(),
                reason: "must be an absolute directory".into(),
            });
        }
        if !self.cwd.is_dir() {
            return Err(DshNativeError::NotADirectory {
                kind: "cwd".into(),
                path: self.cwd.clone(),
            });
        }
        if !safe_profile_name(&self.profile) {
            return Err(DshNativeError::InvalidConfig {
                field: "profile".into(),
                reason: "must be a safe profile directory name".into(),
            });
        }
        let profile_dir = self.profile_dir();
        if !profile_dir.is_dir() {
            return Err(DshNativeError::NotADirectory {
                kind: "profile".into(),
                path: profile_dir,
            });
        }
        for filename in ["package.json", "cordis.yml", "cordis.patch.yml"] {
            let path = profile_dir.join(filename);
            if !path.is_file() {
                return Err(DshNativeError::NotAFile {
                    kind: format!("profile {filename}"),
                    path,
                });
            }
        }
        let bundles = self.profile_bundles()?;
        for required in ["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-headless"] {
            if !bundles.iter().any(|bundle| bundle == required) {
                return Err(DshNativeError::UnsupportedProfile {
                    profile: self.profile.clone(),
                    reason: format!("profile package.json does not declare the {required} bundle"),
                });
            }
        }
        if bundles.iter().any(|bundle| bundle.contains("acp")) {
            return Err(DshNativeError::UnsupportedProfile {
                profile: self.profile.clone(),
                reason: "the ACP profile is a different protocol and is not the ordinary dsh surface"
                    .into(),
            });
        }
        if self.grant.allowed_presets.is_empty() {
            return Err(DshNativeError::InvalidConfig {
                field: "grant.allowed_presets".into(),
                reason: "must declare at least one native preset".into(),
            });
        }
        if self.grant.allowed_approvals.is_empty() {
            return Err(DshNativeError::InvalidConfig {
                field: "grant.allowed_approvals".into(),
                reason: "must declare at least one approval policy".into(),
            });
        }
        for dir in &self.grant.additional_dirs {
            if !dir.is_absolute() || !dir.is_dir() {
                return Err(DshNativeError::AdditionalDirDenied { path: dir.clone() });
            }
        }
        for root in &self.allowed_patch_roots {
            if !root.is_absolute() || !root.is_dir() {
                return Err(DshNativeError::InvalidConfig {
                    field: "allowed_patch_roots".into(),
                    reason: format!("{} must be an absolute existing directory", root.display()),
                });
            }
        }
        if self.terminal_token.trim().is_empty() || self.terminal_token.len() > 128 {
            return Err(DshNativeError::InvalidConfig {
                field: "terminal_token".into(),
                reason: "must be a non-empty bounded terminal/instance token".into(),
            });
        }
        if let Some(renderer) = &self.renderer_token {
            if renderer.len() > 128 {
                return Err(DshNativeError::InvalidConfig {
                    field: "renderer_token".into(),
                    reason: "must be bounded".into(),
                });
            }
        }
        Ok(())
    }

    pub fn profile_dir(&self) -> PathBuf {
        self.home.join("profiles").join(&self.profile)
    }

    pub fn profile_bundles(&self) -> Result<Vec<String>> {
        let path = self.profile_dir().join("package.json");
        let bytes = read_bounded(&path, 256 * 1024).map_err(|reason| DshNativeError::Io {
            path: path.clone(),
            reason,
        })?;
        let value: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|error| DshNativeError::InvalidConfig {
                field: "profile.package.json".into(),
                reason: error.to_string(),
            })?;
        let bundles = value
            .get("dsh")
            .and_then(|dsh| dsh.get("profile"))
            .and_then(|profile| profile.get("bundles"))
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| DshNativeError::InvalidConfig {
                field: "profile.package.json".into(),
                reason: "dsh.profile.bundles must be an array".into(),
            })?;
        let mut out = Vec::with_capacity(bundles.len());
        for bundle in bundles {
            let name = bundle
                .as_str()
                .ok_or_else(|| DshNativeError::InvalidConfig {
                    field: "profile.package.json".into(),
                    reason: "every bundle must be a string".into(),
                })?;
            out.push(name.to_string());
        }
        Ok(out)
    }

    pub fn verify_version(&self, observed: &str) -> Result<()> {
        let observed = normalize_version(observed).ok_or_else(|| DshNativeError::LiveProtocol {
            detail: format!("could not parse native dsh version output: {observed:?}"),
        })?;
        if observed != SUPPORTED_DSH_VERSION {
            return Err(DshNativeError::UnsupportedVersion {
                expected: SUPPORTED_DSH_VERSION.into(),
                observed,
            });
        }
        Ok(())
    }
}

pub fn normalize_version(output: &str) -> Option<String> {
    let line = output
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    let line = line.trim_start_matches('v');
    if line.is_empty()
        || !line
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '+'))
    {
        return None;
    }
    Some(line.to_string())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Compatibility {
    pub schema: String,
    pub adapter: String,
    pub native_cli: String,
    pub native_version: String,
    pub profiles: Vec<ProfileContract>,
    pub surfaces: Vec<SurfaceContract>,
    pub permission_presets: Vec<PermissionContract>,
    pub approval_policies: Vec<String>,
    pub live_event_types: Vec<String>,
    pub session_event_types: Vec<String>,
    pub projection_version: u64,
    pub session_log: SessionLogContract,
    pub limits: LimitsContract,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProfileContract {
    pub name: String,
    pub bundles: Vec<String>,
    pub surface: String,
    pub persistent: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SurfaceContract {
    pub name: String,
    pub support: String,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PermissionContract {
    pub preset: PermissionPreset,
    pub sandbox: String,
    pub default_approval: ApprovalPolicy,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionLogContract {
    pub filename: String,
    pub plain_filename: String,
    pub format_version: u64,
    pub codec: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LimitsContract {
    pub max_event_line_bytes: u64,
    pub max_final_bytes: u64,
    pub max_text_event_bytes: u64,
    pub max_tool_result_bytes: u64,
    pub max_tool_input_bytes: u64,
    pub max_task_bytes: u64,
    pub max_patches: u64,
    pub max_additional_dirs: u64,
    pub max_sessions_listed: u64,
    pub max_transcript_items: u64,
}

impl Compatibility {
    pub fn embedded() -> Result<Self> {
        let compatibility: Self =
            serde_json::from_str(COMPATIBILITY_JSON).map_err(|error| DshNativeError::Compatibility {
                reason: error.to_string(),
            })?;
        compatibility.validate()?;
        Ok(compatibility)
    }

    pub fn validate(&self) -> Result<()> {
        if self.schema != COMPATIBILITY_SCHEMA {
            return Err(DshNativeError::Compatibility {
                reason: format!("unexpected schema {:?}", self.schema),
            });
        }
        if self.adapter != ADAPTER {
            return Err(DshNativeError::Compatibility {
                reason: format!("unexpected adapter {:?}", self.adapter),
            });
        }
        if self.native_cli != "dsh" {
            return Err(DshNativeError::Compatibility {
                reason: format!("unexpected native CLI {:?}", self.native_cli),
            });
        }
        if self.native_version != SUPPORTED_DSH_VERSION {
            return Err(DshNativeError::Compatibility {
                reason: format!(
                    "compatibility pins {} but the adapter supports {}",
                    self.native_version, SUPPORTED_DSH_VERSION
                ),
            });
        }
        let headless = self
            .profiles
            .iter()
            .find(|profile| profile.name == "headless")
            .ok_or_else(|| DshNativeError::Compatibility {
                reason: "the headless profile contract is missing".into(),
            })?;
        for required in ["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-headless"] {
            if !headless.bundles.iter().any(|bundle| bundle == required) {
                return Err(DshNativeError::Compatibility {
                    reason: format!("headless profile does not pin {required}"),
                });
            }
        }
        for preset in PermissionPreset::ALL {
            let contract = self
                .permission_presets
                .iter()
                .find(|contract| contract.preset == preset)
                .ok_or_else(|| DshNativeError::Compatibility {
                    reason: format!("permission preset {} is not pinned", preset.as_str()),
                })?;
            if contract.sandbox != preset.sandbox_mode()
                || contract.default_approval != preset.default_approval()
            {
                return Err(DshNativeError::Compatibility {
                    reason: format!("permission preset {} has inconsistent defaults", preset.as_str()),
                });
            }
        }
        for policy in ApprovalPolicy::ALL {
            if !self
                .approval_policies
                .iter()
                .any(|value| value == policy.as_str())
            {
                return Err(DshNativeError::Compatibility {
                    reason: format!("approval policy {} is not pinned", policy.as_str()),
                });
            }
        }
        for required in ["session", "status", "text", "thinking", "tool_call", "tool_result", "final"] {
            if !self.live_event_types.iter().any(|value| value == required) {
                return Err(DshNativeError::Compatibility {
                    reason: format!("live event type {required} is not pinned"),
                });
            }
        }
        for required in [
            "session",
            "permission/preset",
            "sandbox/mode",
            "approval/policy",
            "turn/start",
            "step/start",
            "step/end",
            "user/message",
            "assistant/attempt",
            "assistant/message",
            "tool/call",
            "tool/result",
            "job/registered",
            "job/settled",
            "request/header",
            "request/context",
            "session/title",
            "session-log-deepseek/delivery-accepted",
        ] {
            if !self.session_event_types.iter().any(|value| value == required) {
                return Err(DshNativeError::Compatibility {
                    reason: format!("session event type {required} is not pinned"),
                });
            }
        }
        if self.projection_version != 7 {
            return Err(DshNativeError::Compatibility {
                reason: format!("projection version {} is not the supported 7", self.projection_version),
            });
        }
        if self.session_log.filename != "session.v4.jsonl.zstd"
            || self.session_log.plain_filename != "session.v4.jsonl"
            || self.session_log.format_version != 4
            || self.session_log.codec != "zstd-frames"
        {
            return Err(DshNativeError::Compatibility {
                reason: "session log contract differs from the observed native layout".into(),
            });
        }
        let limits = &self.limits;
        if limits.max_event_line_bytes != MAX_EVENT_LINE_BYTES
            || limits.max_final_bytes as usize != MAX_FINAL_BYTES
            || limits.max_text_event_bytes as usize != MAX_TEXT_EVENT_BYTES
            || limits.max_tool_result_bytes as usize != MAX_TOOL_RESULT_BYTES
            || limits.max_tool_input_bytes as usize != MAX_TOOL_INPUT_BYTES
            || limits.max_task_bytes as usize != MAX_TASK_BYTES
            || limits.max_patches as usize != MAX_PATCHES
            || limits.max_additional_dirs as usize != MAX_ADDITIONAL_DIRS
            || limits.max_sessions_listed as usize != MAX_SESSIONS_LISTED
            || limits.max_transcript_items as usize != MAX_TRANSCRIPT_ITEMS
        {
            return Err(DshNativeError::Compatibility {
                reason: "compatibility limits differ from the compiled adapter bounds".into(),
            });
        }
        Ok(())
    }

    pub fn surface(&self, name: &str) -> Option<&SurfaceContract> {
        self.surfaces.iter().find(|surface| surface.name == name)
    }

    pub fn permission(&self, preset: PermissionPreset) -> Option<&PermissionContract> {
        self.permission_presets
            .iter()
            .find(|contract| contract.preset == preset)
    }
}

/// The `.cmd` wrapper is launched by the existing host process layer, which
/// owns `.cmd` quoting. This helper only returns the exact logical argv.
pub fn command_display(program: &Path, args: &[String]) -> String {
    let mut out = program.display().to_string();
    for arg in args {
        out.push(' ');
        if arg.contains(' ') {
            out.push('"');
            out.push_str(arg);
            out.push('"');
        } else {
            out.push_str(arg);
        }
    }
    out
}
