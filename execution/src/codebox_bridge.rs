//! Integrator seam for the one Fractal codebox.
//!
//! This file is in the g4 writer scope. It is not a module of `fractal-execution`
//! until the coordinator applies the glue below. g4 does not edit `lib.rs`,
//! `Cargo.toml`, or the existing lockfile.
//!
//! Glue the coordinator owns:
//! `execution/Cargo.toml` dependency `fractal-codebox = { path = "../codebox" }`
//! `execution/src/lib.rs` line `pub mod codebox_bridge;`
//!
//! One `CodeboxSeam` per host. The dsh and grok profiles both call
//! `Codebox::submit` on that seam. Do not construct a second engine, start a
//! daemon, or copy `system_intermediate` into a profile result.
//! `ToolEvidence.output` is the compact row (`EffectRow::evidence_output`),
//! never the cell body.

use fractal_codebox::{CallOutcome, CallRequest, Caller, Codebox, NestedTool};

pub struct CodeboxSeam {
    inner: Codebox,
}

impl CodeboxSeam {
    pub fn new() -> Self {
        Self {
            inner: Codebox::new(),
        }
    }

    pub fn implementation_id(&self) -> &'static str {
        fractal_codebox::IMPLEMENTATION_ID
    }

    pub fn same_as(&self, other: &CodeboxSeam) -> bool {
        self.inner.same_implementation(&other.inner)
    }

    /// One entry for every bound profile. Profile context is `profile_bytes`, not the cell body.
    pub fn submit(&self, request: CallRequest, host: &mut dyn NestedTool) -> CallOutcome {
        self.inner.submit(request, host)
    }

    pub fn profile_bytes(outcome: &CallOutcome) -> &[u8] {
        &outcome.model_json
    }

    pub fn terminate(&self, caller: &Caller, cell_id: &str) -> bool {
        self.inner.terminate(caller, cell_id)
    }

    pub fn tool_records(&self, outcome: &CallOutcome) -> Vec<crate::handoff::ToolRecord> {
        outcome.ledger.iter().map(tool_record).collect()
    }
}

impl Default for CodeboxSeam {
    fn default() -> Self {
        Self::new()
    }
}

/// Host-side nested dispatch boundary used by `CodeboxSeam::submit` for every
/// profile. The memory hint is read BEFORE any provider dispatch and the rights
/// check happens before the provider call: a denied nested action has no effect
/// and is observable as `denied:<tool>` in the order log.
pub struct HostNestedDispatch<'a> {
    pub rights: bool,
    pub order: &'a mut Vec<String>,
    pub hint: &'a mut dyn FnMut(&str, &str) -> Option<String>,
    pub provider: &'a mut dyn FnMut(&fractal_codebox::NestedCall<'_>) -> fractal_codebox::ToolReturn,
}

impl fractal_codebox::NestedTool for HostNestedDispatch<'_> {
    fn invoke(&mut self, call: &fractal_codebox::NestedCall<'_>, _cancel: &fractal_codebox::Cancel) -> fractal_codebox::ToolReturn {
        self.order.push(format!("hint:{}", call.tool));
        let _hint = (self.hint)(call.tool, "codebox nested action");
        if !self.rights {
            self.order.push(format!("denied:{}", call.tool));
            return fractal_codebox::ToolReturn {
                status: fractal_codebox::ToolStatus::Error,
                intermediate: Vec::new(),
                error: Some("nested action denied: no rights".into()),
                possibly_sent: false,
            };
        }
        self.order.push(format!("provider:{}", call.tool));
        (self.provider)(call)
    }
}

#[cfg(test)]
mod dispatch_tests {
    use super::*;

    fn nested(tool: &str) -> (serde_json::Value, String, String, String, String, String) {
        (serde_json::json!({}), String::new(), String::new(), String::new(), String::new(), tool.to_string())
    }

