//! Honest capability/effort report for the native dsh profile.
//!
//! This is presentation data, not a grant. The host still checks the actual
//! rights and attempt before any write.

use super::config::{
    Compatibility, DshNativeConfig, PermissionPreset, SUPPORTED_DSH_VERSION,
};
use super::history::{SessionProjection, SessionSnapshot};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CapabilityReport {
    pub schema: String,
    pub adapter: String,
    pub native_version: String,
    pub profile: String,
    pub surfaces: Vec<SurfaceCapability>,
    pub permission_presets: Vec<PermissionCapability>,
    pub granted_presets: Vec<String>,
    pub granted_approvals: Vec<String>,
    pub model: SelectionCapability,
    pub effort: SelectionCapability,
    pub history: HistoryCapability,
    pub cancel: CancelCapability,
    pub common_tools: CommonCapabilityBinding,
    pub memory_context: CommonCapabilityBinding,
    pub limits: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SurfaceCapability {
    pub name: String,
    pub support: String,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PermissionCapability {
    pub preset: String,
    pub sandbox: String,
    pub default_approval: String,
    pub preset_granted: bool,
    pub default_approval_granted: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SelectionCapability {
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryCapability {
    pub projection_metadata: bool,
    pub durable_log: bool,
    pub decoder: String,
    pub transcript: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CancelCapability {
    pub per_prompt: bool,
    pub process_termination: bool,
    pub applied_evidence: String,
    pub unknown_effect: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CommonCapabilityBinding {
    pub capability: String,
    pub state: String,
    pub owner: String,
    pub seam: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

pub fn build_report(
    config: &DshNativeConfig,
    compatibility: &Compatibility,
    projection: Option<&SessionProjection>,
    snapshot: Option<&SessionSnapshot>,
) -> CapabilityReport {
    let surfaces = compatibility
        .surfaces
        .iter()
        .map(|surface| SurfaceCapability {
            name: surface.name.clone(),
            support: surface.support.clone(),
            reason: surface.reason.clone(),
        })
        .collect();
    let permission_presets = PermissionPreset::ALL
        .into_iter()
        .map(|preset| {
            let contract = compatibility.permission(preset);
            PermissionCapability {
                preset: preset.as_str().to_string(),
                sandbox: contract
                    .map(|contract| contract.sandbox.clone())
                    .unwrap_or_else(|| preset.sandbox_mode().to_string()),
                default_approval: contract
                    .map(|contract| contract.default_approval.as_str().to_string())
                    .unwrap_or_else(|| preset.default_approval().as_str().to_string()),
                preset_granted: config.grant.allowed_presets.contains(&preset),
                default_approval_granted: config
                    .grant
                    .allowed_approvals
                    .contains(&preset.default_approval()),
            }
        })
        .collect();
    let granted_presets = config
        .grant
        .allowed_presets
        .iter()
        .map(|preset| preset.as_str().to_string())
        .collect();
    let granted_approvals = config
        .grant
        .allowed_approvals
        .iter()
        .map(|approval| approval.as_str().to_string())
        .collect();
    let model = match snapshot.and_then(|snapshot| snapshot.model.as_ref()) {
        Some(route) => SelectionCapability {
            state: "observed".into(),
            value: Some(format!("{}/{}", route.provider, route.model)),
            source: Some(route.source.clone()),
            reason: None,
        },
        None => match projection.and_then(|projection| projection.model.as_ref()) {
            Some(route) => SelectionCapability {
                state: "observed".into(),
                value: Some(format!("{}/{}", route.provider, route.model)),
                source: Some("projection".into()),
                reason: None,
            },
            None => SelectionCapability {
                state: "unknown".into(),
                value: None,
                source: None,
                reason: Some("no native model observation is available yet".into()),
            },
        },
    };
    let effort = match snapshot.and_then(|snapshot| snapshot.effort.as_ref()) {
        Some(effort) => SelectionCapability {
            state: "observed".into(),
            value: Some(effort.as_str().to_string()),
            source: Some("request_header".into()),
            reason: None,
        },
        None => SelectionCapability {
            state: "unknown".into(),
            value: None,
            source: None,
            reason: Some(
                "the plain projection cache does not carry effort; run the bounded durable-log decoder"
                    .into(),
            ),
        },
    };
    let history = HistoryCapability {
        projection_metadata: projection.is_some(),
        durable_log: projection
            .map(|projection| projection.log_path.is_some())
            .unwrap_or(false),
        decoder: "bounded Node-zstd command plan; the host owns process custody".into(),
        transcript: if snapshot.is_some() {
            "durable session-event JSONL parsed; text only, system/reasoning omitted".into()
        } else {
            "not loaded; call parse_jsonl or the host-run decoder".into()
        },
    };
    let cancel = CancelCapability {
        per_prompt: false,
        process_termination: true,
        applied_evidence: "observed process exit after the request; the native final is separate"
            .into(),
        unknown_effect: "a remote provider may still complete after process termination; no refund or rollback is promised"
            .into(),
    };
    let common_tools = CommonCapabilityBinding {
        capability: "fractal.common_tools".into(),
        state: "pending_dependency".into(),
        owner: "g4-codebox / wave integrator".into(),
        seam: "one host-supplied `--patch` overlay on the native profile; the adapter hashes and passes it".into(),
        reason: Some(
            "no common tool surface has been delivered to this adapter; no fake tool or endpoint is created"
                .into(),
        ),
    };
    let memory_context = CommonCapabilityBinding {
        capability: "fractal.memory_context".into(),
        state: "unsupported_without_native_plugin".into(),
        owner: "coordinator / g2-hot / g4-codebox".into(),
        seam: "a supported native profile plugin or the SDK/Web prompt surface; not task-text prepending".into(),
        reason: Some(
            "the shipped headless CLI has no per-turn inbox injection; prepending memory to the user task would mislabel data as the user's words"
                .into(),
        ),
    };
    CapabilityReport {
        schema: super::config::ADAPTER_SCHEMA.to_string(),
        adapter: super::config::ADAPTER.to_string(),
        native_version: SUPPORTED_DSH_VERSION.to_string(),
        profile: config.profile.clone(),
        surfaces,
        permission_presets,
        granted_presets,
        granted_approvals,
        model,
        effort,
        history,
        cancel,
        common_tools,
        memory_context,
        limits: known_limits(),
    }
}

pub fn known_limits() -> Vec<String> {
    vec![
        "no shipped interactive tui profile in dsh 0.2.2-rc.1; the supported ordinary surface is the headless profile".into(),
        "no per-prompt native cancel on the headless CLI; termination is process-scoped and the remote effect can remain unknown".into(),
        "model/effort are native-owned; the adapter never sets a model override or silently falls back".into(),
        "effort is visible only from the durable request header; the plain projection cache carries model/permissions but not effort".into(),
        "the ACP profile is a different protocol and is not the target native surface".into(),
        "session history content needs the bounded zstd decoder command; projection cache is metadata only".into(),
        "common tools require the g4 profile patch; memory delivery requires a supported native plugin or the SDK/Web surface".into(),
    ]
}
