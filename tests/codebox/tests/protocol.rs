//! Engine and protocol checks for the one Fractal codebox.
//!
//! Small synthetic reports are the sufficient result. A huge nested body stays
//! in the cell. Readonly write, partial output, unknown outcome, cancel after
//! a possibly-sent effect, a foreign session store, and a missing capability
//! are separate failures.

use std::collections::BTreeMap;
use std::path::PathBuf;

use fractal_codebox::{
    bound_profile, check_profile_surface, sha256_hex, CallRequest, Caller, Cancel, Catalog, Codebox,
    Effect, ModelView, NestedCall, NestedTool, Program, ToolDef, ToolReturn, ToolStatus, Word,
    ENTRY, IMPLEMENTATION_ID, MODEL_RESULT_MAX_BYTES,
};
use serde_json::{json, Value};

fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures").join(name);
    std::fs::read(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()))
}

fn report_catalog() -> Catalog {
    let mut catalog = Catalog::new();
    catalog.insert(ToolDef {
        name: "report.read".into(),
        module: "report".into(),
        capability: "report.read".into(),
        effect: Effect::Read,
        description: "read one synthetic report by id".into(),
    });
    catalog.insert(ToolDef {
        name: "report.write".into(),
        module: "report".into(),
        capability: "report.write".into(),
        effect: Effect::Write,
        description: "write one synthetic report".into(),
    });
    catalog
}

fn reader(profile: &str, session: &str) -> Caller {
    Caller::new(profile, session, Word::Read, ["report.read"])
}

fn request(caller: Caller, program: Value, cancel: Cancel) -> CallRequest {
    CallRequest {
        caller,
        intent: "свести синтетические отчёты".into(),
        zone: "g4-codebox".into(),
        program: Program::parse(&program).expect("program"),
        catalog: report_catalog(),
        cancel,
    }
}

fn summary_program() -> Value {
    json!({
        "return_bind": "summary",
        "operations": [
            {"op": "call", "tool": "report.read", "args": {"id": "a"}, "bind": "a"},
            {"op": "call", "tool": "report.read", "args": {"id": "b"}, "bind": "b"},
            {"op": "reduce", "from": ["a", "b"], "bind": "summary"}
        ]
    })
}

fn model_text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).expect("model json is utf-8")
}

fn assert_bounded(model: &ModelView, bytes: &[u8]) {
    assert!(bytes.len() <= MODEL_RESULT_MAX_BYTES, "model json {}", bytes.len());
    assert!(!model.automatic_retry);
    assert_eq!(model.implementation_id, IMPLEMENTATION_ID);
}

struct ReportHost {
    calls: Vec<String>,
    reports: BTreeMap<String, Vec<u8>>,
}

impl NestedTool for ReportHost {
    fn invoke(&mut self, call: &NestedCall<'_>, _cancel: &Cancel) -> ToolReturn {
        self.calls.push(call.tool.to_string());
        let id = call.args.get("id").and_then(Value::as_str).unwrap_or("");
        match self.reports.get(id) {
            Some(body) => ToolReturn {
                status: ToolStatus::Ok,
                intermediate: body.clone(),
                error: None,
                possibly_sent: false,
            },
            None => ToolReturn {
                status: ToolStatus::Error,
                intermediate: Vec::new(),
                error: Some(format!("missing {id}")),
                possibly_sent: false,
            },
        }
    }
}

fn load_reports() -> BTreeMap<String, Vec<u8>> {
    let mut reports = BTreeMap::new();
    reports.insert("a".into(), fixture("report-a.txt"));
    reports.insert("b".into(), fixture("report-b.txt"));
    reports
}

struct FlagHost {
    invoked: bool,
}

impl NestedTool for FlagHost {
    fn invoke(&mut self, _call: &NestedCall<'_>, _cancel: &Cancel) -> ToolReturn {
        self.invoked = true;
        ToolReturn {
            status: ToolStatus::Ok,
            intermediate: b"should-not-run".to_vec(),
            error: None,
            possibly_sent: false,
        }
    }
}

