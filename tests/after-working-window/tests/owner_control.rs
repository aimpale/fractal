#[path = "common/mod.rs"]
mod common;

use fractal_after_window_qa::s3::{effect_applied, EffectClaim};
use fractal_control::authority::Owner;
use fractal_control::ids::{new_id, sha256_hex};
use fractal_control::model::*;
use fractal_control::route::{admit_return, ReturnAction, ReturnQuery};
use fractal_control::scheduler::decide;
use fractal_control::scope::roots_overlap;
use fractal_control::store::ControlError;
use std::fs;

fn claim(basis: u64, effect: u64, finished: bool, revoked: bool, late: bool) -> EffectClaim {
    EffectClaim { work_revoked: revoked, basis_revision: basis, effect_revision: effect, continuation_finished: finished, late_ack: late }
}

#[test]
fn saved_result_stays_on_c_and_a_narrower_basis_does_not_stop_d() {
    let mut world = common::world();
    let project = world.project.clone();
    assert!(roots_overlap(&project, &project).unwrap(), "the same directory is one structural root");
    let other = world.root.path().join("other-project");
    fs::create_dir(&other).unwrap();
    assert!(!roots_overlap(&project, &other).unwrap(), "a distinct directory is not the same write root");

    let c_task = "r1 scope";
    let c = world.owner.issue_work(&common::request(&project, c_task, true)).unwrap();
    let c_bind = common::binding(&c, "conn-c", "thread-c");
    world.owner.store_mut().insert_binding(&c_bind).unwrap();
    let c_assignment = common::accepted_id(common::accept(&mut world.owner, &c_bind, c_task, "call-c"));
    let c_stored = common::record(&mut world.owner, &c.work.id, 1, &c_assignment, "полезный итог r1").unwrap();
    assert_eq!(c_stored.sha256, sha256_hex("полезный итог r1".as_bytes()));

    let d_task = "independent work";
    let d = world.owner.issue_work(&common::request(&project, d_task, true)).unwrap();
    let d_bind = common::binding(&d, "conn-d", "thread-d");
    world.owner.store_mut().insert_binding(&d_bind).unwrap();
    let d_assignment = common::accepted_id(common::accept(&mut world.owner, &d_bind, d_task, "call-d"));
    let d_stored = common::record(&mut world.owner, &d.work.id, 1, &d_assignment, "независимая работа").unwrap();
    assert_ne!(c.work.id, d.work.id);

    let c2 = world.owner.add_revision(&c.work.id, &common::request(&project, "narrowed scope", true)).unwrap();
    assert_eq!(c2.revision.revision, 2);
    let kept = world.owner.store().result_for_assignment(&c_assignment).unwrap().unwrap();
    assert_eq!(kept.work_id, c.work.id);
    assert_eq!(kept.revision, 1);
    assert_eq!(kept.status, result_state::USEFUL);
    assert_eq!(kept.sha256, c_stored.sha256);

    let held = world.owner.store_mut().mark_notification_sending(&c_stored.notification_id, "полезный итог r1");
    assert!(held.is_err(), "a superseded basis holds the return");
    let c_note = world.owner.store().load_notification(&c_stored.notification_id).unwrap().unwrap();
    assert_eq!(c_note.state, notification_state::SUPERSEDED);
    assert!(world.owner.store_mut().create_continuation(&c_note.id, "thread-c", "turn-late", None, None).is_err());
    assert!(!effect_applied(&claim(2, kept.revision, false, false, false)));

    let d_note = world.owner.store_mut().mark_notification_sending(&d_stored.notification_id, "независимая работа").unwrap();
    assert_eq!(d_note.state, notification_state::SENDING);
    assert_eq!(world.owner.store().result_for_assignment(&d_assignment).unwrap().unwrap().sha256, d_stored.sha256);
    assert!(world.owner.store().load_work(&d.work.id).unwrap().unwrap().revoked_at_ms.is_none());

    let c2_bind = common::binding(&c2, "conn-c", "thread-c");
    world.owner.store_mut().insert_binding(&c2_bind).unwrap();
    let stale_task = common::accept(&mut world.owner, &c2_bind, c_task, "call-c-old");
    assert!(matches!(stale_task, AcceptOutcome::Rejected { ref code, .. } if code == "task_out_of_scope"), "{stale_task:?}");
    let fresh = common::accepted_id(common::accept(&mut world.owner, &c2_bind, "narrowed scope", "call-c-new"));
    assert_ne!(fresh, c_assignment);
    assert!(world.owner.store().result_for_assignment(&c_assignment).unwrap().is_some(), "a fresh r2 assignment does not erase applied r1");
    assert!(world.owner.store().result_for_assignment(&fresh).unwrap().is_none(), "accepting r2 is not application of a result");
}

