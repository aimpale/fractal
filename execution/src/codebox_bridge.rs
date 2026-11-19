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