struct ScriptedHost {
    calls: Vec<String>,
    returns: Vec<ToolReturn>,
}

impl NestedTool for ScriptedHost {
    fn invoke(&mut self, call: &NestedCall<'_>, _cancel: &Cancel) -> ToolReturn {
        self.calls.push(call.tool.to_string());
        self.returns.remove(0)
    }
}

#[test]
fn two_profiles_share_one_implementation_and_inline_small_reports() {
    let codebox = Codebox::new();
    let grok = codebox.clone();
    let mut dsh_host = ReportHost {
        calls: Vec::new(),
        reports: load_reports(),
    };
    let mut grok_host = ReportHost {
        calls: Vec::new(),
        reports: load_reports(),
    };
    let dsh_outcome = fractal_codebox::dispatch(
        "dsh",
        &codebox,
        request(reader("dsh", "sess-dsh"), summary_program(), Cancel::new()),
        &mut dsh_host,
    );
    let grok_outcome = fractal_codebox::dispatch(
        "grok",
        &grok,
        request(reader("grok", "sess-grok"), summary_program(), Cancel::new()),
        &mut grok_host,
    );
    assert!(codebox.same_implementation(&grok));
    assert_eq!(dsh_outcome.model.implementation_id, grok_outcome.model.implementation_id);
    assert_eq!(dsh_host.calls, ["report.read", "report.read"]);
    assert_eq!(grok_host.calls, ["report.read", "report.read"]);
    let text = model_text(&dsh_outcome.model_json);
    assert!(text.contains("SYNTHETIC-REPORT-A"), "{text}");
    assert!(text.contains("link=reports/a"), "{text}");
    assert!(text.contains("\"coverage\":\"2/2\""), "{text}");
    assert_eq!(dsh_outcome.model.status, "done");
    assert!(dsh_outcome.model.outcome_known);
    assert!(dsh_outcome.model.external_effect);
    assert_bounded(&dsh_outcome.model, &dsh_outcome.model_json);
    assert_bounded(&grok_outcome.model, &grok_outcome.model_json);
    let grok_text = model_text(&grok_outcome.model_json);
    assert!(!grok_text.contains("sess-dsh"));
    assert!(!text.contains("sess-grok"));
}

#[test]
fn huge_intermediate_stays_in_the_cell() {
    let marker = b"HUGE-INTERMEDIATE-MARKER";
    let mut huge = marker.to_vec();
    huge.resize(200_000, b'Q');
    let codebox = Codebox::new();
    let caller = reader("dsh", "sess-huge");
    let mut host = ScriptedHost {
        calls: Vec::new(),
        returns: vec![ToolReturn {
            status: ToolStatus::Ok,
            intermediate: huge.clone(),
            error: None,
            possibly_sent: false,
        }],
    };
    let program = json!({
        "return_bind": "summary",
        "operations": [
            {"op": "call", "tool": "report.read", "args": {"id": "huge"}, "bind": "raw"},
            {"op": "store", "key": "blob", "from": "raw"},
            {"op": "load", "key": "blob", "bind": "again"},
            {"op": "reduce", "from": ["again"], "bind": "summary"}
        ]
    });
    let outcome = codebox.submit(request(caller.clone(), program, Cancel::new()), &mut host);
    let text = model_text(&outcome.model_json);
    let value_text = serde_json::to_string(&outcome.model.value).expect("value");
    assert!(!text.contains("HUGE-INTERMEDIATE-MARKER"), "{text}");
    assert!(!value_text.contains("HUGE-INTERMEDIATE-MARKER"), "{value_text}");
    assert!(text.contains(&sha256_hex(&huge)), "{text}");
    assert!(text.contains("200000"), "{text}");
    assert!(outcome.model_json.len() < huge.len());
    assert_bounded(&outcome.model, &outcome.model_json);
    assert_eq!(
        codebox.system_intermediate(&caller, &outcome.model.cell_id, "raw"),
        Some(huge.clone())
    );
    assert!(codebox.store_contains(&caller, "blob"));
    for row in &outcome.ledger {
        assert!(!row.evidence_output().contains("HUGE-INTERMEDIATE-MARKER"));
        assert!(!row.record_detail().contains("HUGE-INTERMEDIATE-MARKER"));
    }
}

