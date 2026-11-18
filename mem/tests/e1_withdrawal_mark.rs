//! Native delivery is a separate fact from a local admit. A withdrawal mark
//! follows only a revision that was delivered to this session and thread.

use fractal_mem::{
    E1Context, E1DeliveryConfirm, E1NativeBinding, E1RuleChange, E1RuleCommand, E1RuleText,
    E1Scope, E1TurnIdentity, E1_MARK_CONTEXT_LOST, E1_WITHDRAWAL_MARK_TEXT, Memory,
};
use std::path::Path;

fn context(dir: &Path, session: &str, origin: &str, thread: &str, turn: Option<&str>) -> E1Context {
    E1Context {
        turn: E1TurnIdentity {
            session_id: session.into(),
            attempt_id: format!("attempt-{origin}"),
            origin_id: origin.into(),
            owner_epoch: 1,
            client_generation: 1,
            context_generation: 1,
        },
        owner_id: "owner-a".into(),
        cwd: dir.to_path_buf(),
        scope: E1Scope::NoProject,
        native: Some(E1NativeBinding {
            adapter: "codex".into(),
            connection_id: "conn-1".into(),
            thread_id: thread.into(),
            turn_id: turn.map(str::to_string),
        }),
    }
}

fn rule(instruction: &str, condition: &str) -> E1RuleText {
    E1RuleText {
        instruction: instruction.into(),
        condition: condition.into(),
        exceptions: vec!["Для учебного разбора оставляй шаги".into()],
    }
}

fn count(memory: &Memory, table: &str) -> i64 {
    memory
        .connection()
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get(0))
        .unwrap()
}