    #[test]
    fn a_nested_action_without_rights_is_denied_before_the_provider_and_reads_the_hint_first() {
        let mut order = Vec::new();
        let mut hint = |_tool: &str, _cause: &str| Some("hint".to_string());
        let mut provider = |_call: &fractal_codebox::NestedCall<'_>| fractal_codebox::ToolReturn {
            status: fractal_codebox::ToolStatus::Ok,
            intermediate: Vec::new(),
            error: None,
            possibly_sent: false,
        };
        let mut dispatch = HostNestedDispatch { rights: false, order: &mut order, hint: &mut hint, provider: &mut provider };
        let tool = "exec".to_string();
        let args = serde_json::json!({});
        let cell = String::new();
        let call_id = String::new();
        let profile = String::new();
        let session = String::new();
        let call = fractal_codebox::NestedCall { tool: &tool, args: &args, cell_id: &cell, call_id: &call_id, profile_id: &profile, session_id: &session };
        let result = fractal_codebox::NestedTool::invoke(&mut dispatch, &call, &fractal_codebox::Cancel::new());
        assert_eq!(result.status, fractal_codebox::ToolStatus::Error);
        assert!(!result.possibly_sent);
        assert_eq!(order, vec!["hint:exec".to_string(), "denied:exec".to_string()]);
        let _ = nested("exec");
    }

    #[test]
    fn the_host_boundary_is_reached_through_codebox_seam_submit() {
        use fractal_codebox::*;
        let mut catalog = Catalog::new();
        catalog.insert(ToolDef { name: "echo".into(), module: "m".into(), capability: "cap".into(), effect: Effect::Read, description: String::new() });
        let request = CallRequest {
            caller: Caller::new("profile", "session", Word::Read, ["cap"]),
            intent: "synthetic".into(),
            zone: "zone".into(),
            program: Program { return_bind: "x".into(), operations: vec![Op::Call { tool: "echo".into(), args: serde_json::json!({"v": 1}), bind: "x".into() }] },
            catalog,
            cancel: Cancel::new(),
        };
        let mut order = Vec::new();
        let mut hint = |_tool: &str, _cause: &str| None;
        let mut provider = |_call: &NestedCall<'_>| ToolReturn { status: ToolStatus::Ok, intermediate: b"ok".to_vec(), error: None, possibly_sent: false };
        let mut dispatch = HostNestedDispatch { rights: true, order: &mut order, hint: &mut hint, provider: &mut provider };
        let outcome = CodeboxSeam::new().submit(request, &mut dispatch);
        assert_eq!(order, vec!["hint:echo".to_string(), "provider:echo".to_string()]);
        assert_eq!(outcome.ledger.len(), 1);
        assert_eq!(outcome.ledger[0].tool, "echo");
    }

    #[test]
    fn a_nested_action_with_rights_reaches_the_provider_after_the_hint() {
        let mut order = Vec::new();
        let mut hint = |_tool: &str, _cause: &str| None;
        let mut provider = |_call: &fractal_codebox::NestedCall<'_>| fractal_codebox::ToolReturn {
            status: fractal_codebox::ToolStatus::Ok,
            intermediate: b"ok".to_vec(),
            error: None,
            possibly_sent: false,
        };
        let mut dispatch = HostNestedDispatch { rights: true, order: &mut order, hint: &mut hint, provider: &mut provider };
        let tool = "read".to_string();
        let args = serde_json::json!({});
        let call = fractal_codebox::NestedCall { tool: &tool, args: &args, cell_id: "c", call_id: "k", profile_id: "p", session_id: "s" };
        let result = fractal_codebox::NestedTool::invoke(&mut dispatch, &call, &fractal_codebox::Cancel::new());
        assert_eq!(result.status, fractal_codebox::ToolStatus::Ok);
        assert_eq!(order, vec!["hint:read".to_string(), "provider:read".to_string()]);
    }
}

fn tool_record(row: &fractal_codebox::EffectRow) -> crate::handoff::ToolRecord {
    crate::handoff::ToolRecord {
        call_id: row.call_id.clone(),
        name: row.tool.clone(),
        status: row.record_status().to_string(),
        detail: row.record_detail(),
        evidence: Some(crate::backend::ToolEvidence {
            command: row.tool.clone(),
            success: row.evidence_success(),
            exit_code: row.evidence_rc(),
            output: row.evidence_output(),
            source: fractal_codebox::IMPLEMENTATION_ID.to_string(),
        }),
    }
}