#[test]
fn readonly_nested_write_does_not_invoke() {
    let codebox = Codebox::new();
    let caller = Caller::new("dsh", "sess-ro", Word::Read, ["report.read", "report.write"]);
    let mut host = FlagHost { invoked: false };
    let program = json!({
        "return_bind": "wrote",
        "operations": [
            {"op": "call", "tool": "report.write", "args": {"id": "a"}, "bind": "wrote"}
        ]
    });
    let outcome = codebox.submit(request(caller, program, Cancel::new()), &mut host);
    assert!(!host.invoked);
    assert_eq!(outcome.model.status, "failed");
    assert_eq!(outcome.model.rc, 3);
    assert_eq!(outcome.model.name.as_deref(), Some("RightsDenied"));
    assert!(!outcome.model.external_effect);
    assert_eq!(outcome.ledger[0].grant, "deny");
    assert_eq!(outcome.ledger[0].outcome, "refused");
    assert!(!outcome.ledger[0].possibly_sent);
    let text = model_text(&outcome.model_json);
    assert!(!text.contains("should-not-run"));
}

#[test]
fn partial_child_keeps_error_and_stops() {
    let marker = b"PARTIAL-BODY-MARKER-and-the-rest-of-the-child-output";
    let codebox = Codebox::new();
    let caller = reader("grok", "sess-partial");
    let mut host = ScriptedHost {
        calls: Vec::new(),
        returns: vec![
            ToolReturn {
                status: ToolStatus::Partial,
                intermediate: marker.to_vec(),
                error: Some("child stopped mid-report".into()),
                possibly_sent: false,
            },
            ToolReturn {
                status: ToolStatus::Ok,
                intermediate: b"SECOND".to_vec(),
                error: None,
                possibly_sent: false,
            },
        ],
    };
    let program = json!({
        "return_bind": "summary",
        "operations": [
            {"op": "call", "tool": "report.read", "args": {"id": "a"}, "bind": "a"},
            {"op": "call", "tool": "report.read", "args": {"id": "b"}, "bind": "b"},
            {"op": "reduce", "from": ["a", "b"], "bind": "summary"}
        ]
    });
    let outcome = codebox.submit(request(caller.clone(), program, Cancel::new()), &mut host);
    assert_eq!(host.calls, ["report.read"]);
    assert_eq!(outcome.model.name.as_deref(), Some("Partial"));
    assert_eq!(outcome.model.rc, 1);
    assert!(outcome.model.outcome_known);
    assert_eq!(outcome.ledger[0].outcome, "partial");
    assert_eq!(outcome.ledger[1].outcome, "not_started");
    assert_eq!(outcome.ledger[2].outcome, "not_started");
    let text = model_text(&outcome.model_json);
    assert!(!text.contains("PARTIAL-BODY-MARKER"), "{text}");
    assert!(text.contains("child stopped mid-report"), "{text}");
    assert_eq!(
        codebox.system_intermediate(&caller, &outcome.model.cell_id, "a").as_deref(),
        Some(marker.as_slice())
    );
}