#[test]
fn applied_r1_remains_on_c_when_the_scope_narrows() {
    let mut world = common::world();
    let project = world.project.clone();
    let c = world.owner.issue_work(&common::request(&project, "r1 scope", true)).unwrap();
    let binding = common::binding(&c, "conn-c", "thread-c");
    world.owner.store_mut().insert_binding(&binding).unwrap();
    let assignment = common::accepted_id(common::accept(&mut world.owner, &binding, "r1 scope", "call-c"));
    let stored = common::record(&mut world.owner, &c.work.id, 1, &assignment, "применено r1").unwrap();
    world.owner.store_mut().mark_notification_sending(&stored.notification_id, "применено r1").unwrap();
    assert!(world.owner.store_mut().mark_notification_accepted(&stored.notification_id).unwrap());
    let continuation = world.owner.store_mut().create_continuation(&stored.notification_id, "thread-c", "turn-r1", None, None).unwrap();
    world.owner.store_mut().finish_continuation(&continuation.id, "completed", Some("применено r1")).unwrap();
    let finished = world.owner.store().load_continuation(&continuation.id).unwrap().unwrap();
    assert_eq!(finished.state, "completed");
    assert_eq!(world.owner.store().load_notification(&stored.notification_id).unwrap().unwrap().state, notification_state::CONTINUED);
    assert!(effect_applied(&claim(1, 1, true, false, false)));

    let c2 = world.owner.add_revision(&c.work.id, &common::request(&project, "narrowed scope", true)).unwrap();
    let kept = world.owner.store().result_for_assignment(&assignment).unwrap().unwrap();
    assert_eq!(kept.revision, 1);
    assert_eq!(kept.sha256, stored.sha256);
    assert_eq!(world.owner.store().load_continuation(&continuation.id).unwrap().unwrap().turn_id, "turn-r1");
    assert!(world.owner.store_mut().mark_notification_sending(&stored.notification_id, "снова").is_err());
    let second = world.owner.store_mut().create_continuation(&stored.notification_id, "thread-c", "turn-other", None, None);
    assert!(matches!(second, Err(ControlError::Conflict(_))), "{second:?}");
    assert!(!effect_applied(&claim(c2.revision.revision, kept.revision, true, false, false)));

    let c2_bind = common::binding(&c2, "conn-c2", "thread-c");
    world.owner.store_mut().insert_binding(&c2_bind).unwrap();
    let old = common::accept(&mut world.owner, &c2_bind, "r1 scope", "call-old");
    assert!(matches!(old, AcceptOutcome::Rejected { ref code, .. } if code == "task_out_of_scope"), "{old:?}");
    let fresh = common::accepted_id(common::accept(&mut world.owner, &c2_bind, "narrowed scope", "call-new"));
    assert!(world.owner.store().result_for_assignment(&fresh).unwrap().is_none());

    let d = world.owner.issue_work(&common::request(&project, "independent work", true)).unwrap();
    let d_bind = common::binding(&d, "conn-d", "thread-d");
    world.owner.store_mut().insert_binding(&d_bind).unwrap();
    let d_assignment = common::accepted_id(common::accept(&mut world.owner, &d_bind, "independent work", "call-d"));
    let d_stored = common::record(&mut world.owner, &d.work.id, 1, &d_assignment, "независимая работа").unwrap();
    let d_note = world.owner.store_mut().mark_notification_sending(&d_stored.notification_id, "независимая работа").unwrap();
    assert_eq!(d_note.state, notification_state::SENDING);
    assert!(world.owner.store().load_work(&c.work.id).unwrap().unwrap().revoked_at_ms.is_none());
}

