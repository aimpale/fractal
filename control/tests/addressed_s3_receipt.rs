//! S3 receipt with another tab in focus.
//!
//! Real control store + route boundary: two tabs of the same project carry the
//! same task title and different logical sessions; a third tab is focused. The
//! stored result stays single and the addressed delivery/receipt is bound to
//! the exact recipient, never to the focused viewer or to the producer tab.

use fractal_control::authority::Owner;
use fractal_control::ids::{canonical_hash, new_id};
use fractal_control::model::*;
use fractal_control::route::{admit_return, ReturnAction, ReturnQuery};
use serde_json::json;

const TASK: &str = "проверить результат";

fn req(session: &str, thread: &str) -> StartRequest {
    StartRequest {
        project: "synthetic-s3".into(),
        cwd: std::env::current_dir().unwrap(),
        scope: "text-only addressed result; no external writes".into(),
        // Identical bytes for both tabs: the tab/session identity, not the
        // title, decides the recipient.
        allowed_task: TASK.into(),
        destination: "dsh".into(),
        primary: "codex".into(),
        max_assignments: 1,
        continuation: true,
        authority: "test:trusted".into(),
        requested_model: None,
        requested_effort: None,
        worker_filesystem: FilesystemRights::WorkspaceWrite,
        logical_session_id: session.into(),
        native_thread_id: thread.into(),
        producer: String::new(),
        zones: Vec::new(),
        session_trust: true,
        explicit_authorization: true,
    }
}

fn binding(view: &StartView, connection: &str, thread: &str) -> NativeBinding {
    NativeBinding {
        id: new_id("bind"),
        work_id: view.work.id.clone(),
        revision: view.revision.revision,
        adapter: "codex-app-server".into(),
        adapter_version: "0.167.2".into(),
        connection_id: connection.into(),
        thread_id: thread.into(),
        model_reported: Some("test-model".into()),
        effort_reported: None,
        cwd: view.grant.execution_policy.project_root.clone(),
        created_at_ms: 1,
    }
}

fn call(b: &NativeBinding, call_id: &str) -> ToolCall {
    let payload = json!({"task": TASK});
    ToolCall {
        connection_id: b.connection_id.clone(),
        thread_id: b.thread_id.clone(),
        turn_id: "turn-1".into(),
        call_id: call_id.into(),
        tool: "fractal_delegate".into(),
        payload_hash: canonical_hash(&payload),
        payload,
        task: TASK.into(),
    }
}

fn assignment(owner: &mut Owner, b: &NativeBinding, call_id: &str) -> Assignment {
    match owner
        .store_mut()
        .accept_assignment(
            &call(b, call_id),
            b,
            1,
            &json!({"adapter": "dsh-headless"}),
            "0.2.2-rc.1",
        )
        .unwrap()
    {
        AcceptOutcome::Accepted { assignment, .. } => assignment,
        other => panic!("expected accepted, got {other:?}"),
    }
}

fn delivered(view: &StartView, recipient_id: &str, connection: &str, thread: &str) -> AddressedRecipient {
    AddressedRecipient {
        recipient_id: recipient_id.into(),
        logical_session_id: "session-b".into(),
        target_connection: connection.into(),
        target_thread: thread.into(),
        recipient_work_id: view.work.id.clone(),
        recipient_revision: view.revision.revision,
        grant_id: view.grant.id.clone(),
        continuation: true,
        visibility: delivery_visibility::RESULT.into(),
    }
}

fn result(work: &StartView, assignment_id: &str, text: &str) -> ResultArtifact {
    ResultArtifact {
        id: new_id("res"),
        assignment_id: assignment_id.into(),
        work_id: work.work.id.clone(),
        revision: work.revision.revision,
        status: result_state::USEFUL.into(),
        text: text.into(),
        bytes: text.len(),
        sha256: "caller-supplied".into(),
        reason: "synthetic s3 receipt".into(),
        produced_at_ms: 1,
    }
}