#[test]
fn unknown_nested_outcome_is_not_a_retry() {
    let codebox = Codebox::new();
    let caller = reader("dsh", "sess-unknown");
    let mut host = ScriptedHost {
        calls: Vec::new(),
        returns: vec![ToolReturn {
            status: ToolStatus::Unknown,
            intermediate: b"UNKNOWN-BODY-MARKER".to_vec(),
            error: Some("host could not classify the child".into()),
            possibly_sent: false,
        }],
    };
    let program = json!({
        "return_bind": "a",
        "operations": [
            {"op": "call", "tool": "report.read", "args": {"id": "a"}, "bind": "a"},
            {"op": "call", "tool": "report.read", "args": {"id": "b"}, "bind": "b"}
        ]
    });
    let outcome = codebox.submit(request(caller, program, Cancel::new()), &mut host);
    assert_eq!(host.calls.len(), 1);
    assert!(!outcome.model.outcome_known);
    assert!(!outcome.model.automatic_retry);
    assert_eq!(outcome.model.name.as_deref(), Some("Unknown"));
    assert_eq!(outcome.ledger[0].outcome, "unknown");
    assert_eq!(outcome.ledger[0].evidence_rc(), None);
    assert!(!outcome.ledger[0].evidence_success());
    assert_eq!(outcome.ledger[0].record_status(), "unknown");
    assert_eq!(outcome.ledger[1].outcome, "not_started");
    let text = model_text(&outcome.model_json);
    assert!(!text.contains("UNKNOWN-BODY-MARKER"), "{text}");
    assert!(text.contains("automatic_retry\":false") || text.contains("\"automatic_retry\":false"));
}

#[test]
fn cancel_after_possibly_sent_keeps_the_effect_and_skips_the_rest() {
    let codebox = Codebox::new();
    let caller = Caller::new("dsh", "sess-cancel", Word::Write, ["report.write", "report.read"]);
    let other = reader("grok", "sess-other");
    let mut host = TerminateHost {
        calls: Vec::new(),
        codebox: codebox.clone(),
        caller: caller.clone(),
        other,
        foreign_was_false: false,
        own_was_true: false,
    };
    let program = json!({
        "return_bind": "wrote",
        "operations": [
            {"op": "call", "tool": "report.write", "args": {"id": "a"}, "bind": "wrote"},
            {"op": "call", "tool": "report.read", "args": {"id": "a"}, "bind": "later"}
        ]
    });
    let outcome = codebox.submit(request(caller.clone(), program, Cancel::new()), &mut host);
    assert!(host.foreign_was_false);
    assert!(host.own_was_true);
    assert_eq!(host.calls, ["report.write"]);
    assert_eq!(outcome.ledger[0].outcome, "completed_effect_possibly_sent");
    assert!(outcome.ledger[0].possibly_sent);
    assert!(outcome.ledger[0].evidence_success());
    assert_eq!(outcome.ledger[1].outcome, "not_started");
    assert_eq!(outcome.model.status, "cancelled");
    assert!(!outcome.model.automatic_retry);
    assert!(outcome.model.outcome_known);
    let text = model_text(&outcome.model_json);
    assert!(!text.contains("WRITE-BODY-MARKER"), "{text}");
    assert!(!codebox.terminate(&caller, &outcome.model.cell_id));
}

struct TerminateHost {
    calls: Vec<String>,
    codebox: Codebox,
    caller: Caller,
    other: Caller,
    foreign_was_false: bool,
    own_was_true: bool,
}

impl NestedTool for TerminateHost {
    fn invoke(&mut self, call: &NestedCall<'_>, _cancel: &Cancel) -> ToolReturn {
        self.calls.push(call.tool.to_string());
        self.foreign_was_false = !self.codebox.terminate(&self.other, call.cell_id);
        self.own_was_true = self.codebox.terminate(&self.caller, call.cell_id);
        ToolReturn {
            status: ToolStatus::Ok,
            intermediate: b"WRITE-BODY-MARKER".to_vec(),
            error: None,
            possibly_sent: true,
        }
    }
}

#[test]
fn cancel_before_start_invokes_nothing() {
    let codebox = Codebox::new();
    let cancel = Cancel::new();
    cancel.raise();
    let mut host = FlagHost { invoked: false };
    let outcome = codebox.submit(
        request(reader("dsh", "sess-early"), summary_program(), cancel),
        &mut host,
    );
    assert!(!host.invoked);
    assert_eq!(outcome.model.status, "cancelled");
    assert!(!outcome.model.external_effect);
    assert!(outcome.ledger.iter().all(|row| row.outcome == "cancelled_before_start"));
    assert!(outcome.ledger.iter().all(|row| !row.possibly_sent));
}