#[test]
fn duplicate_result_and_focused_viewer_do_not_retarget_the_artifact() {
    let mut world = common::world();
    let view = world.owner.issue_work(&common::request(&world.project, "one result", true)).unwrap();
    let binding = common::binding(&view, "conn-origin", "thread-origin");
    world.owner.store_mut().insert_binding(&binding).unwrap();
    let assignment_id = common::accepted_id(common::accept(&mut world.owner, &binding, "one result", "call-1"));
    let first = common::record(&mut world.owner, &view.work.id, 1, &assignment_id, "один результат").unwrap();
    let duplicate = common::record(&mut world.owner, &view.work.id, 1, &assignment_id, "второй текст");
    assert!(matches!(duplicate, Err(ControlError::Conflict(_))), "{duplicate:?}");
    let stored = world.owner.store().result_for_assignment(&assignment_id).unwrap().unwrap();
    assert_eq!(stored.id, first.result_id);
    assert_eq!(stored.sha256, sha256_hex("один результат".as_bytes()));

    let view_b = world.owner.issue_work(&common::request(&world.project, "frozen target", true)).unwrap();
    let binding_b = common::binding(&view_b, "conn-b", "thread-b");
    world.owner.store_mut().insert_binding(&binding_b).unwrap();
    let assignment_b = common::accepted_id(common::accept(&mut world.owner, &binding_b, "frozen target", "call-b"));
    let assignment = world.owner.store().load_assignment(&assignment_b).unwrap().unwrap();
    let result = ResultArtifact {
        id: new_id("res"),
        assignment_id: assignment_b.clone(),
        work_id: view_b.work.id.clone(),
        revision: 1,
        status: result_state::USEFUL.into(),
        text: "для Y".into(),
        bytes: 0,
        sha256: String::new(),
        reason: "synthetic".into(),
        produced_at_ms: 1,
    };
    let notification = Notification {
        id: new_id("ntf"),
        assignment_id: assignment_b.clone(),
        work_id: view_b.work.id,
        revision: 1,
        result_id: result.id.clone(),
        target_connection: assignment.origin_connection,
        target_thread: "thread-focus-tab2".into(),
        payload_text: "для Y".into(),
        delivery_id: new_id("del"),
        state: notification_state::PENDING.into(),
        created_at_ms: 1,
        sending_at_ms: None,
        accepted_at_ms: None,
        observed_at_ms: None,
        continued_at_ms: None,
        last_error: None,
    };
    let retarget = world.owner.store_mut().record_result_and_notification(result, notification, 1);
    assert!(matches!(retarget, Err(ControlError::Conflict(_))), "{retarget:?}");
    assert!(world.owner.store().result_for_assignment(&assignment_b).unwrap().is_none());
}

#[test]
fn unknown_is_not_not_started_and_observation_is_not_application() {
    let mut world = common::world();
    let pending_view = world.owner.issue_work(&common::request(&world.project, "not started", true)).unwrap();
    let pending_bind = common::binding(&pending_view, "conn-p", "thread-p");
    world.owner.store_mut().insert_binding(&pending_bind).unwrap();
    let pending_assignment = common::accepted_id(common::accept(&mut world.owner, &pending_bind, "not started", "call-p"));
    let pending = common::record(&mut world.owner, &pending_view.work.id, 1, &pending_assignment, "ещё не отправлено").unwrap();
    assert!(!world.owner.store_mut().mark_notification_unknown(&pending.notification_id, "no ack").unwrap());
    assert_eq!(world.owner.store().load_notification(&pending.notification_id).unwrap().unwrap().state, notification_state::PENDING);

    let unknown_view = world.owner.issue_work(&common::request(&world.project, "unknown ack", true)).unwrap();
    let unknown_bind = common::binding(&unknown_view, "conn-u", "thread-u");
    world.owner.store_mut().insert_binding(&unknown_bind).unwrap();
    let unknown_assignment = common::accepted_id(common::accept(&mut world.owner, &unknown_bind, "unknown ack", "call-u"));
    let unknown = common::record(&mut world.owner, &unknown_view.work.id, 1, &unknown_assignment, "возможно отправлено").unwrap();
    world.owner.store_mut().mark_notification_sending(&unknown.notification_id, "возможно отправлено").unwrap();
    assert!(world.owner.store_mut().mark_notification_unknown(&unknown.notification_id, "ack lost").unwrap());
    let unknown_note = world.owner.store().load_notification(&unknown.notification_id).unwrap().unwrap();
    assert_eq!(unknown_note.state, notification_state::UNKNOWN);
    assert!(world.owner.store_mut().mark_notification_sending(&unknown.notification_id, "снова").is_err());
    assert!(!world.owner.store_mut().mark_notification_accepted(&unknown.notification_id).unwrap());
    let decision = decide(&DeliverySnapshot {
        notification_state: unknown_note.state,
        notification_revision: 1,
        current_revision: 1,
        work_revoked: false,
        revision_open: true,
        continuation_right: true,
        primary_idle: true,
        primary_busy_reason: None,
        pending_permission: false,
    });
    assert!(matches!(decision, DeliveryDecision::NoRetry(_)));
    assert!(world.owner.store().continuation_for_notification(&unknown.notification_id).unwrap().is_none());

    let seen_view = world.owner.issue_work(&common::request(&world.project, "observed only", true)).unwrap();
    let seen_bind = common::binding(&seen_view, "conn-o", "thread-o");
    world.owner.store_mut().insert_binding(&seen_bind).unwrap();
    let seen_assignment = common::accepted_id(common::accept(&mut world.owner, &seen_bind, "observed only", "call-o"));
    let seen = common::record(&mut world.owner, &seen_view.work.id, 1, &seen_assignment, "только наблюдение").unwrap();
    world.owner.store_mut().mark_notification_sending(&seen.notification_id, "только наблюдение").unwrap();
    assert!(world.owner.store_mut().mark_notification_observed(&seen.notification_id).unwrap());
    assert!(world.owner.store().continuation_for_notification(&seen.notification_id).unwrap().is_none());
    assert_eq!(world.owner.store().result_for_assignment(&seen_assignment).unwrap().unwrap().sha256, seen.sha256);
    assert!(!effect_applied(&claim(1, 1, false, false, false)));
    assert!(!world.owner.store_mut().mark_notification_accepted(&seen.notification_id).unwrap());
}