fn ready(notification_state: &str) -> ReturnQuery {
    ReturnQuery {
        notification_state: notification_state.into(),
        target_session: "session-b".into(),
        target_thread: "thread-b".into(),
        live_session: "session-b".into(),
        live_thread: "thread-b".into(),
        viewer_session: "session-c".into(),
        binding_attached: true,
        primary_idle: true,
        pending_permission: false,
        work_revoked: false,
        revision_open: true,
        notification_revision: 1,
        current_revision: 1,
        continuation_right: true,
        host_authority: true,
        authorized_replacement_thread: String::new(),
        live_provider: "codex".into(),
        prepared_first_input: false,
    }
}

#[test]
fn focused_other_tab_does_not_take_the_receipt_and_the_exact_recipient_does() {
    let dir = tempfile::tempdir().unwrap();
    let mut owner = Owner::open(dir.path()).unwrap();
    let epoch = owner.epoch();

    // Producer tab A and recipient tab B: same project, same task title.
    let a = owner.issue_work(&req("session-a", "thread-a")).unwrap();
    let b_work = owner.issue_work(&req("session-b", "thread-b")).unwrap();
    assert_ne!(a.work.id, b_work.work.id, "two tabs are two works");
    assert_eq!(a.grant.execution_policy.project_root, b_work.grant.execution_policy.project_root);
    assert_eq!(a.grant.allowed_task, b_work.grant.allowed_task);

    let source_binding = binding(&a, "conn-a", "thread-a");
    owner.store_mut().insert_binding(&source_binding).unwrap();
    let source_assignment = assignment(&mut owner, &source_binding, "call-a");
    let text = "результат для Y";
    let sha = fractal_control::ids::sha256_hex(text.as_bytes());
    let (stored, _notification, deliveries) = owner
        .store_mut()
        .record_result_with_recipients(
            result(&a, &source_assignment.id, text),
            None,
            vec![delivered(&b_work, "b", "conn-b", "thread-b")],
            epoch,
        )
        .unwrap();
    assert_eq!(deliveries.len(), 1, "one addressed row for the exact recipient");
    assert_eq!(stored.sha256, sha);

    // The focused third tab C must not receive anything.
    assert!(owner.store().inbox_for_recipient("b", 10).unwrap().len() == 1);
    assert!(owner.store().inbox_for_recipient("a", 10).unwrap().is_empty());
    assert!(owner.store().inbox_for_recipient("c", 10).unwrap().is_empty());

    // The route requires the live session to be B; a focused C never receives.
    assert_eq!(admit_return(&ready(notification_state::PENDING)).0, ReturnAction::Deliver);
    let mut focused = ready(notification_state::PENDING);
    focused.live_session = "session-c".into();
    focused.live_thread = "thread-c".into();
    assert_eq!(admit_return(&focused).0, ReturnAction::Block);

    // Read + receipt belong to B only.
    let row = &owner.store().inbox_for_recipient("b", 10).unwrap()[0];
    let read = owner
        .store_mut()
        .read_addressed_delivery(&row.id, "b", "conn-b", "thread-b")
        .unwrap();
    assert_eq!(read.result.sha256, sha);
    assert_eq!(read.text.as_deref(), Some(text));
    let wrong = owner
        .store_mut()
        .read_addressed_delivery(&row.id, "c", "conn-c", "thread-c");
    assert!(wrong.is_err(), "another tab cannot read B's addressed row");

    let state_before = row.state.clone();
    assert!(owner
        .store_mut()
        .mark_addressed_received(&row.id, "b", "conn-b", "thread-b", "receipt-b-1")
        .unwrap());
    let wrong_receipt = owner
        .store_mut()
        .mark_addressed_received(&row.id, "c", "conn-c", "thread-c", "receipt-c-1");
    assert!(wrong_receipt.is_err(), "the focused tab cannot mint B's receipt");
    let after = owner.store().load_addressed_delivery(&row.id).unwrap().unwrap();
    assert_eq!(after.state, state_before, "received evidence is not a state rewrite");
    assert_eq!(after.receipt_id.as_deref(), Some("receipt-b-1"));
    assert!(after.received_at_ms.is_some());

    // Producer A's stored result and B's own work are unchanged; C has nothing.
    let kept = owner.store().result_for_assignment(&source_assignment.id).unwrap().unwrap();
    assert_eq!(kept.sha256, sha);
    assert!(owner.store().load_work(&a.work.id).unwrap().unwrap().revoked_at_ms.is_none());
    assert!(owner.store().load_work(&b_work.work.id).unwrap().unwrap().revoked_at_ms.is_none());
    assert!(owner.store().inbox_for_recipient("c", 10).unwrap().is_empty());

    // The second tab's identical task is not the producer's result.
    assert!(owner.store().result_for_assignment("none-for-b").unwrap().is_none());
}