#[test]
fn second_session_does_not_receive_the_foreign_store() {
    let codebox = Codebox::new();
    let first = reader("dsh", "sess-a");
    let second = reader("dsh", "sess-b");
    let mut host = ReportHost {
        calls: Vec::new(),
        reports: load_reports(),
    };
    let store_program = json!({
        "return_bind": "summary",
        "operations": [
            {"op": "call", "tool": "report.read", "args": {"id": "a"}, "bind": "a"},
            {"op": "store", "key": "roll", "from": "a"},
            {"op": "load", "key": "roll", "bind": "again"},
            {"op": "reduce", "from": ["again"], "bind": "summary"}
        ]
    });
    let stored = codebox.submit(request(first.clone(), store_program, Cancel::new()), &mut host);
    assert!(codebox.store_contains(&first, "roll"));
    assert!(model_text(&stored.model_json).contains("SYNTHETIC-REPORT-A"));
    let mut quiet = FlagHost { invoked: false };
    let load_program = json!({
        "return_bind": "summary",
        "operations": [
            {"op": "load", "key": "roll", "bind": "again"},
            {"op": "reduce", "from": ["again"], "bind": "summary"}
        ]
    });
    let foreign = codebox.submit(request(second.clone(), load_program, Cancel::new()), &mut quiet);
    assert!(!quiet.invoked);
    assert!(!codebox.store_contains(&second, "roll"));
    assert!(!codebox.terminate(&second, &stored.model.cell_id));
    let text = model_text(&foreign.model_json);
    assert!(!text.contains("SYNTHETIC-REPORT-A"), "{text}");
    assert!(text.contains("absent"), "{text}");
    // Cell numbers restart inside each session. The session key, not the number, is the boundary.
    assert_eq!(stored.model.cell_id, "cell-1");
    assert_eq!(foreign.model.cell_id, "cell-1");
}

#[test]
fn fresh_codebox_is_the_same_crate_and_a_different_store() {
    let first = Codebox::new();
    let second = Codebox::new();
    assert!(!first.same_implementation(&second));
    let caller = reader("grok", "sess-a");
    let mut host = ReportHost {
        calls: Vec::new(),
        reports: load_reports(),
    };
    let program = json!({
        "return_bind": "summary",
        "operations": [
            {"op": "call", "tool": "report.read", "args": {"id": "a"}, "bind": "a"},
            {"op": "store", "key": "roll", "from": "a"},
            {"op": "reduce", "from": ["a"], "bind": "summary"}
        ]
    });
    let outcome = first.submit(request(caller.clone(), program, Cancel::new()), &mut host);
    assert_eq!(outcome.model.implementation_id, IMPLEMENTATION_ID);
    assert!(first.store_contains(&caller, "roll"));
    assert!(!second.store_contains(&caller, "roll"));
}

#[test]
fn unavailable_capability_is_refused_without_invoke() {
    let codebox = Codebox::new();
    let caller = Caller::new("grok", "sess-none", Word::Read, Vec::<String>::new());
    let mut host = FlagHost { invoked: false };
    let outcome = codebox.submit(
        request(caller, summary_program(), Cancel::new()),
        &mut host,
    );
    assert!(!host.invoked);
    assert_eq!(outcome.model.name.as_deref(), Some("CapabilityUnavailable"));
    assert_eq!(outcome.model.rc, 3);
    assert_eq!(outcome.ledger[0].grant, "unavailable");
    assert!(!outcome.model.external_effect);
    assert_eq!(outcome.ledger[1].outcome, "not_started");
}

#[test]
fn describe_lists_only_tools_the_caller_can_use() {
    let codebox = Codebox::new();
    let caller = Caller::new(
        "dsh",
        "sess-api",
        Word::Read,
        ["report.read", "report.write"],
    );
    let mut host = FlagHost { invoked: false };
    let program = json!({
        "return_bind": "api",
        "operations": [
            {"op": "describe", "module": "report", "bind": "api"}
        ]
    });
    let outcome = codebox.submit(request(caller, program, Cancel::new()), &mut host);
    assert!(!host.invoked);
    let text = model_text(&outcome.model_json);
    assert!(text.contains("report.read"), "{text}");
    assert!(!text.contains("report.write"), "{text}");
    assert_eq!(outcome.model.status, "done");
}

