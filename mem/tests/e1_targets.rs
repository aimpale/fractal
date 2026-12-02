//! Address and meaning of a withdrawal or correction follow the recipient's receipt.
//! A fresh r2 packet is not that correction. An incomplete candidate list is not a target.

use fractal_mem::{
    E1Context, E1DeliveryConfirm, E1NativeBinding, E1RuleChange, E1RuleCommand, E1RuleText,
    E1Scope, E1TurnIdentity, E1WithdrawMatch, E1_WITHDRAWAL_MARK_TEXT, Memory,
};
use std::path::Path;

fn context(dir: &Path, session: &str, origin: &str, thread: &str) -> E1Context {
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
            turn_id: None,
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

fn confirm(
    memory: &mut Memory,
    ctx: &E1Context,
    instruction: &str,
    condition: &str,
) -> fractal_mem::E1Revision {
    memory
        .e1_rule(&E1RuleCommand {
            event_id: format!("{}/confirm", ctx.turn.origin_id),
            context: ctx.clone(),
            user_text: format!("Подтверждаю {instruction}"),
            change: E1RuleChange::Confirm {
                rule: rule(instruction, condition),
            },
        })
        .unwrap()
        .revision
}

fn deliver(memory: &mut Memory, ctx: &E1Context, turn: &str) {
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

fn correct(memory: &mut Memory, ctx: &E1Context, target: fractal_mem::E1Revision, instruction: &str) -> fractal_mem::E1RuleReceipt {
    memory
        .e1_rule(&E1RuleCommand {
            event_id: format!("{}/correct", ctx.turn.origin_id),
            context: ctx.clone(),
            user_text: "только для еженедельных внутренних сводок".into(),
            change: E1RuleChange::Correct { target, instruction: instruction.into() },
        })
        .unwrap()
}

#[test]
fn old_recipient_is_corrected_from_the_exact_receipt_and_a_fresh_one_is_not() {
    let dir = tempfile::tempdir().unwrap();
    let mut memory = Memory::open(dir.path().join("store.db")).unwrap();
    let writer = context(dir.path(), "session-c", "heading-origin", "thread-c");
    let r1 = confirm(
        &mut memory,
        &writer,
        "Сначала строка «Итог».",
        "внутрикомандная сводка",
    );
    let old_c = context(dir.path(), "session-c", "deliver-c", "thread-c");
    deliver(&mut memory, &old_c, "turn-c-r1");
    let stored = memory.e1_revision(&r1.memory_id, 1).unwrap();
    assert_eq!(stored.condition, "внутрикомандная сводка");

    let corrector = context(dir.path(), "session-c", "narrow-origin", "thread-c");
    let r2 = correct(
        &mut memory,
        &corrector,
        r1.clone(),
        "Сначала строка «Ближайшие решения».",
    );
    assert_eq!(r2.revision.revision, 2);
    assert_eq!(
        memory.e1_revision(&r1.memory_id, 2).unwrap().condition,
        stored.condition,
        "a natural scope phrase does not replace the stored condition"
    );
    assert!(matches!(
        memory.e1_rule_candidates(&old_c, Some("еженедельных")).unwrap().withdraw_match,
        E1WithdrawMatch::None
    ));

    let tail_writer = context(dir.path(), "session-c", "tail-origin", "thread-c");
    let tail = confirm(
        &mut memory,
        &tail_writer,
        "В письме сохраняй обращение.",
        "письмо клиенту",
    );

    let corrections = memory.e1_addressed_corrections(&old_c, None).unwrap();
    assert_eq!(corrections.len(), 1);
    assert_eq!(corrections[0].delivered, r1);
    assert_eq!(corrections[0].current, r2.revision);
    assert_eq!(corrections[0].condition, "внутрикомандная сводка");
    assert_eq!(corrections[0].instruction, "Сначала строка «Ближайшие решения».");
    assert!(corrections[0].text.contains("редакции 1"));
    assert!(corrections[0].text.contains("«Ближайшие решения»"));
    assert!(!corrections[0].text.contains("«Итог»"));
    assert!(!corrections[0].text.contains("обращение"));
    let named = memory.e1_addressed_corrections(&old_c, Some(&r1)).unwrap();
    assert_eq!(named, corrections);

    let same = memory.e1_prepare(&old_c).unwrap().unwrap();
    assert!(same.text.contains(&corrections[0].text), "{}", same.text);
    assert!(same.text.contains("обращение"), "the independent rule stays in the memo");
    assert!(same.text.contains("письмо клиенту"));
    assert!(!same.text.contains("«Итог»"), "{}", same.text);
    assert!(same.revisions.iter().any(|item| item == &r2.revision));
    assert!(same.revisions.iter().any(|item| item == &tail));
    assert!(!same.revisions.iter().any(|item| item.revision == 1 && item.memory_id == r1.memory_id));

    let fresh = context(dir.path(), "session-d", "deliver-d", "thread-d");
    assert!(memory.e1_addressed_corrections(&fresh, None).unwrap().is_empty());
    let fresh_packet = memory.e1_prepare(&fresh).unwrap().unwrap();
    assert!(!fresh_packet.text.contains("Поправка"), "{}", fresh_packet.text);
    assert!(fresh_packet.text.contains("«Ближайшие решения»"));
    assert!(fresh_packet.text.contains("обращение"));
    let mut again = old_c.clone();
    again.turn.attempt_id = "attempt-c-corrected".into();
    let rejected = memory.e1_admit(&again, &fresh_packet).unwrap_err().to_string();
    assert!(rejected.contains("packet text"), "{rejected}");

    memory.e1_admit(&again, &same).unwrap();
    again.native.as_mut().unwrap().turn_id = Some("turn-c-r2".into());
    memory
        .e1_confirm_delivery(
            &again,
            &E1DeliveryConfirm {
                turn_id: "turn-c-r2".into(),
                packet_id: same.packet_id,
                revisions: same.revisions,
            },
        )
        .unwrap();
    assert!(memory.e1_addressed_corrections(&again, None).unwrap().is_empty());
    let after = memory.e1_prepare(&again).unwrap().unwrap();
    assert!(!after.text.contains("Поправка"), "{}", after.text);
    assert!(after.text.contains("обращение"));
    assert_eq!(memory.e1_revision(&tail.memory_id, 1).unwrap().status, "active");
    assert_eq!(memory.e1_revision(&tail.memory_id, 1).unwrap().condition, "письмо клиенту");
}

fn old_new(dir: &Path, old_thread: &str, new_thread: &str) -> fractal_mem::E1AddressedCorrection {
    let mut memory = Memory::open(dir.join("store.db")).unwrap();
    let writer = context(dir, "session-ab", "rule-origin", "thread-writer");
    let r1 = confirm(&mut memory, &writer, "Сначала строка «Итог».", "внутрикомандная сводка");
    let old = context(dir, "session-ab", "old-deliver", old_thread);
    deliver(&mut memory, &old, "turn-old");
    let corrector = context(dir, "session-ab", "correct-origin", old_thread);
    let r2 = correct(&mut memory, &corrector, r1.clone(), "Сначала строка «Ближайшие решения».");
    let new = context(dir, "session-ab", "new-deliver", new_thread);
    deliver(&mut memory, &new, "turn-new");
    assert!(memory.e1_addressed_corrections(&new, None).unwrap().is_empty());
    let due = memory.e1_addressed_corrections(&old, None).unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].delivered, r1);
    assert_eq!(due[0].current, r2.revision);
    let rendered = memory.e1_prepare(&old).unwrap().unwrap();
    assert!(rendered.text.contains(&due[0].text));
    let fresh_only = memory.e1_prepare(&new).unwrap().unwrap();
    assert!(!fresh_only.text.contains("Поправка"));
    assert_eq!(rendered.revisions, fresh_only.revisions);
    due.into_iter().next().unwrap()
}