#[test]
fn focused_tab_return_and_a_late_receipt_do_not_rewrite_recipient_b() {
    let dir = tempfile::tempdir().unwrap();
    let mut owner = Owner::open(dir.path()).unwrap();
    let epoch = owner.epoch();
    let a = owner.issue_work(&req("session-a", "thread-a")).unwrap();
    let b_work = owner.issue_work(&req("session-b", "thread-b")).unwrap();
    let source_binding = binding(&a, "conn-a", "thread-a");
    owner.store_mut().insert_binding(&source_binding).unwrap();
    let source_assignment = assignment(&mut owner, &source_binding, "call-a2");
    let text = "поздняя квитанция";
    let (stored, _, deliveries) = owner
        .store_mut()
        .record_result_with_recipients(
            result(&a, &source_assignment.id, text),
            None,
            vec![delivered(&b_work, "b", "conn-b", "thread-b")],
            epoch,
        )
        .unwrap();
    let row = deliveries[0].clone();
    assert_eq!(row.recipient_id, "b");
    assert_eq!(stored.sha256, fractal_control::ids::sha256_hex(text.as_bytes()));

    // B reads, then a later ACK tries to replace the stored receipt.
    owner.store_mut().read_addressed_delivery(&row.id, "b", "conn-b", "thread-b").unwrap();
    assert!(owner.store_mut().mark_addressed_received(&row.id, "b", "conn-b", "thread-b", "receipt-b-1").unwrap());
    assert!(!owner
        .store_mut()
        .mark_addressed_received(&row.id, "b", "conn-b", "thread-b", "receipt-b-late")
        .unwrap(), "a later ACK for the same delivery is inspect-only");
    let after = owner.store().load_addressed_delivery(&row.id).unwrap().unwrap();
    assert_eq!(after.receipt_id.as_deref(), Some("receipt-b-1"));

    // Focus returns to A: A still cannot take B's row or receipt.
    let mut back_on_a = ready(notification_state::PENDING);
    back_on_a.live_session = "session-a".into();
    back_on_a.live_thread = "thread-a".into();
    back_on_a.viewer_session = "session-a".into();
    assert_eq!(admit_return(&back_on_a).0, ReturnAction::Block);
    assert!(owner
        .store_mut()
        .mark_addressed_accepted(&row.id, "a", "conn-a", "thread-a")
        .is_err(), "A cannot accept B's addressed row");
    assert!(owner
        .store_mut()
        .mark_addressed_received(&row.id, "c", "conn-c", "thread-c", "receipt-c-2")
        .is_err());
    assert_eq!(owner.store().inbox_for_recipient("a", 10).unwrap().len(), 0);
    assert_eq!(owner.store().inbox_for_recipient("b", 10).unwrap().len(), 1);
    assert!(owner.store().load_work(&b_work.work.id).unwrap().unwrap().revoked_at_ms.is_none());
}