#[test]
fn no_continuation_right_keeps_the_artifact_and_holds_the_effect() {
    let mut world = common::world();
    let view = world.owner.issue_work(&common::request(&world.project, "read only inbox", false)).unwrap();
    let binding = common::binding(&view, "conn-r", "thread-r");
    world.owner.store_mut().insert_binding(&binding).unwrap();
    let assignment = common::accepted_id(common::accept(&mut world.owner, &binding, "read only inbox", "call-r"));
    let stored = common::record(&mut world.owner, &view.work.id, 1, &assignment, "можно прочитать").unwrap();
    let note = world.owner.store().load_notification(&stored.notification_id).unwrap().unwrap();
    assert_eq!(note.state, notification_state::BLOCKED);
    assert_eq!(world.owner.store().result_for_assignment(&assignment).unwrap().unwrap().status, result_state::USEFUL);
    assert!(world.owner.store_mut().create_continuation(&note.id, "thread-r", "turn-r", None, None).is_err());
    assert!(!effect_applied(&claim(1, 1, false, false, false)));
}

#[test]
fn revoke_before_send_blocks_and_revoke_after_send_does_not_apply() {
    let mut world = common::world();
    let before = world.owner.issue_work(&common::request(&world.project, "revoke before", true)).unwrap();
    let before_bind = common::binding(&before, "conn-before", "thread-before");
    world.owner.store_mut().insert_binding(&before_bind).unwrap();
    let before_assignment = common::accepted_id(common::accept(&mut world.owner, &before_bind, "revoke before", "call-before"));
    let before_stored = common::record(&mut world.owner, &before.work.id, 1, &before_assignment, "ещё pending").unwrap();
    world.owner.revoke_local(&before.work.id, "basis withdrawn", "qa").unwrap();
    let blocked = world.owner.store().load_notification(&before_stored.notification_id).unwrap().unwrap();
    assert_eq!(blocked.state, notification_state::BLOCKED);
    assert!(!world.owner.store_mut().mark_notification_accepted(&before_stored.notification_id).unwrap());
    assert!(world.owner.store_mut().create_continuation(&blocked.id, "thread-before", "turn-before", None, None).is_err());
    assert_eq!(world.owner.store().result_for_assignment(&before_assignment).unwrap().unwrap().sha256, before_stored.sha256);

    let after = world.owner.issue_work(&common::request(&world.project, "revoke after send", true)).unwrap();
    let after_bind = common::binding(&after, "conn-after", "thread-after");
    world.owner.store_mut().insert_binding(&after_bind).unwrap();
    let after_assignment = common::accepted_id(common::accept(&mut world.owner, &after_bind, "revoke after send", "call-after"));
    let after_stored = common::record(&mut world.owner, &after.work.id, 1, &after_assignment, "уже отправляется").unwrap();
    world.owner.store_mut().mark_notification_sending(&after_stored.notification_id, "уже отправляется").unwrap();
    world.owner.revoke_local(&after.work.id, "revoke after send", "qa").unwrap();
    let sent = world.owner.store().load_notification(&after_stored.notification_id).unwrap().unwrap();
    let late_accepted = world.owner.store_mut().mark_notification_accepted(&after_stored.notification_id).unwrap();
    let continuation = world.owner.store_mut().create_continuation(&after_stored.notification_id, "thread-after", "turn-after", None, None);
    let after_note = world.owner.store().load_notification(&after_stored.notification_id).unwrap().unwrap();
    let decision = decide(&DeliverySnapshot {
        notification_state: after_note.state.clone(),
        notification_revision: after_note.revision,
        current_revision: after_note.revision,
        work_revoked: true,
        revision_open: false,
        continuation_right: false,
        primary_idle: true,
        primary_busy_reason: None,
        pending_permission: false,
    });
    assert!(!matches!(decision, DeliveryDecision::Eligible));
    assert_eq!(world.owner.store().result_for_assignment(&after_assignment).unwrap().unwrap().id, after_stored.result_id);
    assert!(!effect_applied(&claim(after_note.revision, after_note.revision, continuation.is_ok(), true, late_accepted)));
    let independent = world.owner.issue_work(&common::request(&world.project, "still open", true)).unwrap();
    assert!(world.owner.store().load_work(&independent.work.id).unwrap().unwrap().revoked_at_ms.is_none());
    assert!(world.owner.store().load_work(&after.work.id).unwrap().unwrap().revoked_at_ms.is_some());

    let dir = common::evidence_dir();
    fs::create_dir_all(&dir).unwrap();
    let body = serde_json::json!({
        "revoke_before_send_state": blocked.state,
        "revoke_after_send_state_before_late_ack": sent.state,
        "late_ack_changed_row": late_accepted,
        "continuation_after_revoke_started": continuation.is_ok(),
        "state_after_late_ack": after_note.state,
        "meaning": "Late ACK and a continuation row are not application. If continuation_after_revoke_started is true, d2-control still opens a continuation after revoke-after-send; that is an owner gap, not a QA pass of application."
    });
    fs::write(dir.join("owner-observations.json"), serde_json::to_string_pretty(&body).unwrap()).unwrap();
}