#[test]
fn old_and_new_threads_match_in_both_directions() {
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    let a_old = old_new(left.path(), "thread-a", "thread-b");
    let b_old = old_new(right.path(), "thread-b", "thread-a");
    assert_eq!(a_old.delivered.revision, 1);
    assert_eq!(b_old.delivered.revision, 1);
    assert_eq!(a_old.text, b_old.text);
    assert_eq!(a_old.instruction, b_old.instruction);
    assert_eq!(a_old.condition, b_old.condition);
    assert_ne!(a_old.delivered.memory_id, b_old.delivered.memory_id);
}

fn accept_mark(memory: &mut Memory, ctx: &E1Context, turn: &str) -> fractal_mem::E1WithdrawalMark {
    let mut marked = ctx.clone();
    marked.native.as_mut().unwrap().turn_id = Some(turn.into());
    let mark = memory.e1_withdrawal_mark(&marked, None).unwrap().unwrap();
    memory.e1_stage_mark(&marked, &mark).unwrap();
    memory.e1_confirm_mark(&marked, &mark).unwrap();
    mark
}

fn withdraw_pair(first_tail: bool) -> (String, String) {
    let dir = tempfile::tempdir().unwrap();
    let mut memory = Memory::open(dir.path().join("store.db")).unwrap();
    let heading_writer = context(dir.path(), "session-1", "heading-origin", "thread-a");
    let heading = confirm(
        &mut memory,
        &heading_writer,
        "Сначала строка «Итог».",
        "внутрикомандная сводка",
    );
    let tail_writer = context(dir.path(), "session-1", "tail-origin", "thread-a");
    let tail = confirm(
        &mut memory,
        &tail_writer,
        "В конце письма оставь подпись.",
        "письмо клиенту",
    );
    let thread_a = context(dir.path(), "session-1", "deliver-a", "thread-a");
    let thread_b = context(dir.path(), "session-1", "deliver-b", "thread-b");
    deliver(&mut memory, &thread_a, "turn-a");
    deliver(&mut memory, &thread_b, "turn-b");

    let (first, second, first_condition) = if first_tail {
        (tail.clone(), heading.clone(), "письмо клиенту")
    } else {
        (heading.clone(), tail.clone(), "внутрикомандная сводка")
    };
    memory
        .e1_rule(&E1RuleCommand {
            event_id: "withdraw-first/withdraw".into(),
            context: context(dir.path(), "session-1", "withdraw-first", "thread-a"),
            user_text: "Отзываю первое требование.".into(),
            change: E1RuleChange::Withdraw { target: first.clone() },
        })
        .unwrap();
    let mark_a = memory
        .e1_withdrawal_mark(&context(dir.path(), "session-1", "mark-a", "thread-a"), None)
        .unwrap()
        .unwrap();
    let mark_b = memory
        .e1_withdrawal_mark(&context(dir.path(), "session-1", "mark-b", "thread-b"), None)
        .unwrap()
        .unwrap();
    assert_eq!(mark_a, mark_b);
    assert_eq!(mark_a.retired, first);
    assert_eq!(mark_a.condition, first_condition);
    if first_tail {
        assert_ne!(mark_a.text, E1_WITHDRAWAL_MARK_TEXT);
        assert!(mark_a.text.contains("письмо клиенту"));
        assert!(mark_a.text.contains("редакция 1"));
        assert!(!mark_a.text.contains("заголовку"));
    } else {
        assert_eq!(mark_a.text, E1_WITHDRAWAL_MARK_TEXT);
        assert!(!mark_a.text.contains("«Итог»"));
    }
    let kept = memory.e1_prepare(&thread_a).unwrap().unwrap();
    assert!(kept.revisions.iter().any(|item| item == &second));
    assert!(!kept.revisions.iter().any(|item| item.memory_id == first.memory_id));
    assert_eq!(memory.e1_revision(&second.memory_id, 1).unwrap().status, "active");

    accept_mark(&mut memory, &context(dir.path(), "session-1", "mark-a", "thread-a"), "turn-mark-a");
    accept_mark(&mut memory, &context(dir.path(), "session-1", "mark-b", "thread-b"), "turn-mark-b");
    memory
        .e1_rule(&E1RuleCommand {
            event_id: "withdraw-second/withdraw".into(),
            context: context(dir.path(), "session-1", "withdraw-second", "thread-a"),
            user_text: "Отзываю второе требование.".into(),
            change: E1RuleChange::Withdraw { target: second.clone() },
        })
        .unwrap();
    let again_a = memory
        .e1_withdrawal_mark(&context(dir.path(), "session-1", "again-a", "thread-a"), None)
        .unwrap()
        .unwrap();
    let again_b = memory
        .e1_withdrawal_mark(&context(dir.path(), "session-1", "again-b", "thread-b"), None)
        .unwrap()
        .unwrap();
    assert_eq!(again_a, again_b);
    assert_eq!(again_a.retired, second);
    assert_ne!(again_a.retired, mark_a.retired);
    if first_tail {
        assert_eq!(again_a.text, E1_WITHDRAWAL_MARK_TEXT);
    } else {
        assert_ne!(again_a.text, E1_WITHDRAWAL_MARK_TEXT);
        assert!(again_a.text.contains("письмо клиенту"));
    }
    assert!(memory.e1_prepare(&thread_a).unwrap().is_none());
    (mark_a.text, again_a.text)
}

