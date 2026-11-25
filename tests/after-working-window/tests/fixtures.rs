use fractal_after_window_qa::d4::{context_view, head_meta, terminal_caption, waiting_user_decision, ContextView, WaitKind};
use fractal_after_window_qa::g2::{conditional_hint, separate_ledger, Episode};
use fractal_after_window_qa::s3::{deliver, dependent_leg, parent_return, route_dependent, Party, ResultRef, TabFace};
use serde_json::Value;
use std::fs;

fn fixture(name: &str) -> Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../qa/after-working-window/fixtures").join(name);
    serde_json::from_str(&fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))).unwrap()
}

fn party(value: &Value, directory: &str) -> Party {
    Party {
        work_id: value["work_id"].as_str().unwrap().into(),
        assignment_id: value["assignment_id"].as_str().unwrap().into(),
        attempt_id: value["attempt_id"].as_str().unwrap().into(),
        recipient_id: value["recipient_id"].as_str().unwrap().into(),
        parent_recipient_id: value["parent_recipient_id"].as_str().unwrap().into(),
        directory: directory.into(),
        title: value["title"].as_str().unwrap().into(),
    }
}

fn episode(value: &Value) -> Episode {
    Episode {
        event_id: value["event_id"].as_str().unwrap().into(),
        command: value["command"].as_str().unwrap().into(),
        cwd: value["cwd"].as_str().unwrap().into(),
        cause: value["cause"].as_str().unwrap().into(),
        source_revision: value["source_revision"].as_str().unwrap().into(),
        withdrawn: value["withdrawn"].as_bool().unwrap(),
    }
}

#[test]
fn s3_fixture_routes_to_y_and_leaves_the_focused_tab() {
    let spec = fixture("s3-same-directory.json");
    let directory = spec["directory"].as_str().unwrap();
    let producer = party(&spec["producer"], directory);
    let candidates: Vec<Party> = spec["candidates"].as_array().unwrap().iter().map(|row| party(row, directory)).collect();
    let routed = route_dependent(spec["dependency_recipient_assignment_id"].as_str().unwrap(), &candidates).unwrap();
    assert_eq!(routed.recipient_id, "actor-y");
    assert_ne!(dependent_leg(&routed), parent_return(&producer));
    assert_ne!(routed.assignment_id, spec["focus_assignment_id"].as_str().unwrap());
    let tabs: Vec<TabFace> = spec["candidates"].as_array().unwrap().iter().map(|row| TabFace {
        assignment_id: row["assignment_id"].as_str().unwrap().into(),
        turn_open: row["turn_open"].as_bool().unwrap(),
        permission_pending: row["permission_pending"].as_bool().unwrap(),
        draft: row["draft"].as_str().unwrap().into(),
    }).collect();
    let focus_before = tabs.iter().find(|tab| tab.assignment_id == "asg-tab2").unwrap().clone();
    let result = ResultRef {
        id: spec["result"]["id"].as_str().unwrap().into(),
        origin_assignment_id: producer.assignment_id,
        revision: spec["result"]["revision"].as_u64().unwrap(),
        sha256: spec["result"]["sha256"].as_str().unwrap().into(),
    };
    let (after, receipts) = deliver(&tabs, "asg-y", &result);
    let focus_after = after.iter().find(|tab| tab.assignment_id == "asg-tab2").unwrap();
    assert_eq!(focus_after, &focus_before);
    assert_eq!(receipts[0].sha256, result.sha256);
    assert_eq!(receipts[0].recipient_assignment_id, "asg-y");
}

#[test]
fn d4_fixture_keeps_receipt_a_and_names_the_attached_cli() {
    let spec = fixture("d4-ui.json");
    assert_eq!(context_view(None), ContextView::Unknown);
    assert_eq!(context_view(Some(spec["known_zero"].as_f64().unwrap())), ContextView::Percent(0.0));
    let answer = head_meta(spec["answer_receipt"]["model"].as_str(), spec["answer_receipt"]["effort"].as_str()).unwrap();
    let composer = spec["composer_after_switch"]["model"].as_str().unwrap();
    assert!(!answer.contains(composer));
    let new_reply = head_meta(spec["new_reply_receipt"]["model"].as_str(), spec["new_reply_receipt"]["effort"].as_str()).unwrap();
    assert!(new_reply.contains(composer));
    assert_ne!(new_reply, answer);
    let asked = &spec["addressed"];
    let decision = waiting_user_decision(&WaitKind::AddressedQuestion {
        work_id: asked["work_id"].as_str().unwrap().into(),
        session_id: asked["session_id"].as_str().unwrap().into(),
        attempt_id: asked["attempt_id"].as_str().unwrap().into(),
        request_id: asked["request_id"].as_str().unwrap().into(),
        owner_id: asked["owner_id"].as_str().unwrap().into(),
        operation: asked["operation"].as_str().unwrap().into(),
    }, "user-sol").unwrap();
    assert_eq!(decision.request_id, "request-1");
    assert!(waiting_user_decision(&WaitKind::WorkerBusy, "user-sol").is_none());
    let attached = spec["attached_cli"].as_str().unwrap();
    let caption = terminal_caption(Some(attached), true);
    assert_eq!(caption.cli_name, attached);
    assert_ne!(caption.cli_name, spec["other_composer_cli"].as_str().unwrap());
    assert!(!caption.text.contains("/clear"));
}

#[test]
fn g2_fixture_hints_only_the_same_registered_cause() {
    let spec = fixture("g2-hints.json");
    let registered = episode(&spec["registered"]);
    let hint = conditional_hint(&registered, &episode(&spec["same"])).unwrap();
    assert_eq!(hint.event_id, registered.event_id);
    let ledger = separate_ledger(&hint, true, false);
    assert!(ledger.delivered);
    assert!(!ledger.applied);
    assert!(conditional_hint(&registered, &episode(&spec["other_cause"])).is_none());
    assert!(conditional_hint(&registered, &episode(&spec["other_cwd"])).is_none());
    assert!(conditional_hint(&episode(&spec["withdrawn"]), &episode(&spec["same"])).is_none());
}
