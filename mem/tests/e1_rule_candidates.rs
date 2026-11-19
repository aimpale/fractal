//! Read-only selection of one active rule by instruction or condition text.

use fractal_mem::{
    E1Context, E1NativeBinding, E1RuleChange, E1RuleCommand, E1RuleText, E1Scope, E1TurnIdentity,
    E1WithdrawMatch, Memory,
};

fn context(dir: &std::path::Path, owner: &str, scope: E1Scope, origin: &str) -> E1Context {
    E1Context {
        turn: E1TurnIdentity {
            session_id: "session-1".into(),
            attempt_id: format!("attempt-{origin}"),
            origin_id: origin.into(),
            owner_epoch: 1,
            client_generation: 1,
            context_generation: 1,
        },
        owner_id: owner.into(),
        cwd: dir.to_path_buf(),
        scope,
        native: Some(E1NativeBinding {
            adapter: "codex".into(),
            connection_id: "conn-1".into(),
            thread_id: "thread-1".into(),
            turn_id: None,
        }),
    }
}

fn confirm(memory: &mut Memory, ctx: &E1Context, instruction: &str, condition: &str, exception: &str) -> fractal_mem::E1Revision {
    memory
        .e1_rule(&E1RuleCommand {
            event_id: format!("{}/confirm", ctx.turn.origin_id),
            context: ctx.clone(),
            user_text: format!("Подтверждаю {instruction}"),
            change: E1RuleChange::Confirm {
                rule: E1RuleText {
                    instruction: instruction.into(),
                    condition: condition.into(),
                    exceptions: vec![exception.into()],
                },
            },
        })
        .unwrap()
        .revision
}

#[test]
fn unique_text_selects_one_rule_and_withdraw_leaves_the_other() {
    let dir = tempfile::tempdir().unwrap();
    let mut memory = Memory::open(dir.path().join("store.db")).unwrap();
    let owner = context(dir.path(), "owner-a", E1Scope::NoProject, "rule-a");
    let a = confirm(
        &mut memory,
        &owner,
        "Форма сводки: строка «Итог».",
        "внутрикомандная сводка",
        "Для учебного разбора оставляй шаги",
    );
    let other = context(dir.path(), "owner-a", E1Scope::NoProject, "rule-b");
    let b = confirm(
        &mut memory,
        &other,
        "Форма письма: сохраняй обращение.",
        "письмо клиенту",
        "Черновик можно короче",
    );

    let listed = memory.e1_rule_candidates(&owner, None).unwrap();
    assert!(listed.complete);
    assert!(matches!(listed.withdraw_match, E1WithdrawMatch::None));
    assert_eq!(listed.rules.len(), 2);
    let ids: Vec<_> = listed.rules.iter().map(|rule| rule.revision.memory_id.as_str()).collect();
    let mut sorted = ids.clone();
    sorted.sort();
    assert_eq!(ids, sorted);

    let by_instruction = memory.e1_rule_candidates(&owner, Some("«Итог»")).unwrap();
    assert!(matches!(by_instruction.withdraw_match, E1WithdrawMatch::Unique(ref revision) if revision == &a));
    let by_condition = memory.e1_rule_candidates(&owner, Some("письмо клиенту")).unwrap();
    assert!(matches!(by_condition.withdraw_match, E1WithdrawMatch::Unique(ref revision) if revision == &b));
    assert!(memory.e1_rule_candidates(&owner, Some("   ")).unwrap().withdraw_match == E1WithdrawMatch::None);
    assert!(matches!(
        memory.e1_rule_candidates(&owner, Some("оставляй шаги")).unwrap().withdraw_match,
        E1WithdrawMatch::None
    ));

    let both = memory.e1_rule_candidates(&owner, Some("Форма")).unwrap();
    assert!(matches!(both.withdraw_match, E1WithdrawMatch::Ambiguous));
    assert!(memory.e1_rule_candidates(&owner, Some("нет такого")).unwrap().withdraw_match == E1WithdrawMatch::None);

    let before = memory.connection().query_row("SELECT count(*) FROM e1_rule_revisions", [], |row| row.get::<_, i64>(0)).unwrap();
    let _ = memory.e1_rule_candidates(&owner, Some("«Итог»")).unwrap();
    let after = memory.connection().query_row("SELECT count(*) FROM e1_rule_revisions", [], |row| row.get::<_, i64>(0)).unwrap();
    assert_eq!(before, after);

    memory
        .e1_rule(&E1RuleCommand {
            event_id: "rule-a/withdraw".into(),
            context: owner.clone(),
            user_text: "Отзываю заголовок сводки.".into(),
            change: E1RuleChange::Withdraw { target: a.clone() },
        })
        .unwrap();
    let left = memory.e1_rule_candidates(&owner, None).unwrap();
    assert_eq!(left.rules.len(), 1);
    assert_eq!(left.rules[0].revision, b);
    assert!(left.rules[0].instruction.contains("обращение"));
}

