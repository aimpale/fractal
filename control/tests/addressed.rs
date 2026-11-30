//! Focused S3 control-slice checks: one stored result, independent addressed
//! recipients, durable read/received evidence, and no synthesized model turn.

use fractal_control::authority::Owner;
use fractal_control::ids::{canonical_hash, new_id};
use fractal_control::model::*;
use fractal_control::scheduler::{AddressedSnapshot, decide_addressed};
use serde_json::json;

fn req(task: &str) -> StartRequest {
    StartRequest {
        project: "synthetic-addressed".into(),
        cwd: std::env::current_dir().unwrap(),
        scope: "text-only addressed result; no external writes".into(),
        allowed_task: task.into(),
        destination: "dsh".into(),
        primary: "codex".into(),
        max_assignments: 1,
        continuation: true,
        authority: "test:trusted".into(),
        requested_model: None,
        requested_effort: None,
        worker_filesystem: FilesystemRights::WorkspaceWrite,
        logical_session_id: String::new(),
        native_thread_id: String::new(),
        producer: String::new(),
        zones: Vec::new(),
        session_trust: false,
        explicit_authorization: false,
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

fn call(b: &NativeBinding, task: &str, call_id: &str) -> ToolCall {
    let payload = json!({"task": task});
    ToolCall {
        connection_id: b.connection_id.clone(),
        thread_id: b.thread_id.clone(),
        turn_id: "turn-1".into(),
        call_id: call_id.into(),
        tool: "fractal_delegate".into(),
        payload_hash: canonical_hash(&payload),
        payload,
        task: task.into(),
    }
}

fn accept(owner: &mut Owner, b: &NativeBinding, task: &str) -> Assignment {
    match owner
        .store_mut()
        .accept_assignment(
            &call(b, task, "call-1"),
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
        reason: "synthetic addressed result".into(),
        produced_at_ms: 1,
    }
}

fn recipient(
    id: &str,
    view: &StartView,
    connection: &str,
    thread: &str,
    continuation: bool,
) -> AddressedRecipient {
    AddressedRecipient {
        recipient_id: id.into(),
        logical_session_id: format!("session-{id}"),
        target_connection: connection.into(),
        target_thread: thread.into(),
        recipient_work_id: view.work.id.clone(),
        recipient_revision: view.revision.revision,
        grant_id: if continuation {
            view.grant.id.clone()
        } else {
            String::new()
        },
        continuation,
        visibility: delivery_visibility::RESULT.into(),
    }
}

fn source_owner() -> (tempfile::TempDir, Owner, StartView, NativeBinding) {
    let dir = tempfile::tempdir().unwrap();
    let mut owner = Owner::open(dir.path()).unwrap();
    let view = owner.issue_work(&req("SOURCE TASK")).unwrap();
    let b = binding(&view, "conn-source", "thread-source");
    owner.store_mut().insert_binding(&b).unwrap();
    (dir, owner, view, b)
}

fn snapshot(d: &AddressedDelivery, current_revision: u64) -> AddressedSnapshot {
    AddressedSnapshot {
        delivery_state: d.state.clone(),
        recipient_id: d.recipient_id.clone(),
        target_connection: d.target_connection.clone(),
        live_connection: d.target_connection.clone(),
        target_thread: d.target_thread.clone(),
        live_thread: d.target_thread.clone(),
        binding_attached: true,
        continuation_right: d.continuation,
        work_revoked: false,
        revision_open: true,
        delivery_revision: d.revision,
        current_revision,
        primary_idle: true,
        primary_busy_reason: None,
        pending_permission: false,
    }
}

#[test]
fn one_result_has_independent_recipients_and_durable_read_received_evidence() {
    let (_dir, mut owner, source, b) = source_owner();
    let assignment = accept(&mut owner, &b, "SOURCE TASK");
    let dependent = owner.issue_work(&req("DEPENDENT TASK")).unwrap();
    let eligible = recipient(
        "recipient-y",
        &dependent,
        "conn-y",
        "thread-y",
        true,
    );
    let inbox = recipient(
        "recipient-inbox",
        &dependent,
        "conn-inbox",
        "thread-inbox",
        false,
    );
    let metadata = AddressedRecipient {
        visibility: delivery_visibility::METADATA.into(),
        ..recipient(
            "recipient-metadata",
            &dependent,
            "conn-meta",
            "thread-meta",
            false,
        )
    };
    let epoch = owner.epoch();
    let r = result(&source, &assignment.id, "304.30");
    let (stored, notification, deliveries) = owner
        .store_mut()
        .record_result_with_recipients(
            r,
            None,
            vec![eligible, inbox, metadata],
            epoch,
        )
        .unwrap();
    assert!(notification.is_none());
    assert_eq!(stored.text, "304.30");
    assert_eq!(deliveries.len(), 3);
    assert!(deliveries.iter().all(|d| d.state == delivery_state::PENDING));
    assert!(deliveries.iter().all(|d| d.result_id == stored.id));

    let view = owner.inspect(&source.work.id).unwrap();
    assert_eq!(view.results.len(), 1, "the source result is stored once");
    assert!(view.notifications.is_empty());
    assert!(view.continuations.is_empty());
    assert_eq!(view.addressed_deliveries.len(), 3);

    let inbox_row = deliveries
        .iter()
        .find(|d| d.recipient_id == "recipient-inbox")
        .unwrap();
    let read = owner
        .store_mut()
        .read_addressed_delivery(
            &inbox_row.id,
            "recipient-inbox",
            "conn-inbox",
            "thread-inbox",
        )
        .unwrap();
    assert_eq!(read.text.as_deref(), Some("304.30"));
    assert!(read.delivery.read_at_ms.is_some());
    assert_eq!(read.result.id, stored.id);
    assert!(owner
        .store_mut()
        .mark_addressed_received(
            &inbox_row.id,
            "recipient-inbox",
            "conn-inbox",
            "thread-inbox",
            "receipt-1",
        )
        .unwrap());
    assert!(
        owner
            .store_mut()
            .mark_addressed_received(
                &inbox_row.id,
                "recipient-inbox",
                "conn-inbox",
                "thread-inbox",
                "receipt-1",
            )
            .unwrap(),
        "the same durable receipt is idempotent"
    );
    assert!(
        !owner
            .store_mut()
            .mark_addressed_received(
                &inbox_row.id,
                "recipient-inbox",
                "conn-inbox",
                "thread-inbox",
                "receipt-late",
            )
            .unwrap(),
        "a different later ACK is evidence, not a second effect"
    );
    let inbox_after = owner
        .store()
        .load_addressed_delivery(&inbox_row.id)
        .unwrap()
        .unwrap();
    assert!(inbox_after.received_at_ms.is_some());
    assert_eq!(inbox_after.receipt_id.as_deref(), Some("receipt-1"));
    assert_eq!(inbox_after.state, delivery_state::PENDING);

    let meta_row = deliveries
        .iter()
        .find(|d| d.recipient_id == "recipient-metadata")
        .unwrap();
    let meta_read = owner
        .store_mut()
        .read_addressed_delivery(
            &meta_row.id,
            "recipient-metadata",
            "conn-meta",
            "thread-meta",
        )
        .unwrap();
    assert!(
        meta_read.text.is_none(),
        "metadata visibility must not expose the body"
    );
    assert_eq!(meta_read.result.sha256, stored.sha256);

    let eligible_row = deliveries
        .iter()
        .find(|d| d.recipient_id == "recipient-y")
        .unwrap();
    assert!(owner
        .store_mut()
        .mark_addressed_sending(
            &inbox_row.id,
            "recipient-inbox",
            "conn-inbox",
            "thread-inbox",
            epoch,
        )
        .is_err(), "a read-only recipient never gets a model effect");
    let sending = owner
        .store_mut()
        .mark_addressed_sending(
            &eligible_row.id,
            "recipient-y",
            "conn-y",
            "thread-y",
            epoch,
        )
        .unwrap();
    assert_eq!(sending.state, delivery_state::SENDING);
    assert!(owner
        .store_mut()
        .mark_addressed_accepted(
            &eligible_row.id,
            "recipient-y",
            "conn-y",
            "thread-y",
        )
        .unwrap());
    assert!(owner
        .store_mut()
        .mark_addressed_observed(
            &eligible_row.id,
            "recipient-y",
            "conn-y",
            "thread-y",
        )
        .unwrap());
    assert!(
        !owner
            .store_mut()
            .mark_addressed_unknown(
                &eligible_row.id,
                "recipient-y",
                "conn-y",
                "thread-y",
                "late unknown",
            )
            .unwrap(),
        "a terminal observed row is not rewritten to unknown"
    );
}

#[test]
fn busy_recipient_holds_only_its_row_and_the_other_still_proceeds() {
    let (_dir, mut owner, source, b) = source_owner();
    let assignment = accept(&mut owner, &b, "SOURCE TASK");
    // The scenario deliberately reuses the same assignment name and the same
    // directory; only the registered recipient/work identity addresses a row.
    let busy_work = owner.issue_work(&req("проверить результат")).unwrap();
    let idle_work = owner.issue_work(&req("проверить результат")).unwrap();
    assert_ne!(busy_work.work.id, idle_work.work.id);
    let busy = recipient("recipient-busy", &busy_work, "conn-busy", "thread-busy", true);
    let idle = recipient("recipient-idle", &idle_work, "conn-idle", "thread-idle", true);
    let epoch = owner.epoch();
    let deliveries = owner
        .store_mut()
        .record_result_with_recipients(
            result(&source, &assignment.id, "shared result"),
            None,
            vec![busy, idle],
            epoch,
        )
        .unwrap()
        .2;
    let busy_row = deliveries
        .iter()
        .find(|d| d.recipient_id == "recipient-busy")
        .unwrap();
    let idle_row = deliveries
        .iter()
        .find(|d| d.recipient_id == "recipient-idle")
        .unwrap();
    let mut busy_snapshot = snapshot(busy_row, 1);
    busy_snapshot.primary_idle = false;
    busy_snapshot.primary_busy_reason = Some("independent turn in flight".into());
    assert!(matches!(
        decide_addressed(&busy_snapshot),
        DeliveryDecision::Deferred(_)
    ));
    assert!(matches!(
        decide_addressed(&snapshot(idle_row, 1)),
        DeliveryDecision::Eligible
    ));
    let sent = owner
        .store_mut()
        .mark_addressed_sending(
            &idle_row.id,
            "recipient-idle",
            "conn-idle",
            "thread-idle",
            epoch,
        )
        .unwrap();
    assert_eq!(sent.state, delivery_state::SENDING);
    let busy_after = owner
        .store()
        .load_addressed_delivery(&busy_row.id)
        .unwrap()
        .unwrap();
    assert_eq!(
        busy_after.state,
        delivery_state::PENDING,
        "the busy recipient keeps its queued independent row"
    );
    let view = owner.inspect(&source.work.id).unwrap();
    assert_eq!(view.results.len(), 1);
}

#[test]
fn revoke_blocks_the_dependent_effect_but_read_and_receipt_remain_evidence() {
    let (_dir, mut owner, source, b) = source_owner();
    let assignment = accept(&mut owner, &b, "SOURCE TASK");
    let dependent = owner.issue_work(&req("DEPENDENT TASK")).unwrap();
    let epoch = owner.epoch();
    let delivery = owner
        .store_mut()
        .record_result_with_recipients(
            result(&source, &assignment.id, "late value"),
            None,
            vec![recipient(
                "recipient-y",
                &dependent,
                "conn-y",
                "thread-y",
                true,
            )],
            epoch,
        )
        .unwrap()
        .2
        .remove(0);
    let report = owner
        .store_mut()
        .revoke(&dependent.work.id, "permission withdrawn", "test:user")
        .unwrap();
    assert!(report.addressed_blocked >= 1);
    let blocked = owner
        .store()
        .load_addressed_delivery(&delivery.id)
        .unwrap()
        .unwrap();
    assert_eq!(blocked.state, delivery_state::BLOCKED);
    assert!(owner
        .store_mut()
        .mark_addressed_sending(
            &delivery.id,
            "recipient-y",
            "conn-y",
            "thread-y",
            epoch,
        )
        .is_err());
    assert!(!owner
        .store_mut()
        .mark_addressed_accepted(
            &delivery.id,
            "recipient-y",
            "conn-y",
            "thread-y",
        )
        .unwrap(), "a late native ACK must not revive a blocked row");
    let read = owner
        .store_mut()
        .read_addressed_delivery(
            &delivery.id,
            "recipient-y",
            "conn-y",
            "thread-y",
        )
        .unwrap();
    assert_eq!(read.text.as_deref(), Some("late value"));
    assert!(owner
        .store_mut()
        .mark_addressed_received(
            &delivery.id,
            "recipient-y",
            "conn-y",
            "thread-y",
            "receipt-after-revoke",
        )
        .unwrap());
    let after = owner
        .store()
        .load_addressed_delivery(&delivery.id)
        .unwrap()
        .unwrap();
    assert_eq!(
        after.state,
        delivery_state::BLOCKED,
        "read/receipt cannot resurrect revoked authority"
    );
    assert!(after.received_at_ms.is_some());
}

#[test]
fn stale_recipient_revision_and_wrong_binding_never_start_a_turn() {
    let (_dir, mut owner, source, b) = source_owner();
    let assignment = accept(&mut owner, &b, "SOURCE TASK");
    let dependent = owner.issue_work(&req("DEPENDENT TASK")).unwrap();
    let epoch = owner.epoch();
    let delivery = owner
        .store_mut()
        .record_result_with_recipients(
            result(&source, &assignment.id, "value"),
            None,
            vec![recipient(
                "recipient-y",
                &dependent,
                "conn-y",
                "thread-y",
                true,
            )],
            epoch,
        )
        .unwrap()
        .2
        .remove(0);
    assert!(owner
        .store_mut()
        .read_addressed_delivery(
            &delivery.id,
            "recipient-other",
            "conn-y",
            "thread-y",
        )
        .is_err());
    assert!(owner
        .store()
        .load_addressed_delivery(&delivery.id)
        .unwrap()
        .unwrap()
        .read_at_ms
        .is_none());
    assert!(owner
        .store_mut()
        .mark_addressed_sending(
            &delivery.id,
            "recipient-y",
            "conn-y",
            "thread-foreign",
            epoch,
        )
        .is_err());
    let rev2 = owner
        .add_revision(&dependent.work.id, &req("DEPENDENT REV TWO"))
        .unwrap();
    assert_eq!(rev2.revision.revision, 2);
    let error = owner
        .store_mut()
        .mark_addressed_sending(
            &delivery.id,
            "recipient-y",
            "conn-y",
            "thread-y",
            epoch,
        )
        .unwrap_err();
    assert!(error.to_string().contains("control_authority_denied") || error.to_string().contains("control_conflict"));
    let after = owner
        .store()
        .load_addressed_delivery(&delivery.id)
        .unwrap()
        .unwrap();
    assert_eq!(after.state, delivery_state::SUPERSEDED);
}

#[test]
fn lost_ack_stays_unknown_and_a_late_ack_does_not_revive_it() {
    let (_dir, mut owner, source, b) = source_owner();
    let assignment = accept(&mut owner, &b, "SOURCE TASK");
    let dependent = owner.issue_work(&req("DEPENDENT TASK")).unwrap();
    let epoch = owner.epoch();
    let delivery = owner
        .store_mut()
        .record_result_with_recipients(
            result(&source, &assignment.id, "value"),
            None,
            vec![recipient(
                "recipient-y",
                &dependent,
                "conn-y",
                "thread-y",
                true,
            )],
            epoch,
        )
        .unwrap()
        .2
        .remove(0);
    owner
        .store_mut()
        .mark_addressed_sending(
            &delivery.id,
            "recipient-y",
            "conn-y",
            "thread-y",
            epoch,
        )
        .unwrap();
    assert!(owner
        .store_mut()
        .mark_addressed_unknown(
            &delivery.id,
            "recipient-y",
            "conn-y",
            "thread-y",
            "simulated lost ACK",
        )
        .unwrap());
    assert!(!owner
        .store_mut()
        .mark_addressed_accepted(
            &delivery.id,
            "recipient-y",
            "conn-y",
            "thread-y",
        )
        .unwrap());
    assert!(!owner
        .store_mut()
        .mark_addressed_observed(
            &delivery.id,
            "recipient-y",
            "conn-y",
            "thread-y",
        )
        .unwrap());
    let after = owner
        .store()
        .load_addressed_delivery(&delivery.id)
        .unwrap()
        .unwrap();
    assert_eq!(after.state, delivery_state::UNKNOWN);
    assert!(after.accepted_at_ms.is_none());
    assert!(after.observed_at_ms.is_none());

    let events = owner.inspect(&source.work.id).unwrap().events;
    assert!(events
        .iter()
        .any(|e| e.kind == "addressed_delivery.late_ack"));
}

#[test]
fn crash_after_sending_is_unknown_and_never_retried() {
    let (_dir, mut owner, source, b) = source_owner();
    let assignment = accept(&mut owner, &b, "SOURCE TASK");
    let dependent = owner.issue_work(&req("DEPENDENT TASK")).unwrap();
    let epoch = owner.epoch();
    let delivery = owner
        .store_mut()
        .record_result_with_recipients(
            result(&source, &assignment.id, "value"),
            None,
            vec![recipient(
                "recipient-y",
                &dependent,
                "conn-y",
                "thread-y",
                true,
            )],
            epoch,
        )
        .unwrap()
        .2
        .remove(0);
    owner
        .store_mut()
        .mark_addressed_sending(
            &delivery.id,
            "recipient-y",
            "conn-y",
            "thread-y",
            epoch,
        )
        .unwrap();
    let new_epoch = owner.store_mut().begin_owner_epoch(9999).unwrap();
    let report = owner.store_mut().recover_after_crash(new_epoch).unwrap();
    assert_eq!(report.unknown_deliveries, 1);
    let after = owner
        .store()
        .load_addressed_delivery(&delivery.id)
        .unwrap()
        .unwrap();
    assert_eq!(after.state, delivery_state::UNKNOWN);
    assert!(after
        .last_error
        .as_deref()
        .unwrap()
        .contains("no automatic retry"));
    assert!(!owner
        .store_mut()
        .mark_addressed_accepted(
            &delivery.id,
            "recipient-y",
            "conn-y",
            "thread-y",
        )
        .unwrap());
}

#[test]
fn duplicate_source_result_and_duplicate_recipient_are_rejected() {
    let (_dir, mut owner, source, b) = source_owner();
    let assignment = accept(&mut owner, &b, "SOURCE TASK");
    let dependent = owner.issue_work(&req("DEPENDENT TASK")).unwrap();
    let epoch = owner.epoch();
    owner
        .store_mut()
        .record_result_with_recipients(
            result(&source, &assignment.id, "first"),
            None,
            vec![recipient(
                "recipient-y",
                &dependent,
                "conn-y",
                "thread-y",
                true,
            )],
            epoch,
        )
        .unwrap();
    assert!(owner
        .store_mut()
        .record_result_with_recipients(
            result(&source, &assignment.id, "second"),
            None,
            Vec::new(),
            epoch,
        )
        .is_err());
    let view = owner.inspect(&source.work.id).unwrap();
    assert_eq!(view.results.len(), 1);
    assert_eq!(view.addressed_deliveries.len(), 1);

    let (_dir2, mut owner2, source2, b2) = source_owner();
    let assignment2 = accept(&mut owner2, &b2, "SOURCE TASK");
    let dependent2 = owner2.issue_work(&req("DEPENDENT TASK")).unwrap();
    let duplicate = vec![
        recipient("recipient-y", &dependent2, "conn-y", "thread-y", true),
        recipient("recipient-y", &dependent2, "conn-y2", "thread-y2", true),
    ];
    let epoch2 = owner2.epoch();
    let error = owner2
        .store_mut()
        .record_result_with_recipients(
            result(&source2, &assignment2.id, "value"),
            None,
            duplicate,
            epoch2,
        )
        .unwrap_err();
    assert!(error.to_string().contains("control_conflict"));
    assert!(owner2.inspect(&source2.work.id).unwrap().results.is_empty());
}

#[test]
fn addressed_insert_fault_rolls_back_the_single_source_result() {
    let (_dir, mut owner, source, b) = source_owner();
    let assignment = accept(&mut owner, &b, "SOURCE TASK");
    let dependent = owner.issue_work(&req("DEPENDENT TASK")).unwrap();
    let mut recipient = recipient(
        "recipient-fault",
        &dependent,
        "conn-fault",
        "thread-fault",
        true,
    );
    recipient.visibility = delivery_visibility::RESULT.into();
    owner
        .store_mut()
        .raw_conn()
        .execute_batch(
            "CREATE TRIGGER inject_addressed_fault BEFORE INSERT ON addressed_delivery \
             WHEN NEW.recipient_id='recipient-fault' BEGIN SELECT RAISE(ABORT,'injected'); END;",
        )
        .unwrap();
    let epoch = owner.epoch();
    let result_id = new_id("res");
    let r = ResultArtifact {
        id: result_id.clone(),
        assignment_id: assignment.id.clone(),
        work_id: source.work.id.clone(),
        revision: 1,
        status: result_state::USEFUL.into(),
        text: "atomic".into(),
        bytes: 6,
        sha256: "caller".into(),
        reason: "fault test".into(),
        produced_at_ms: 1,
    };
    assert!(owner
        .store_mut()
        .record_result_with_recipients(r, None, vec![recipient], epoch)
        .is_err());
    let count: i64 = owner
        .store_mut()
        .raw_conn()
        .query_row(
            "SELECT COUNT(*) FROM result WHERE id=?1",
            rusqlite::params![result_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 0, "no result may survive without its delivery row");
}

#[test]
fn stored_result_needs_a_separate_grant_on_a_new_binding_and_stays_one_row() {
    let (_dir, mut owner, source, b) = source_owner();
    let assignment = accept(&mut owner, &b, "SOURCE TASK");
    let dependent = owner.issue_work(&req("DEPENDENT TASK")).unwrap();
    let eligible = recipient("recipient-y", &dependent, "conn-y", "thread-y", true);
    let inbox = recipient("recipient-inbox", &dependent, "conn-inbox", "thread-inbox", false);
    let epoch = owner.epoch();
    let stored = result(&source, &assignment.id, "304.30");
    let stored_id = stored.id.clone();
    let (stored, _note, deliveries) = owner
        .store_mut()
        .record_result_with_recipients(stored, None, vec![eligible, inbox], epoch)
        .unwrap();
    let delivery = deliveries.iter().find(|row| row.recipient_id == "recipient-y").unwrap().clone();
    let inbox_row = deliveries.iter().find(|row| row.recipient_id == "recipient-inbox").unwrap().clone();
    assert!(owner
        .store_mut()
        .read_addressed_delivery(&delivery.id, "recipient-y", "conn-y", "thread-new")
        .is_err());
    let unread = owner.store().load_addressed_delivery(&delivery.id).unwrap().unwrap();
    assert!(unread.read_at_ms.is_none());
    assert_eq!(unread.target_thread, "thread-y");
    assert!(matches!(
        owner.store_mut().authorize_prior_result_read(&inbox_row.id, "recipient-inbox", "thread-inbox-2"),
        Err(fractal_control::ControlError::Authority(_))
    ));
    assert!(matches!(
        owner.store_mut().authorize_prior_result_read(&delivery.id, "recipient-other", "thread-new"),
        Err(fractal_control::ControlError::Authority(_))
    ));
    assert!(owner
        .store_mut()
        .read_addressed_delivery(&delivery.id, "recipient-other", "conn-y", "thread-y")
        .is_err());
    let reference = owner
        .store_mut()
        .authorize_prior_result_read(&delivery.id, "recipient-y", "thread-new")
        .unwrap();
    let again = owner
        .store_mut()
        .authorize_prior_result_read(&delivery.id, "recipient-y", "thread-new")
        .unwrap();
    assert_eq!(again, reference);
    assert_eq!(reference.id, stored_id);
    assert_eq!(reference.sha256, stored.sha256);
    assert_eq!(reference.bytes, stored.bytes);
    assert_eq!(reference.bytes, "304.30".len());
    let read = owner
        .store_mut()
        .read_addressed_delivery(&delivery.id, "recipient-y", "conn-y", "thread-new")
        .unwrap();
    assert!(owner.store_mut().read_addressed_delivery_for(&delivery.id, "recipient-y", "conn-y", "thread-new", "dsh").is_err());
    assert!(owner.store_mut().read_addressed_delivery_for(&delivery.id, "recipient-y", "conn-y", "thread-y", "dsh").is_err());
    assert_eq!(read.result, reference);
    assert_eq!(read.text.as_deref(), Some("304.30"));
    let row = owner.store().load_addressed_delivery(&delivery.id).unwrap().unwrap();
    assert_eq!(row.target_thread, "thread-y");
    assert!(row.read_at_ms.is_some());
    let read_at = row.read_at_ms;
    assert_eq!(owner.inspect(&source.work.id).unwrap().results.len(), 1);
    assert_eq!(
        owner.store().events_for_work(&delivery.work_id, 100).unwrap().iter()
            .filter(|event| event.kind == KIND_PRIOR_RESULT_READ).count(),
        1
    );
    owner.revoke_local(&dependent.work.id, "grant closed", "test").unwrap();
    assert!(owner
        .store_mut()
        .read_addressed_delivery(&delivery.id, "recipient-y", "conn-y", "thread-new")
        .is_err());
    assert_eq!(
        owner.store().load_addressed_delivery(&delivery.id).unwrap().unwrap().read_at_ms,
        read_at
    );
    assert!(owner
        .store_mut()
        .authorize_prior_result_read(&delivery.id, "recipient-y", "thread-new")
        .is_err());
    let original = owner
        .store_mut()
        .read_addressed_delivery(&delivery.id, "recipient-y", "conn-y", "thread-y")
        .unwrap();
    assert_eq!(original.result.id, stored_id);
    assert_eq!(owner.inspect(&source.work.id).unwrap().results.len(), 1);
}