#[test]
fn withdraw_tail_then_heading_matches_the_reverse() {
    let tail_first = withdraw_pair(true);
    let heading_first = withdraw_pair(false);
    assert_eq!(tail_first.0, heading_first.1);
    assert_eq!(tail_first.1, heading_first.0);
}

#[test]
fn incomplete_candidate_does_not_select_the_remaining_rule() {
    let dir = tempfile::tempdir().unwrap();
    let mut memory = Memory::open(dir.path().join("store.db")).unwrap();
    let small = context(dir.path(), "session-1", "small-origin", "thread-1");
    confirm(&mut memory, &small, "Короткая уникальная инструкция.", "короткое условие");
    let huge = context(dir.path(), "session-1", "huge-origin", "thread-1");
    memory
        .e1_rule(&E1RuleCommand {
            event_id: "huge-origin/confirm".into(),
            context: huge,
            user_text: "Подтверждаю длинное правило.".into(),
            change: E1RuleChange::Confirm {
                rule: E1RuleText {
                    instruction: format!("ДЛИННОЕ{}", "А".repeat(480)),
                    condition: "У".repeat(500),
                    exceptions: vec![format!("исключение{}", "Б".repeat(400))],
                },
            },
        })
        .unwrap();
    let listed = memory.e1_rule_candidates(&small, Some("уникальная")).unwrap();
    assert!(!listed.complete);
    assert!(listed.rules.is_empty());
    assert!(matches!(listed.withdraw_match, E1WithdrawMatch::Truncated));

    let only = tempfile::tempdir().unwrap();
    let mut alone = Memory::open(only.path().join("store.db")).unwrap();
    let ctx = context(only.path(), "session-1", "small-origin", "thread-1");
    let revision = confirm(&mut alone, &ctx, "Короткая уникальная инструкция.", "короткое условие");
    let picked = alone.e1_rule_candidates(&ctx, Some("уникальная")).unwrap();
    assert!(matches!(picked.withdraw_match, E1WithdrawMatch::Unique(ref found) if found == &revision));
}