#[test]
fn unknown_module_is_an_honest_refusal() {
    let codebox = Codebox::new();
    let mut host = FlagHost { invoked: false };
    let program = json!({
        "return_bind": "api",
        "operations": [
            {"op": "describe", "module": "secret", "bind": "api"}
        ]
    });
    let outcome = codebox.submit(
        request(reader("dsh", "sess-secret"), program, Cancel::new()),
        &mut host,
    );
    assert!(!host.invoked);
    assert_eq!(outcome.model.name.as_deref(), Some("CapabilityUnavailable"));
    assert!(model_text(&outcome.model_json).contains("unavailable capability"));
}

#[test]
fn empty_or_escalating_program_is_refused_before_the_host() {
    let codebox = Codebox::new();
    let caller = reader("dsh", "sess-bad");
    let mut host = FlagHost { invoked: false };
    let empty = codebox.submit_json(
        caller.clone(),
        "свести синтетические отчёты",
        "g4-codebox",
        &json!({"return_bind": "summary", "operations": []}),
        report_catalog(),
        Cancel::new(),
        &mut host,
    );
    assert_eq!(empty.model.status, "refused");
    assert_eq!(empty.model.rc, 2);
    assert!(!empty.model.external_effect);
    assert!(empty.model.cell_id.is_empty());
    let escalated = codebox.submit_json(
        caller,
        "свести синтетические отчёты",
        "g4-codebox",
        &json!({
            "return_bind": "summary",
            "word": "write",
            "operations": [
                {"op": "call", "tool": "report.read", "args": {"id": "a"}, "bind": "a"},
                {"op": "reduce", "from": ["a"], "bind": "summary"}
            ]
        }),
        report_catalog(),
        Cancel::new(),
        &mut host,
    );
    assert_eq!(escalated.model.rc, 2);
    assert!(!host.invoked);
}

#[test]
fn oversized_call_args_do_not_reach_the_host() {
    let codebox = Codebox::new();
    let mut host = FlagHost { invoked: false };
    let blob = "Z".repeat(5000);
    let program = json!({
        "return_bind": "a",
        "operations": [
            {"op": "call", "tool": "report.read", "args": {"id": blob}, "bind": "a"}
        ]
    });
    let outcome = codebox.submit(
        request(reader("grok", "sess-args"), program, Cancel::new()),
        &mut host,
    );
    assert!(!host.invoked);
    assert_eq!(outcome.model.status, "refused");
    assert_eq!(outcome.model.rc, 2);
}

#[test]
fn unbound_profile_is_refused_on_the_same_entry() {
    let codebox = Codebox::new();
    let mut host = FlagHost { invoked: false };
    let caller = reader("dsh", "sess-ptc");
    assert!(bound_profile("dsh", &caller));
    assert!(!bound_profile("ptc", &caller));
    let outcome = fractal_codebox::dispatch(
        "ptc",
        &codebox,
        request(caller, summary_program(), Cancel::new()),
        &mut host,
    );
    assert!(!host.invoked);
    assert_eq!(outcome.model.status, "refused");
    assert_eq!(outcome.model.implementation_id, IMPLEMENTATION_ID);
}

#[test]
fn profile_documents_name_one_implementation() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../execution/resources/common-tools");
    let tool: Value = serde_json::from_slice(&std::fs::read(root.join("fractal-codebox.json")).unwrap()).unwrap();
    let dsh: Value = serde_json::from_slice(&std::fs::read(root.join("profiles/dsh.json")).unwrap()).unwrap();
    let grok: Value = serde_json::from_slice(&std::fs::read(root.join("profiles/grok.json")).unwrap()).unwrap();
    check_profile_surface(&tool, &dsh, &grok).unwrap();
    assert_eq!(tool["implementation_id"], IMPLEMENTATION_ID);
    assert_eq!(tool["entry"], ENTRY);
    assert_eq!(dsh["daemon"], false);
    assert!(dsh["endpoint"].is_null());
    let mut other = dsh.clone();
    other["implementation_id"] = json!("@deepseek-ai/dsh-tool-executor-ptc");
    assert!(check_profile_surface(&tool, &other, &grok).is_err());
}