#[test]
fn delivered_r2_yields_one_r3_mark_for_the_same_recipient() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("store.db");
    let mut memory = Memory::open(&db).unwrap();
    let source = context(dir.path(), "session-1", "confirm-origin", "thread-1", None);
    let r1 = memory
        .e1_rule(&E1RuleCommand {
            event_id: "confirm-origin/confirm".into(),
            context: source.clone(),
            user_text: "Подтверждаю заголовок сводки.".into(),
            change: E1RuleChange::Confirm {
                rule: rule(
                    "Во внутрикомандной сводке сначала строка «Итог».",
                    "внутрикомандная сводка",
                ),
            },
        })
        .unwrap();
    let correct = context(dir.path(), "session-1", "correct-origin", "thread-1", None);
    let r2 = memory
        .e1_rule(&E1RuleCommand {
            event_id: "correct-origin/correct".into(),
            context: correct.clone(),
            user_text: "Замени заголовок на «Ближайшие решения».".into(),
            change: E1RuleChange::Correct {
                target: r1.revision.clone(),
                instruction: "Во внутрикомандной сводке сначала строка «Ближайшие решения».".into(),
            },
        })
        .unwrap();
    assert_eq!(r2.revision.revision, 2);
    let packet = memory.e1_prepare(&correct).unwrap().unwrap();
    memory.e1_admit(&correct, &packet).unwrap();
    assert!(memory.e1_withdrawal_mark(&correct, None).unwrap().is_none());
    memory.e1_late_ack("correct-origin/correct").unwrap();
    assert_eq!(count(&memory, "e1_native_deliveries"), 0);
    assert!(memory.e1_withdrawal_mark(&correct, None).unwrap().is_none());

    let mut accepted = correct.clone();
    accepted.native.as_mut().unwrap().turn_id = Some("turn-r2".into());
    let confirm = E1DeliveryConfirm {
        turn_id: "turn-r2".into(),
        packet_id: packet.packet_id.clone(),
        revisions: packet.revisions.clone(),
    };
    memory.e1_confirm_delivery(&accepted, &confirm).unwrap();
    memory.e1_confirm_delivery(&accepted, &confirm).unwrap();
    let mut other_turn = accepted.clone();
    other_turn.native.as_mut().unwrap().turn_id = Some("turn-other".into());
    let mut other_confirm = confirm.clone();
    other_confirm.turn_id = "turn-other".into();
    let conflict = memory.e1_confirm_delivery(&other_turn, &other_confirm).unwrap_err().to_string();
    assert!(conflict.contains("conflict"), "{conflict}");
    assert_eq!(count(&memory, "e1_native_deliveries"), 1);

    let withdraw = context(dir.path(), "session-1", "withdraw-origin", "thread-1", None);
    let r3 = memory
        .e1_rule(&E1RuleCommand {
            event_id: "withdraw-origin/withdraw".into(),
            context: withdraw.clone(),
            user_text: "Отзываю требование к заголовку.".into(),
            change: E1RuleChange::Withdraw { target: r2.revision.clone() },
        })
        .unwrap();
    assert_eq!(r3.revision.revision, 3);
    assert_eq!(r3.status, "withdrawn");
    assert_eq!(memory.e1_revision(&r1.revision.memory_id, 1).unwrap().status, "superseded");
    assert!(memory.e1_prepare(&withdraw).unwrap().is_none());

    let mut next = context(dir.path(), "session-1", "next-origin", "thread-1", Some("turn-next"));
    let mark = memory.e1_withdrawal_mark(&next, None).unwrap().unwrap();
    assert_eq!(mark.event_id, "withdraw-origin/withdraw");
    assert_eq!(mark.retired, r2.revision);
    assert_eq!(mark.withdrawn, r3.revision);
    assert_eq!(mark.condition, "внутрикомандная сводка");
    assert_eq!(mark.text, E1_WITHDRAWAL_MARK_TEXT);
    assert!(!mark.text.contains("«Ближайшие решения»"));

    memory.e1_stage_mark(&next, &mark).unwrap();
    memory.e1_confirm_mark(&next, &mark).unwrap();
    memory.e1_confirm_mark(&next, &mark).unwrap();
    assert!(memory.e1_withdrawal_mark(&next, None).unwrap().is_none());
    let again = memory.e1_withdrawal_mark(&next, Some(E1_MARK_CONTEXT_LOST)).unwrap().unwrap();
    assert_eq!(again, mark);
    for denied in ["launch", "empty-search", "gui-instance", "topic-match"] {
        let err = memory.e1_withdrawal_mark(&next, Some(denied)).unwrap_err().to_string();
        assert!(err.contains("does not repeat") || err.contains("not an observed loss"), "{denied}: {err}");
    }

    let fresh = context(dir.path(), "session-2", "fresh-origin", "thread-2", Some("turn-fresh"));
    assert!(memory.e1_withdrawal_mark(&fresh, None).unwrap().is_none());
    assert!(memory.e1_withdrawal_mark(&fresh, Some(E1_MARK_CONTEXT_LOST)).unwrap().is_none());

    drop(memory);
    let mut reopened = Memory::open(&db).unwrap();
    assert!(reopened.e1_withdrawal_mark(&next, None).unwrap().is_none());
    assert_eq!(
        reopened.e1_withdrawal_mark(&next, Some(E1_MARK_CONTEXT_LOST)).unwrap().unwrap(),
        mark
    );
    assert_eq!(count(&reopened, "e1_native_deliveries"), 1);

    let other = context(dir.path(), "session-1", "other-origin", "thread-1", None);
    let kept = reopened
        .e1_rule(&E1RuleCommand {
            event_id: "other-origin/confirm".into(),
            context: other.clone(),
            user_text: "Подтверждаю отдельное правило.".into(),
            change: E1RuleChange::Confirm {
                rule: rule("В письме сохраняй обращение.", "письмо клиенту"),
            },
        })
        .unwrap();
    let kept_packet = reopened.e1_prepare(&other).unwrap().unwrap();
    assert!(kept_packet.text.contains("обращение"));
    assert!(!kept_packet.revisions.iter().any(|item| item.memory_id == r1.revision.memory_id));
    assert_eq!(kept.revision.revision, 1);
    next.turn.attempt_id = "attempt-after-reopen".into();
    assert!(reopened.e1_withdrawal_mark(&next, None).unwrap().is_none());
}