#[test]
fn ambiguous_foreign_origin_and_stale_expected_revision_do_not_select_another_rule() {
    let dir = tempfile::tempdir().unwrap();
    let mut memory = Memory::open(dir.path().join("store.db")).unwrap();
    let heading_writer = context(dir.path(), "session-1", "heading-origin", "thread-c");
    let heading = confirm(
        &mut memory,
        &heading_writer,
        "Форма сводки: строка «Итог».",
        "внутрикомандная сводка",
    );
    let tail_writer = context(dir.path(), "session-1", "tail-origin", "thread-c");
    let tail = confirm(
        &mut memory,
        &tail_writer,
        "Форма письма: сохраняй обращение.",
        "письмо клиенту",
    );
    let owner = context(dir.path(), "session-1", "read-origin", "thread-c");
    let ambiguous = memory.e1_rule_candidates(&owner, Some("Форма")).unwrap();
    assert!(matches!(ambiguous.withdraw_match, E1WithdrawMatch::Ambiguous));
    assert_eq!(ambiguous.rules.len(), 2);

    let old_c = context(dir.path(), "session-1", "deliver-c", "thread-c");
    deliver(&mut memory, &old_c, "turn-c");
    let corrector = context(dir.path(), "session-1", "correct-origin", "thread-c");
    let r2 = correct(&mut memory, &corrector, heading.clone(), "Форма сводки: строка «Решения».");
    let stale = memory
        .e1_rule(&E1RuleCommand {
            event_id: "stale-origin/correct".into(),
            context: context(dir.path(), "session-1", "stale-origin", "thread-c"),
            user_text: "Повторяю старую редакцию.".into(),
            change: E1RuleChange::Correct {
                target: heading.clone(),
                instruction: "Чужая единственная цель.".into(),
            },
        })
        .unwrap_err()
        .to_string();
    assert!(stale.contains("stale"), "{stale}");

    let not_tail = memory.e1_addressed_corrections(&old_c, Some(&tail)).unwrap_err().to_string();
    assert!(not_tail.contains("not a due correction"), "{not_tail}");
    let due = memory.e1_addressed_corrections(&old_c, None).unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].delivered, heading);
    assert_eq!(due[0].current, r2.revision);
    assert!(!due[0].text.contains("обращение"));

    let current_is_not_the_receipt = memory
        .e1_addressed_corrections(&old_c, Some(&r2.revision))
        .unwrap_err()
        .to_string();
    assert!(current_is_not_the_receipt.contains("stale"), "{current_is_not_the_receipt}");

    let foreign_writer = context(dir.path(), "session-1", "foreign-origin", "thread-c");
    let mut foreign_ctx = foreign_writer.clone();
    foreign_ctx.owner_id = "owner-b".into();
    let foreign = confirm(&mut memory, &foreign_ctx, "Чужая инструкция.", "чужое условие");
    let foreign_err = memory
        .e1_addressed_corrections(&old_c, Some(&foreign))
        .unwrap_err()
        .to_string();
    assert!(foreign_err.contains("foreign origin"), "{foreign_err}");
    assert_eq!(memory.e1_addressed_corrections(&old_c, None).unwrap(), due);
    assert_eq!(memory.e1_revision(&tail.memory_id, 1).unwrap().status, "active");
    assert_eq!(memory.e1_revision(&tail.memory_id, 1).unwrap().condition, "письмо клиенту");
}

