use fractal_control::authority::{Owner, read_status};
use fractal_control::ids::{canonical_hash, new_id};
use fractal_control::model::*;
use fractal_control::scheduler::decide;
use fractal_control::store::Store;
use serde_json::json;

fn req(task: &str) -> StartRequest {
    StartRequest {
        project: "synthetic-invoice".into(),
        cwd: std::env::current_dir().unwrap(),
        scope: "text-only invoice check; no external writes".into(),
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

fn binding(view: &StartView) -> NativeBinding {
    NativeBinding {
        id: new_id("bind"),
        work_id: view.work.id.clone(),
        revision: view.revision.revision,
        adapter: "codex-app-server".into(),
        adapter_version: "0.167.1".into(),
        connection_id: "conn_test".into(),
        thread_id: "thread_test".into(),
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
        turn_id: "turn_1".into(),
        call_id: call_id.into(),
        tool: "fractal_delegate".into(),
        payload_hash: canonical_hash(&payload),
        payload,
        task: task.into(),
    }
}

fn accept(
    owner: &mut Owner,
    b: &NativeBinding,
    task: &str,
    call_id: &str,
) -> AcceptOutcome {
    owner.store_mut()
        .accept_assignment(
            &call(b, task, call_id),
            b,
            1,
            &json!({"adapter": "dsh-headless", "adapter_version": "0.2.2-rc.1"}),
            "0.2.2-rc.1",
        )
        .unwrap()
}

fn result(work_id: &str, rev: u64, assignment_id: &str, text: &str) -> ResultArtifact {
    ResultArtifact {
        id: new_id("res"),
        assignment_id: assignment_id.into(),
        work_id: work_id.into(),
        revision: rev,
        status: result_state::USEFUL.into(),
        text: text.into(),
        bytes: text.len(),
        sha256: "sha".into(),
        reason: "test".into(),
        produced_at_ms: 1,
    }
}

fn notification(
    work_id: &str,
    rev: u64,
    assignment_id: &str,
    result_id: &str,
) -> Notification {
    Notification {
        id: new_id("ntf"),
        assignment_id: assignment_id.into(),
        work_id: work_id.into(),
        revision: rev,
        result_id: result_id.into(),
        target_connection: "conn_test".into(),
        target_thread: "thread_test".into(),
        payload_text: "FRACTAL_CONTROL_RESULT test".into(),
        delivery_id: new_id("del"),
        state: notification_state::PENDING.into(),
        created_at_ms: 1,
        sending_at_ms: None,
        accepted_at_ms: None,
        observed_at_ms: None,
        continued_at_ms: None,
        last_error: None,
    }
}

fn setup(task: &str) -> (tempfile::TempDir, Owner, StartView, NativeBinding) {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Owner::open(dir.path()).unwrap();
    let view = store.issue_work(&req(task)).unwrap();
    let b = binding(&view);
    store.store_mut().insert_binding(&b).unwrap();
    (dir, store, view, b)
}

#[test]
fn task_expansion_is_rejected_before_spending_the_grant() {
    let (_dir, mut store, view, b) = setup("ALLOWED TASK");
    let rejected = accept(&mut store, &b, "DIFFERENT TASK", "call-1");
    match rejected {
        AcceptOutcome::Rejected { code, expected_task, .. } => {
            assert_eq!(code, "task_out_of_scope");
            assert_eq!(expected_task.as_deref(), Some("ALLOWED TASK"));
        }
        other => panic!("expected rejection, got {other:?}"),
    }
    let grant = store.store_mut()
        .load_grant_for_revision(&view.work.id, view.revision.revision)
        .unwrap()
        .unwrap();
    assert_eq!(grant.used_assignments, 0, "a rejected proposal spends nothing");
    assert!(store.inspect(&view.work.id).unwrap().assignments.is_empty());
}

#[test]
fn duplicate_call_identity_reuses_and_conflict_is_explicit() {
    let (_dir, mut store, view, b) = setup("SAME TASK");
    let first = accept(&mut store, &b, "SAME TASK", "call-1");
    let assignment_id = match first {
        AcceptOutcome::Accepted { assignment, .. } => assignment.id,
        other => panic!("expected accepted, got {other:?}"),
    };
    let replay = accept(&mut store, &b, "SAME TASK", "call-1");
    match replay {
        AcceptOutcome::Existing { assignment, reused_call, .. } => {
            assert_eq!(assignment.id, assignment_id);
            assert!(reused_call);
        }
        other => panic!("expected existing replay, got {other:?}"),
    }
    // Same ID and same payload still reuses; mutate the payload under the same ID
    // through a second call struct to force the conflict branch.
    let mut different = call(&b, "SAME TASK", "call-1");
    different.payload = json!({"task": "OTHER"});
    different.payload_hash = canonical_hash(&different.payload);
    different.task = "OTHER".into();
    let conflict = store.store_mut()
        .accept_assignment(&different, &b, 1, &json!({}), "0.2.2-rc.1")
        .unwrap();
    assert!(matches!(conflict, AcceptOutcome::Conflict { .. }), "got {conflict:?}");
    let grant = store.store_mut()
        .load_grant_for_revision(&view.work.id, 1)
        .unwrap()
        .unwrap();
    assert_eq!(grant.used_assignments, 1);
}

#[test]
fn new_native_call_id_same_intent_does_not_spend_the_grant_twice() {
    let (_dir, mut store, view, b) = setup("SAME TASK");
    assert!(matches!(
        accept(&mut store, &b, "SAME TASK", "call-1"),
        AcceptOutcome::Accepted { .. }
    ));
    let reused = accept(&mut store, &b, "SAME TASK", "call-2");
    match reused {
        AcceptOutcome::Existing { assignment, reused_call, .. } => {
            assert!(!reused_call);
            assert_eq!(assignment.origin_call, "call-1");
        }
        other => panic!("expected intent reuse, got {other:?}"),
    }
    let grant = store.store_mut()
        .load_grant_for_revision(&view.work.id, 1)
        .unwrap()
        .unwrap();
    assert_eq!(grant.used_assignments, 1);
    assert_eq!(store.inspect(&view.work.id).unwrap().assignments.len(), 1);
}

#[test]
fn presend_crash_becomes_unknown_and_never_retries() {
    let (_dir, mut store, view, b) = setup("SAME TASK");
    assert!(matches!(
        accept(&mut store, &b, "SAME TASK", "call-1"),
        AcceptOutcome::Accepted { .. }
    ));
    let attempt_id = store.store()
        .attempt_for_assignment(&store.inspect(&view.work.id).unwrap().assignments[0].id)
        .unwrap()
        .unwrap()
        .id;
    assert_eq!(store.store_mut().load_attempt(&attempt_id).unwrap().unwrap().state, attempt_state::PRESEND);

    let new_epoch = store.store_mut().begin_owner_epoch(9999).unwrap();
    let recovery = store.store_mut().recover_after_crash(new_epoch).unwrap();
    assert_eq!(recovery.unknown_attempts, 1);
    let attempt = store.store_mut().load_attempt(&attempt_id).unwrap().unwrap();
    assert_eq!(attempt.state, attempt_state::UNKNOWN_AFTER_CRASH);
    assert!(attempt.diagnostic.as_deref().unwrap_or("").contains("no automatic retry"));
}

#[test]
fn sending_marker_crash_is_unknown_and_scheduler_never_retries() {
    let (_dir, mut store, view, b) = setup("SAME TASK");
    let assignment_id = match accept(&mut store, &b, "SAME TASK", "call-1") {
        AcceptOutcome::Accepted { assignment, .. } => assignment.id,
        other => panic!("{other:?}"),
    };
    let r = result(&view.work.id, 1, &assignment_id, "304.30");
    let n = notification(&view.work.id, 1, &assignment_id, &r.id);
    let notification_id = n.id.clone();
    store.store_mut()
        .record_result_and_notification(r, n, 1)
        .unwrap();
    store.store_mut()
        .mark_notification_sending(&notification_id, "FRACTAL_CONTROL_RESULT test")
        .unwrap();
    let new_epoch = store.store_mut().begin_owner_epoch(10000).unwrap();
    let recovery = store.store_mut().recover_after_crash(new_epoch).unwrap();
    assert_eq!(recovery.unknown_notifications, 1);
    let n = store.store_mut().load_notification(&notification_id).unwrap().unwrap();
    assert_eq!(n.state, notification_state::UNKNOWN);
    let decision = decide(&DeliverySnapshot {
        notification_state: n.state,
        notification_revision: n.revision,
        current_revision: 1,
        work_revoked: false,
        revision_open: true,
        continuation_right: true,
        primary_idle: true,
        primary_busy_reason: None,
        pending_permission: false,
    });
    assert!(matches!(decision, DeliveryDecision::NoRetry(_)));
}

#[test]
fn result_and_pending_notification_commit_atomically() {
    let (_dir, mut store, view, b) = setup("SAME TASK");
    let assignment_id = match accept(&mut store, &b, "SAME TASK", "call-1") {
        AcceptOutcome::Accepted { assignment, .. } => assignment.id,
        other => panic!("{other:?}"),
    };
    let r = result(&view.work.id, 1, &assignment_id, "atomic");
    let mut n = notification(&view.work.id, 1, &assignment_id, &r.id);
    n.id = "ntf_injected_fault".into();
    let result_id = r.id.clone();
    store.store_mut()
        .raw_conn()
        .execute_batch(
            "CREATE TRIGGER inject_fault BEFORE INSERT ON notification \
             WHEN NEW.id='ntf_injected_fault' BEGIN SELECT RAISE(ABORT,'injected'); END;",
        )
        .unwrap();
    let failed = store.store_mut().record_result_and_notification(r, n, 1);
    assert!(failed.is_err(), "fault must abort the transaction");
    let count: i64 = store.store_mut()
        .raw_conn()
        .query_row(
            "SELECT COUNT(*) FROM result WHERE id=?1",
            rusqlite::params![result_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 0, "the result must not survive without its pending notification");
    store.store_mut()
        .raw_conn()
        .execute_batch("DROP TRIGGER inject_fault;")
        .unwrap();
    let r = result(&view.work.id, 1, &assignment_id, "atomic");
    let n = notification(&view.work.id, 1, &assignment_id, &r.id);
    let (_, n) = store.store_mut().record_result_and_notification(r, n, 1).unwrap();
    assert_eq!(n.state, notification_state::PENDING);
}

#[test]
fn revoke_blocks_pending_and_late_result_is_inspect_only() {
    let (_dir, mut store, view, b) = setup("SAME TASK");
    let assignment_id = match accept(&mut store, &b, "SAME TASK", "call-1") {
        AcceptOutcome::Accepted { assignment, .. } => assignment.id,
        other => panic!("{other:?}"),
    };
    let revoke = store.store_mut()
        .revoke(&view.work.id, "test revoke", "test:user")
        .unwrap();
    assert!(revoke.changed);
    let r = result(&view.work.id, 1, &assignment_id, "late partial");
    let n = notification(&view.work.id, 1, &assignment_id, &r.id);
    let (r, n) = store.store_mut().record_result_and_notification(r, n, 1).unwrap();
    assert_eq!(r.status, result_state::STALE_REVOKED);
    assert_eq!(n.state, notification_state::BLOCKED);
    assert!(n.last_error.as_deref().unwrap().contains("revoked"));
    // Native cancellation is a separate observation, not the revoke itself.
    let attempt = store.store().attempt_for_assignment(&assignment_id).unwrap().unwrap();
    store.store_mut()
        .mark_attempt_cancel_requested(&attempt.id, "interrupt sent")
        .unwrap();
    let attempt = store.store_mut().load_attempt(&attempt.id).unwrap().unwrap();
    assert!(attempt.native_cancel_requested_at_ms.is_some());
    assert_eq!(attempt.native_terminal, None);
    let decision = decide(&DeliverySnapshot {
        notification_state: n.state,
        notification_revision: 1,
        current_revision: 1,
        work_revoked: true,
        revision_open: false,
        continuation_right: true,
        primary_idle: true,
        primary_busy_reason: None,
        pending_permission: false,
    });
    assert!(!matches!(decision, DeliveryDecision::Eligible));
}

#[test]
fn superseded_revision_return_cannot_open_the_new_revision() {
    let (_dir, mut store, view, b) = setup("REV ONE TASK");
    let assignment_id = match accept(&mut store, &b, "REV ONE TASK", "call-1") {
        AcceptOutcome::Accepted { assignment, .. } => assignment.id,
        other => panic!("{other:?}"),
    };
    let mut revision_req = req("REV TWO TASK");
    revision_req.authority = "test:trusted".into();
    let rev2 = store.store_mut().add_revision(&view.work.id, &revision_req, 1).unwrap();
    assert_eq!(rev2.revision.revision, 2);
    let r = result(&view.work.id, 1, &assignment_id, "stale");
    let n = notification(&view.work.id, 1, &assignment_id, &r.id);
    let (r, n) = store.store_mut().record_result_and_notification(r, n, 1).unwrap();
    assert_eq!(r.status, result_state::STALE_REVISION);
    assert_eq!(n.state, notification_state::SUPERSEDED);
    let send = store.store_mut().mark_notification_sending(&n.id, "should not send");
    assert!(send.is_err());
    let decision = decide(&DeliverySnapshot {
        notification_state: notification_state::PENDING.into(),
        notification_revision: 1,
        current_revision: 2,
        work_revoked: false,
        revision_open: true,
        continuation_right: true,
        primary_idle: true,
        primary_busy_reason: None,
        pending_permission: false,
    });
    assert!(matches!(decision, DeliveryDecision::Blocked(_)));
}

#[test]
fn owner_lease_contention_observer_reads_and_no_duplicate_work() {
    let dir = tempfile::tempdir().unwrap();
    let mut first = Owner::open(dir.path()).unwrap();
    let view = first.issue_work(&req("TASK")).unwrap();
    let count_before = read_status(dir.path()).unwrap().works.len();
    assert!(Owner::open(dir.path()).is_err(), "second owner must be refused");
    let status = read_status(dir.path()).unwrap();
    assert_eq!(status.works.len(), count_before, "observer creates no work");
    let store = Store::open_observer(dir.path()).unwrap();
    let inspected = store.inspect(&view.work.id).unwrap();
    assert_eq!(inspected.work.id, view.work.id);
    drop(store);
    drop(first);
    let second = Owner::open(dir.path()).unwrap();
    assert!(second.store().load_work(&view.work.id).unwrap().is_some());
    assert_eq!(read_status(dir.path()).unwrap().works.len(), count_before);
}

#[test]
fn cross_process_revoke_marker_is_applied_by_live_owner() {
    let dir = tempfile::tempdir().unwrap();
    let mut owner = Owner::open(dir.path()).unwrap();
    let view = owner.issue_work(&req("TASK")).unwrap();
    let outcome = Owner::revoke_cli(dir.path(), &view.work.id, "marker test", "test:user").unwrap();
    assert!(!outcome.confirmed);
    assert!(outcome.marker.as_ref().unwrap().exists());
    let applied = owner.apply_revoke_markers().unwrap();
    assert_eq!(applied.len(), 1);
    let work = owner.store().load_work(&view.work.id).unwrap().unwrap();
    assert!(work.revoked_at_ms.is_some());
    assert!(!outcome.marker.as_ref().unwrap().exists());
}

#[test]
fn late_native_observation_is_not_claimed_as_an_accepted_return() {
    let (_dir, mut store, view, b) = setup("SAME TASK");
    let assignment_id = match accept(&mut store, &b, "SAME TASK", "call-1") {
        AcceptOutcome::Accepted { assignment, .. } => assignment.id,
        other => panic!("{other:?}"),
    };
    let r = result(&view.work.id, 1, &assignment_id, "304.30");
    let n = notification(&view.work.id, 1, &assignment_id, &r.id);
    let (_, n) = store.store_mut().record_result_and_notification(r, n, 1).unwrap();
    store.store_mut().mark_notification_sending(&n.id, "payload").unwrap();
    store.store_mut().mark_notification_unknown(&n.id, "simulated late loss").unwrap();
    let accepted = store.store_mut().mark_notification_accepted(&n.id).unwrap();
    assert!(!accepted, "a late receipt must not transition an Unknown row");
    let observed = store.store_mut().mark_notification_observed(&n.id).unwrap();
    assert!(!observed, "a late output must not transition an Unknown row");
    let row = store.store_mut().load_notification(&n.id).unwrap().unwrap();
    assert_eq!(row.state, notification_state::UNKNOWN);
    let events = store.inspect(&view.work.id).unwrap().events;
    assert!(events.iter().any(|e| e.kind == "notification.late_observation"));
    assert!(!events.iter().any(|e| e.kind == "notification.native_accepted"));
}

#[test]
fn duplicate_return_and_continuation_are_not_a_new_experience() {
    let (_dir, mut store, view, b) = setup("SAME TASK");
    let assignment_id = match accept(&mut store, &b, "SAME TASK", "call-1") {
        AcceptOutcome::Accepted { assignment, .. } => assignment.id,
        other => panic!("{other:?}"),
    };
    let r1 = result(&view.work.id, 1, &assignment_id, "304.30");
    let n1 = notification(&view.work.id, 1, &assignment_id, &r1.id);
    let (_, n1) = store.store_mut().record_result_and_notification(r1, n1, 1).unwrap();
    let r2 = result(&view.work.id, 1, &assignment_id, "304.30");
    let n2 = notification(&view.work.id, 1, &assignment_id, &r2.id);
    assert!(
        store.store_mut().record_result_and_notification(r2, n2, 1).is_err(),
        "a duplicate return must be rejected"
    );
    let view_after = store.inspect(&view.work.id).unwrap();
    assert_eq!(view_after.results.len(), 1);
    assert_eq!(view_after.notifications.len(), 1);
    store.store_mut().mark_notification_sending(&n1.id, "payload").unwrap();
    store.store_mut().mark_notification_accepted(&n1.id).unwrap();
    let c1 = store.store_mut()
        .create_continuation(&n1.id, "thread_test", "turn_2", Some("turn_1"), Some("turn_1"))
        .unwrap();
    let c2 = store.store_mut()
        .create_continuation(&n1.id, "thread_test", "turn_2", Some("turn_1"), Some("turn_1"))
        .unwrap();
    assert_eq!(c1.id, c2.id, "duplicate continuation reuses the same record");
    store.store_mut()
        .finish_continuation(&c1.id, "completed", Some("304.30"))
        .unwrap();
    assert_eq!(store.store_mut().load_continuation(&c1.id).unwrap().unwrap().state, "completed");
}

#[test]
fn echoed_result_text_does_not_create_a_delegation_loop() {
    let (_dir, mut store, view, b) = setup("SAME TASK");
    let assignment_id = match accept(&mut store, &b, "SAME TASK", "call-1") {
        AcceptOutcome::Accepted { assignment, .. } => assignment.id,
        other => panic!("{other:?}"),
    };
    let r = result(&view.work.id, 1, &assignment_id, "304.30");
    let n = notification(&view.work.id, 1, &assignment_id, &r.id);
    let (r, _) = store.store_mut().record_result_and_notification(r, n, 1).unwrap();
    let echo_task = format!(
        "FRACTAL_CONTROL_RESULT\ndelivery_id: del_x\nresult:\n{}",
        r.text
    );
    let echoed = accept(&mut store, &b, &echo_task, "call-echo");
    assert!(matches!(echoed, AcceptOutcome::Rejected { .. }), "got {echoed:?}");
    let grant = store.store_mut().load_grant_for_revision(&view.work.id, 1).unwrap().unwrap();
    assert_eq!(grant.used_assignments, 1);
    assert_eq!(store.inspect(&view.work.id).unwrap().assignments.len(), 1);
}

#[test]
fn evidence_chain_has_causal_refs_and_distinct_epistemics() {
    let (_dir, mut store, view, b) = setup("SAME TASK");
    let assignment_id = match accept(&mut store, &b, "SAME TASK", "call-1") {
        AcceptOutcome::Accepted { assignment, .. } => assignment.id,
        other => panic!("{other:?}"),
    };
    let r = result(&view.work.id, 1, &assignment_id, "304.30");
    let n = notification(&view.work.id, 1, &assignment_id, &r.id);
    let (result, _) = store.store_mut().record_result_and_notification(r, n, 1).unwrap();
    let notification_id = store.store_mut()
        .notification_for_assignment(&assignment_id)
        .unwrap()
        .unwrap()
        .id;
    store.store_mut().mark_notification_sending(&notification_id, "payload").unwrap();
    store.store_mut().mark_notification_accepted(&notification_id).unwrap();
    let continuation = store.store_mut()
        .create_continuation(&notification_id, "thread_test", "turn_2", Some("turn_1"), Some("turn_1"))
        .unwrap();
    store.store_mut()
        .finish_continuation(&continuation.id, "completed", Some("304.30 314.30"))
        .unwrap();
    let view = store.inspect(&view.work.id).unwrap();
    let kinds: Vec<&str> = view.events.iter().map(|e| e.kind.as_str()).collect();
    for required in [
        "work.started",
        "grant.issued",
        "native.binding",
        "assignment.accepted",
        "attempt.presend",
        "result.recorded",
        "notification.committed",
        "continuation.started",
        "continuation.terminal",
    ] {
        assert!(kinds.contains(&required), "missing event {required}: {kinds:?}");
    }
    let committed = view
        .events
        .iter()
        .find(|e| e.kind == "notification.committed")
        .unwrap();
    let refs: serde_json::Value = serde_json::from_str(&committed.refs_json).unwrap();
    assert_eq!(refs["assignment_id"], assignment_id);
    assert_eq!(refs["result_id"], result.id);
    assert_eq!(refs["notification_id"], notification_id);
    let terminal = view
        .events
        .iter()
        .find(|e| e.kind == "continuation.terminal")
        .unwrap();
    assert_eq!(terminal.epistemic, "model_reported");
    assert!(!terminal.observed);
}

#[test]
fn future_and_foreign_database_refusals_do_not_mutate_user_catalog() {
    for future in [true,false] {
        let dir=tempfile::tempdir().unwrap(); let db=dir.path().join("control.db");
        let c=rusqlite::Connection::open(&db).unwrap();
        c.execute_batch("CREATE TABLE user_data(value TEXT); INSERT INTO user_data VALUES('preserved');").unwrap();
        if future { c.execute_batch("CREATE TABLE meta(key TEXT PRIMARY KEY,value TEXT); INSERT INTO meta VALUES('schema','999');").unwrap(); }
        drop(c); let before=std::fs::read(&db).unwrap();
        assert!(Owner::open(dir.path()).is_err());
        assert_eq!(std::fs::read(&db).unwrap(),before);
        let c=rusqlite::Connection::open_with_flags(db,rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let count:i64=c.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type='table'",[],|r|r.get(0)).unwrap();
        assert_eq!(count,if future {2}else{1});
    }
}

#[test]
fn writer_guard_survives_a_safe_rust_move_out_of_owner() {
    let dir=tempfile::tempdir().unwrap(); let mut owner=Owner::open(dir.path()).unwrap();
    let observer=Store::open_observer(dir.path()).unwrap();
    let writer=std::mem::replace(owner.store_mut(),observer);
    drop(owner); assert!(Owner::open(dir.path()).is_err());
    drop(writer); assert!(Owner::open(dir.path()).is_ok());
}

#[test]
fn observer_os_connection_cannot_be_made_a_writer() {
    let dir=tempfile::tempdir().unwrap(); let owner=Owner::open(dir.path()).unwrap();
    let observer=Store::open_observer(dir.path()).unwrap();
    observer.raw_conn().execute_batch("PRAGMA query_only=OFF;").unwrap();
    assert!(observer.raw_conn().execute("DELETE FROM meta",[]).is_err());
    drop(owner);
}

#[test]
fn result_callback_cannot_change_its_target() {
    let (_dir,mut owner,view,b)=setup("TASK");
    let assignment=match accept(&mut owner,&b,"TASK","call-1") {AcceptOutcome::Accepted{assignment,..}=>assignment,_=>panic!("not accepted")};
    let r=result(&view.work.id,1,&assignment.id,"value");
    let mut n=notification(&view.work.id,1,&assignment.id,&r.id);
    n.target_thread="foreign".into();
    assert!(owner.store_mut().record_result_and_notification(r,n,1).is_err());
    assert!(owner.store().result_for_assignment(&assignment.id).unwrap().is_none());
}

#[test]
fn primary_presend_is_recovered_and_never_reissued_for_same_revision() {
    let dir=tempfile::tempdir().unwrap(); let mut owner=Owner::open(dir.path()).unwrap();
    let view=owner.issue_work(&req("TASK")).unwrap(); let epoch=owner.epoch();
    owner.store_mut().begin_primary_intent(&view.work.id,1,epoch,"conn").unwrap();
    assert!(owner.store_mut().begin_primary_intent(&view.work.id,1,epoch,"conn").is_err());
    drop(owner); let owner=Owner::open(dir.path()).unwrap();
    let state:String=owner.store().raw_conn().query_row("SELECT state FROM primary_intent WHERE work_id=?1",rusqlite::params![view.work.id],|r|r.get(0)).unwrap();
    assert_eq!(state,"unknown_after_crash");
}

#[test]
fn malformed_revoke_input_is_not_permission_to_proceed() {
    let dir=tempfile::tempdir().unwrap(); let mut owner=Owner::open(dir.path()).unwrap();
    std::fs::create_dir(dir.path().join("revoke")).unwrap();
    std::fs::write(dir.path().join("revoke/broken.json"),b"invalid").unwrap();
    assert!(owner.apply_revoke_markers().is_err());
}