#[test]
fn undelivered_r2_and_a_delivered_r1_do_not_invent_the_mark() {
    let dir = tempfile::tempdir().unwrap();
    let mut memory = Memory::open(dir.path().join("store.db")).unwrap();
    let source = context(dir.path(), "session-1", "confirm-origin", "thread-1", None);
    let r1 = memory
        .e1_rule(&E1RuleCommand {
            event_id: "confirm-origin/confirm".into(),
            context: source.clone(),
            user_text: "Подтверждаю заголовок сводки.".into(),
            change: E1RuleChange::Confirm {
                rule: rule("Сначала строка «Итог».", "внутрикомандная сводка"),
            },
        })
        .unwrap();
    let packet = memory.e1_prepare(&source).unwrap().unwrap();
    memory.e1_admit(&source, &packet).unwrap();
    let mut accepted = source.clone();
    accepted.native.as_mut().unwrap().turn_id = Some("turn-r1".into());
    memory
        .e1_confirm_delivery(
            &accepted,
            &E1DeliveryConfirm {
                turn_id: "turn-r1".into(),
                packet_id: packet.packet_id,
                revisions: packet.revisions,
            },
        )
        .unwrap();
    let correct = context(dir.path(), "session-1", "correct-origin", "thread-1", None);
    let r2 = memory
        .e1_rule(&E1RuleCommand {
            event_id: "correct-origin/correct".into(),
            context: correct.clone(),
            user_text: "Меняю заголовок.".into(),
            change: E1RuleChange::Correct {
                target: r1.revision.clone(),
                instruction: "Сначала строка «Ближайшие решения».".into(),
            },
        })
        .unwrap();
    let r2_packet = memory.e1_prepare(&correct).unwrap().unwrap();
    memory.e1_admit(&correct, &r2_packet).unwrap();
    memory
        .e1_rule(&E1RuleCommand {
            event_id: "withdraw-origin/withdraw".into(),
            context: context(dir.path(), "session-1", "withdraw-origin", "thread-1", None),
            user_text: "Отзываю требование.".into(),
            change: E1RuleChange::Withdraw { target: r2.revision },
        })
        .unwrap();
    let next = context(dir.path(), "session-1", "next-origin", "thread-1", Some("turn-next"));
    assert!(memory.e1_withdrawal_mark(&next, None).unwrap().is_none());
    assert_eq!(memory.e1_revision(&r1.revision.memory_id, 1).unwrap().status, "superseded");
}

#[test]
fn staged_mark_survives_restart_and_a_second_attempt_conflicts() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("store.db");
    let mut memory = Memory::open(&db).unwrap();
    let source = context(dir.path(), "session-1", "confirm-origin", "thread-1", None);
    let receipt = memory
        .e1_rule(&E1RuleCommand {
            event_id: "confirm-origin/confirm".into(),
            context: source.clone(),
            user_text: "Подтверждаю заголовок сводки.".into(),
            change: E1RuleChange::Confirm {
                rule: rule("Сначала строка «Итог».", "внутрикомандная сводка"),
            },
        })
        .unwrap();
    let packet = memory.e1_prepare(&source).unwrap().unwrap();
    memory.e1_admit(&source, &packet).unwrap();
    let mut accepted = source.clone();
    accepted.native.as_mut().unwrap().turn_id = Some("turn-r1".into());
    memory
        .e1_confirm_delivery(
            &accepted,
            &E1DeliveryConfirm {
                turn_id: "turn-r1".into(),
                packet_id: packet.packet_id,
                revisions: packet.revisions,
            },
        )
        .unwrap();
    memory
        .e1_rule(&E1RuleCommand {
            event_id: "withdraw-origin/withdraw".into(),
            context: context(dir.path(), "session-1", "withdraw-origin", "thread-1", None),
            user_text: "Отзываю требование.".into(),
            change: E1RuleChange::Withdraw { target: receipt.revision },
        })
        .unwrap();
    let next = context(dir.path(), "session-1", "next-origin", "thread-1", Some("turn-next"));
    let mark = memory.e1_withdrawal_mark(&next, None).unwrap().unwrap();
    memory.e1_stage_mark(&next, &mark).unwrap();
    memory.e1_stage_mark(&next, &mark).unwrap();
    let mut other = next.clone();
    other.turn.attempt_id = "attempt-other".into();
    let race = memory.e1_stage_mark(&other, &mark).unwrap_err().to_string();
    assert!(race.contains("conflict"), "{race}");
    assert!(memory.e1_withdrawal_mark(&next, None).unwrap().is_none());
    assert!(memory.e1_withdrawal_mark(&next, Some(E1_MARK_CONTEXT_LOST)).unwrap().is_none());
    let stage_id = memory.e1_mark_stage_id(&next, &mark.event_id).unwrap();
    assert_eq!(memory.e1_submission_state(&stage_id).unwrap(), "possibly-submitted");
    let wrong = memory.e1_release_unwritten_mark(&other, &mark).unwrap_err().to_string();
    assert!(wrong.contains("conflict") || wrong.contains("not an unwritten"), "{wrong}");
    assert_eq!(memory.e1_submission_state(&stage_id).unwrap(), "possibly-submitted");

    drop(memory);
    let mut reopened = Memory::open(&db).unwrap();
    assert_eq!(reopened.e1_submission_state(&stage_id).unwrap(), "possibly-submitted");
    assert!(reopened.e1_withdrawal_mark(&next, None).unwrap().is_none());
    reopened.e1_release_unwritten_mark(&next, &mark).unwrap();
    let again = reopened.e1_withdrawal_mark(&next, None).unwrap().unwrap();
    assert_eq!(again, mark);
    reopened.e1_stage_mark(&next, &again).unwrap();
    reopened.e1_confirm_mark(&next, &again).unwrap();
    reopened.e1_confirm_mark(&next, &again).unwrap();
    let mut moved = next.clone();
    moved.native.as_mut().unwrap().turn_id = Some("turn-other".into());
    let turn_conflict = reopened.e1_confirm_mark(&moved, &again).unwrap_err().to_string();
    assert!(turn_conflict.contains("conflict"), "{turn_conflict}");
    let held = reopened.e1_release_unwritten_mark(&next, &again).unwrap_err().to_string();
    assert!(held.contains("written"), "{held}");
    assert!(reopened.e1_withdrawal_mark(&next, None).unwrap().is_none());
    assert_eq!(reopened.e1_submission_state(&stage_id).unwrap(), fractal_mem::E1_NATIVE_ACCEPTED);
}