#[test]
fn many_inlined_results_shrink_to_the_model_bound() {
    let codebox = Codebox::new();
    let caller = reader("grok", "sess-shrink");
    let bodies: Vec<Vec<u8>> = (0..10)
        .map(|index| format!("INLINE-MARKER-{index}-{}", "m".repeat(360)).into_bytes())
        .collect();
    let returns = bodies
        .iter()
        .map(|body| ToolReturn {
            status: ToolStatus::Ok,
            intermediate: body.clone(),
            error: None,
            possibly_sent: false,
        })
        .collect();
    let mut operations = Vec::new();
    let mut names = Vec::new();
    for index in 0..10 {
        let bind = format!("b{index}");
        names.push(bind.clone());
        operations.push(json!({
            "op": "call",
            "tool": "report.read",
            "args": {"id": index.to_string()},
            "bind": bind,
        }));
    }
    operations.push(json!({"op": "reduce", "from": names, "bind": "summary"}));
    let program = json!({"return_bind": "summary", "operations": operations});
    let mut host = ScriptedHost {
        calls: Vec::new(),
        returns,
    };
    let outcome = codebox.submit(request(caller.clone(), program, Cancel::new()), &mut host);
    assert_eq!(host.calls.len(), 10);
    assert_eq!(outcome.model.status, "done");
    let text = model_text(&outcome.model_json);
    let value_text = serde_json::to_string(&outcome.model.value).expect("value");
    assert!(outcome.model_json.len() <= MODEL_RESULT_MAX_BYTES, "{}", outcome.model_json.len());
    assert!(!text.contains("INLINE-MARKER"), "{text}");
    assert!(!value_text.contains("INLINE-MARKER"), "{value_text}");
    assert!(text.contains("sha256"), "{text}");
    let held = codebox
        .system_intermediate(&caller, &outcome.model.cell_id, "b0")
        .expect("cell kept the first body");
    assert!(held.windows(13).any(|window| window == b"INLINE-MARKER"));
}

struct ReenterHost {
    codebox: Codebox,
    caller: Caller,
    inner_status: String,
    inner_invoked: bool,
}

impl NestedTool for ReenterHost {
    fn invoke(&mut self, _call: &NestedCall<'_>, cancel: &Cancel) -> ToolReturn {
        let mut inner_host = FlagHost { invoked: false };
        let inner = self.codebox.submit(
            request(self.caller.clone(), summary_program(), cancel.clone()),
            &mut inner_host,
        );
        self.inner_status = inner.model.status.to_string();
        self.inner_invoked = inner_host.invoked;
        ToolReturn {
            status: ToolStatus::Ok,
            intermediate: b"outer-ok".to_vec(),
            error: None,
            possibly_sent: false,
        }
    }
}

#[test]
fn nested_submit_while_the_session_cell_is_live_is_refused() {
    let codebox = Codebox::new();
    let caller = reader("dsh", "sess-live");
    let mut host = ReenterHost {
        codebox: codebox.clone(),
        caller: caller.clone(),
        inner_status: String::new(),
        inner_invoked: true,
    };
    let program = json!({
        "return_bind": "a",
        "operations": [
            {"op": "call", "tool": "report.read", "args": {"id": "a"}, "bind": "a"}
        ]
    });
    let outcome = codebox.submit(request(caller, program, Cancel::new()), &mut host);
    assert_eq!(outcome.model.status, "done");
    assert_eq!(host.inner_status, "refused");
    assert!(!host.inner_invoked);
    assert!(!model_text(&outcome.model_json).contains("SYNTHETIC-REPORT"));
}

#[test]
fn terminate_unknown_cell_is_false() {
    let codebox = Codebox::new();
    let caller = reader("dsh", "sess-none");
    assert!(!codebox.terminate(&caller, "cell-404"));
}