#[test]
fn old_written_fact_does_not_suppress_the_next_ordinary_packet() {
    let dir = tempfile::tempdir().unwrap();
    let mut memory = Memory::open(dir.path().join("store.db")).unwrap();
    let source = context(dir.path(), "session-a", "rule", "native-a");
    let revision = confirm(&mut memory, &source, "Сначала укажите итог.", "В отчёте.");
    let old = context(dir.path(), "session-a", "old-write", "native-a");
    deliver(&mut memory, &old, "old-native-turn");
    let next = context(dir.path(), "session-a", "new-turn", "native-a");
    let packet = memory.e1_prepare(&next).unwrap().unwrap();
    assert!(packet.revisions.contains(&revision));
    assert!(packet.text.contains("Сначала укажите итог."));
    memory.e1_admit(&next, &packet).unwrap();
    assert_eq!(memory.connection().query_row("SELECT COUNT(*) FROM e1_native_deliveries", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
}

#[test]
fn late_ack_without_a_note_does_not_establish_presence_in_the_recipient() {
    let dir = tempfile::tempdir().unwrap();
    let mut memory = Memory::open(dir.path().join("store.db")).unwrap();
    let source = context(dir.path(), "session-a", "rule", "native-a");
    let revision = confirm(&mut memory, &source, "Сначала укажите итог.", "В отчёте.");
    let ack = memory.e1_late_ack("rule/confirm").unwrap();
    assert_eq!(ack.ack_state, "historical-received");
    let recipient = context(dir.path(), "session-b", "next", "native-b");
    assert!(memory.e1_prepare(&recipient).unwrap().unwrap().revisions.contains(&revision));
    assert_eq!(memory.connection().query_row("SELECT COUNT(*) FROM e1_native_deliveries", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
}