#[test]
fn second_withdrawal_in_the_same_history_stages_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut memory = Memory::open(dir.path().join("store.db")).unwrap();
    let first = context(dir.path(), "session-1", "first-origin", "thread-1", None);
    let left = memory
        .e1_rule(&E1RuleCommand {
            event_id: "first-origin/confirm".into(),
            context: first.clone(),
            user_text: "Подтверждаю заголовок сводки.".into(),
            change: E1RuleChange::Confirm {
                rule: rule("Сначала строка «Итог».", "внутрикомандная сводка"),
            },
        })
        .unwrap();
    let second = context(dir.path(), "session-1", "second-origin", "thread-1", None);
    let right = memory
        .e1_rule(&E1RuleCommand {
            event_id: "second-origin/confirm".into(),
            context: second.clone(),
            user_text: "Подтверждаю тон письма.".into(),
            change: E1RuleChange::Confirm {
                rule: rule("В письме сохраняй обращение.", "письмо клиенту"),
            },
        })
        .unwrap();
    for (ctx, turn) in [(&first, "turn-left"), (&second, "turn-right")] {
        let packet = memory.e1_prepare(ctx).unwrap().unwrap();
        memory.e1_admit(ctx, &packet).unwrap();
        let mut accepted = ctx.clone();
        accepted.native.as_mut().unwrap().turn_id = Some(turn.into());
        memory
            .e1_confirm_delivery(
                &accepted,
                &E1DeliveryConfirm {
                    turn_id: turn.into(),
                    packet_id: packet.packet_id,
                    revisions: packet.revisions,
                },
            )
            .unwrap();
    }
    let left_withdraw = memory
        .e1_rule(&E1RuleCommand {
            event_id: "left-origin/withdraw".into(),
            context: context(dir.path(), "session-1", "left-origin", "thread-1", None),
            user_text: "Отзываю заголовок сводки.".into(),
            change: E1RuleChange::Withdraw { target: left.revision },
        })
        .unwrap();
    let next = context(dir.path(), "session-1", "next-origin", "thread-1", Some("turn-left-mark"));
    let first_mark = memory.e1_withdrawal_mark(&next, None).unwrap().unwrap();
    assert_eq!(first_mark.event_id, left_withdraw.event_id);
    memory.e1_stage_mark(&next, &first_mark).unwrap();
    memory.e1_confirm_mark(&next, &first_mark).unwrap();
    assert!(memory.e1_withdrawal_mark(&next, None).unwrap().is_none());

    let right_withdraw = memory
        .e1_rule(&E1RuleCommand {
            event_id: "right-origin/withdraw".into(),
            context: context(dir.path(), "session-1", "right-origin", "thread-1", None),
            user_text: "Отзываю тон письма.".into(),
            change: E1RuleChange::Withdraw { target: right.revision.clone() },
        })
        .unwrap();
    let mut later = next.clone();
    later.turn.attempt_id = "attempt-right-mark".into();
    later.turn.origin_id = "right-mark-origin".into();
    later.native.as_mut().unwrap().turn_id = Some("turn-right-mark".into());
    let second_mark = memory.e1_withdrawal_mark(&later, None).unwrap().unwrap();
    assert_eq!(second_mark.event_id, right_withdraw.event_id);
    assert_eq!(second_mark.retired, right.revision);
    assert_ne!(second_mark.retired, first_mark.retired);
    memory.e1_stage_mark(&later, &second_mark).unwrap();
    memory.e1_stage_mark(&later, &second_mark).unwrap();
    memory.e1_confirm_mark(&later, &second_mark).unwrap();
    memory.e1_confirm_mark(&later, &second_mark).unwrap();
    assert!(memory.e1_withdrawal_mark(&later, None).unwrap().is_none());
    assert_eq!(count(&memory, "e1_mark_deliveries"), 2);
}