#[test]
fn empty_content_does_not_select_the_only_rule() {
    let dir = tempfile::tempdir().unwrap();
    let mut memory = Memory::open(dir.path().join("store.db")).unwrap();
    let ctx = context(dir.path(), "owner-a", E1Scope::NoProject, "only");
    let only = confirm(&mut memory, &ctx, "Одна инструкция.", "одно условие", "одно исключение");
    let listed = memory.e1_rule_candidates(&ctx, Some(" \n")).unwrap();
    assert!(listed.complete);
    assert_eq!(listed.rules.len(), 1);
    assert_eq!(listed.rules[0].revision, only);
    assert!(matches!(listed.withdraw_match, E1WithdrawMatch::None));
}

#[test]
fn oversized_rule_truncates_the_whole_list() {
    let dir = tempfile::tempdir().unwrap();
    let mut memory = Memory::open(dir.path().join("store.db")).unwrap();
    let small = context(dir.path(), "owner-a", E1Scope::NoProject, "small");
    confirm(&mut memory, &small, "Короткая инструкция.", "короткое условие", "коротко");
    let huge = context(dir.path(), "owner-a", E1Scope::NoProject, "huge");
    memory
        .e1_rule(&E1RuleCommand {
            event_id: "huge/confirm".into(),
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
    let listed = memory.e1_rule_candidates(&small, Some("Короткая")).unwrap();
    assert!(!listed.complete);
    assert!(listed.rules.is_empty());
    assert!(matches!(listed.withdraw_match, E1WithdrawMatch::Truncated));
}

#[test]
fn other_owner_and_project_stay_out_and_stale_revision_conflicts() {
    let dir = tempfile::tempdir().unwrap();
    let mut memory = Memory::open(dir.path().join("store.db")).unwrap();
    let owner = context(dir.path(), "owner-a", E1Scope::NoProject, "home");
    let home = confirm(&mut memory, &owner, "Домашняя инструкция.", "домашнее условие", "дома");
    let foreign = context(dir.path(), "owner-b", E1Scope::NoProject, "foreign");
    confirm(&mut memory, &foreign, "Чужая инструкция.", "чужое условие", "чужое");
    let project = context(dir.path(), "owner-a", E1Scope::Project { project_id: "proj-a".into() }, "project");
    confirm(&mut memory, &project, "Проектная инструкция.", "проектное условие", "проект");

    let home_list = memory.e1_rule_candidates(&owner, None).unwrap();
    assert_eq!(home_list.rules.len(), 1);
    assert_eq!(home_list.rules[0].revision, home);

    let picked = memory.e1_rule_candidates(&project, Some("Проектная")).unwrap();
    let E1WithdrawMatch::Unique(project_revision) = picked.withdraw_match else {
        panic!("project rule was not unique");
    };
    assert_ne!(project_revision, home);

    let corrected = memory
        .e1_rule(&E1RuleCommand {
            event_id: "home/correct".into(),
            context: owner.clone(),
            user_text: "Меняю домашнюю инструкцию.".into(),
            change: E1RuleChange::Correct {
                target: home.clone(),
                instruction: "Домашняя инструкция обновлена.".into(),
            },
        })
        .unwrap();
    let current = memory.e1_rule_candidates(&owner, Some("обновлена")).unwrap();
    assert!(matches!(current.withdraw_match, E1WithdrawMatch::Unique(ref revision) if revision == &corrected.revision));
    let stale = memory
        .e1_rule(&E1RuleCommand {
            event_id: "home/withdraw".into(),
            context: owner.clone(),
            user_text: "Отзываю старую редакцию.".into(),
            change: E1RuleChange::Withdraw { target: home },
        })
        .unwrap_err()
        .to_string();
    assert!(stale.contains("stale"), "{stale}");
    let still = memory.e1_rule_candidates(&owner, None).unwrap();
    assert_eq!(still.rules.len(), 1);
    assert_eq!(still.rules[0].revision, corrected.revision);
}