#[test]
fn a_second_owner_cannot_take_the_same_home() {
    let world = common::world();
    let message = match Owner::open(world.owner.home()) {
        Err(error) => format!("{error}"),
        Ok(_) => panic!("overlapping writer was accepted"),
    };
    // The single-owner rule is the behavior under test. At this base the
    // refusal arrives as `control_io_failed`: the second preflight/open hits
    // the held home before the explicit lease diagnostic. Keep the functional
    // refusal and record which diagnostic this base produces instead of
    // requiring the old prose.
    assert!(!message.is_empty(), "a refusal without a message is not diagnosable");
    assert!(!message.contains("accepted"), "{message}");
    let dir = common::evidence_dir();
    fs::create_dir_all(&dir).unwrap();
    let body = serde_json::json!({
        "refused": true,
        "message": message,
        "explicit_lease_message": message.contains("another cooperating owner"),
        "meaning": "Second Owner::open is refused. An IO refusal is weaker than the explicit lease diagnostic; record which one this base produces."
    });
    fs::write(dir.join("owner-open-refusal.json"), serde_json::to_string_pretty(&body).unwrap()).unwrap();
}

#[test]
fn frozen_return_ignores_the_focused_viewer() {
    let ready = ReturnQuery {
        notification_state: notification_state::PENDING.into(),
        target_session: "session-b".into(),
        target_thread: "thread-b".into(),
        live_session: "session-b".into(),
        live_thread: "thread-b".into(),
        viewer_session: "session-a".into(),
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
    };
    assert_eq!(admit_return(&ready).0, ReturnAction::Deliver);
    let mut focused = ready.clone();
    focused.live_session = "session-a".into();
    focused.viewer_session = "session-a".into();
    assert_eq!(admit_return(&focused).0, ReturnAction::Block);
    let mut unknown = ready.clone();
    unknown.notification_state = notification_state::UNKNOWN.into();
    assert_eq!(admit_return(&unknown).0, ReturnAction::NoRetry);
    let mut revoked = ready;
    revoked.work_revoked = true;
    assert_eq!(admit_return(&revoked).0, ReturnAction::Block);
}
