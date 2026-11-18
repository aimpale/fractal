//! E1 confirmed answer-form rules on a clean SQLite authority.
//! Local fixture events and the live assertion use different origins.

use fractal_mem::{
    sha256_hex, BeginTurn, E1Context, E1NativeBinding, E1RuleChange, E1RuleCommand,
    E1RuleText, E1Scope, E1TurnIdentity, Memory, ProjectRef,
};
use std::path::{Path, PathBuf};

fn uid(owner: &str, event_id: &str) -> String {
    sha256_hex(format!("{owner}\0{event_id}").as_bytes())
}

fn context(dir: &Path, owner: &str, scope: E1Scope, origin: &str, generation: u64) -> E1Context {
    E1Context {
        turn: E1TurnIdentity {
            session_id: "session-1".into(),
            attempt_id: format!("attempt-{origin}"),
            origin_id: origin.into(),
            owner_epoch: 1,
            client_generation: generation,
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

fn command(ctx: &E1Context, kind: &str, user_text: &str, change: E1RuleChange) -> E1RuleCommand {
    E1RuleCommand {
        event_id: format!("{}/{kind}", ctx.turn.origin_id),
        context: ctx.clone(),
        user_text: user_text.into(),
        change,
    }
}

fn rule(instruction: &str, condition: &str, exceptions: &[&str]) -> E1RuleText {
    E1RuleText {
        instruction: instruction.into(),
        condition: condition.into(),
        exceptions: exceptions.iter().map(|item| (*item).to_string()).collect(),
    }
}

fn count(memory: &Memory, table: &str) -> i64 {
    memory
        .connection()
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get(0))
        .unwrap()
}

fn open(dir: &Path) -> (PathBuf, Memory) {
    let db = dir.join("store.db");
    let memory = Memory::open(&db).unwrap();
    (db, memory)
}

fn exceptions() -> Vec<String> {
    vec![
        "Для учебного разбора оставляй шаги".into(),
        "Для писем клиенту сохраняй тон черновика".into(),
    ]
}

#[test]
fn confirm_correct_withdraw_replay_and_conflict_keep_exceptions() {
    let dir = tempfile::tempdir().unwrap();
    let owner = "owner-a";
    let (_db, mut memory) = open(dir.path());
    let engine = memory.status().unwrap().engine;
    assert_eq!(engine.journal_mode.to_lowercase(), "wal");
    assert_eq!(engine.synchronous, 2);

    let fixture = context(dir.path(), owner, E1Scope::NoProject, "fixture-origin", 1);
    let r1_text = rule(
        "Во внутрикомандной сводке сначала строка «Итог», затем короткие пункты.",
        "внутрикомандная сводка",
        &exceptions().iter().map(String::as_str).collect::<Vec<_>>(),
    );
    let confirm = command(
        &fixture,
        "confirm",
        "Во внутрикомандной сводке сначала строка «Итог», затем короткие пункты. Для учебного разбора оставляй шаги, для писем клиенту сохраняй тон черновика.",
        E1RuleChange::Confirm { rule: r1_text },
    );
    let receipt = memory.e1_rule(&confirm).unwrap();
    let replay = memory.e1_rule(&confirm).unwrap();
    assert_eq!(receipt, replay);
    assert_eq!(receipt.status, "committed");
    assert!(receipt.previous.is_none());
    assert_eq!(count(&memory, "e1_receipts"), 1);
    assert_eq!(count(&memory, "e1_outbox"), 1);
    assert_eq!(memory.e1_submission_state(&confirm.event_id).unwrap(), "possibly-submitted");

    let mut conflict = confirm.clone();
    conflict.user_text = "Другая реплика с тем же событием.".into();
    let err = memory.e1_rule(&conflict).unwrap_err().to_string();
    assert!(err.contains("conflict"), "{err}");
    assert_eq!(count(&memory, "e1_receipts"), 1);

    let live = context(dir.path(), owner, E1Scope::NoProject, "live-origin", 1);
    memory
        .e1_rule(&command(
            &live,
            "confirm",
            "Живое утверждение: для писем клиенту сохраняй тон черновика.",
            E1RuleChange::Confirm {
                rule: rule(
                    "Живое утверждение хранит тон черновика для писем клиенту.",
                    "письмо клиенту",
                    &["Это отдельное основание, не фикстура сводки"],
                ),
            },
        ))
        .unwrap();
    let foreign = context(dir.path(), "owner-b", E1Scope::NoProject, "foreign-origin", 1);
    memory
        .e1_rule(&command(
            &foreign,
            "confirm",
            "Чужое правило оформления не входит в эту область.",
            E1RuleChange::Confirm {
                rule: rule("Чужой шаблон ответа.", "чужая область", &["Не показывать владельцу A"]),
            },
        ))
        .unwrap();
    let project = context(
        dir.path(),
        owner,
        E1Scope::Project { project_id: "proj-a".into() },
        "project-origin",
        1,
    );
    memory
        .e1_rule(&command(
            &project,
            "confirm",
            "Проектное правило остаётся в проекте.",
            E1RuleChange::Confirm {
                rule: rule("Проектный шаблон отчёта.", "проект proj-a", &["Другой проект исключён"]),
            },
        ))
        .unwrap();
    let huge = context(dir.path(), owner, E1Scope::NoProject, "huge-origin", 1);
    let huge_instruction = format!("СЛИШКОМДЛИННОЕ{}", "А".repeat(480));
    memory
        .e1_rule(&command(
            &huge,
            "confirm",
            "Слишком большое правило подтверждено и должно храниться целиком.",
            E1RuleChange::Confirm {
                rule: E1RuleText {
                    instruction: huge_instruction,
                    condition: "У".repeat(500),
                    exceptions: vec![format!("исключение{}", "Б".repeat(400))],
                },
            },
        ))
        .unwrap();

    let packet = memory.e1_prepare(&fixture).unwrap().unwrap();
    assert!(packet.text.contains("«Итог»"), "{}", packet.text);
    assert!(packet.text.contains("Для учебного разбора оставляй шаги"));
    assert!(packet.text.contains("Для писем клиенту сохраняй тон черновика"));
    assert!(packet.text.contains("Живое утверждение"));
    assert!(!packet.text.contains("Чужой шаблон"));
    assert!(!packet.text.contains("Проектный шаблон"));
    assert!(!packet.text.contains("СЛИШКОМДЛИННОЕ"));
    assert!(packet.revisions.iter().any(|item| item.memory_id == receipt.revision.memory_id));
    memory.e1_admit(&fixture, &packet).unwrap();

    let project_packet = memory.e1_prepare(&project).unwrap().unwrap();
    assert!(project_packet.text.contains("Проектный шаблон"));
    assert!(!project_packet.text.contains("«Итог»"));
    let other_project = context(
        dir.path(),
        owner,
        E1Scope::Project { project_id: "proj-b".into() },
        "project-b-origin",
        1,
    );
    assert!(memory.e1_prepare(&other_project).unwrap().is_none());

    let correct_ctx = context(dir.path(), owner, E1Scope::NoProject, "correct-origin", 1);
    let r2 = memory
        .e1_rule(&command(
            &correct_ctx,
            "correct",
            "Замени для сводки первую строку на «Риски».",
            E1RuleChange::Correct {
                target: receipt.revision.clone(),
                instruction: "Во внутрикомандной сводке сначала строка «Риски», затем короткие пункты.".into(),
            },
        ))
        .unwrap();
    assert_eq!(r2.previous.as_ref(), Some(&receipt.revision));
    assert_eq!(r2.revision.memory_id, receipt.revision.memory_id);
    assert_eq!(r2.revision.revision, 2);
    let old = memory.e1_revision(&receipt.revision.memory_id, 1).unwrap();
    let new = memory.e1_revision(&receipt.revision.memory_id, 2).unwrap();
    assert_eq!(old.status, "superseded");
    assert_eq!(old.instruction, "Во внутрикомандной сводке сначала строка «Итог», затем короткие пункты.");
    assert_eq!(old.exceptions, exceptions());
    assert_eq!(new.status, "active");
    assert_eq!(new.exceptions, exceptions());
    assert!(new.instruction.contains("«Риски»"));
    assert!(old.basis_event_uids.contains(&uid(owner, "fixture-origin/confirm")));
    assert!(new.basis_event_uids.contains(&uid(owner, "fixture-origin/confirm")));
    assert!(new.basis_event_uids.contains(&uid(owner, "correct-origin/correct")));
    let live_row = memory.e1_prepare(&live).unwrap().unwrap();
    let live_id = live_row
        .revisions
        .iter()
        .find(|item| item.memory_id != receipt.revision.memory_id)
        .unwrap();
    let live_stored = memory.e1_revision(&live_id.memory_id, 1).unwrap();
    assert!(live_stored.basis_event_uids.contains(&uid(owner, "live-origin/confirm")));
    assert_ne!(live_stored.basis_event_uids, new.basis_event_uids);

    let stale = memory.e1_admit(&fixture, &packet).unwrap_err().to_string();
    assert!(stale.contains("stale"), "{stale}");
    let mut wrong = fixture.clone();
    wrong.owner_id = "owner-b".into();
    let current = memory.e1_prepare(&fixture).unwrap().unwrap();
    assert!(current.text.contains("«Риски»"));
    assert!(!current.text.contains("«Итог»"));
    assert!(current.text.contains("Для учебного разбора оставляй шаги"));
    assert!(current.text.contains("Для писем клиенту сохраняй тон черновика"));
    let recipient = memory.e1_admit(&wrong, &current).unwrap_err().to_string();
    assert!(recipient.contains("recipient"), "{recipient}");

    let mut fenced = fixture.clone();
    fenced.turn.client_generation = 2;
    memory.e1_fence(&fenced).unwrap();
    let fenced_err = memory.e1_admit(&fixture, &current).unwrap_err().to_string();
    assert!(fenced_err.contains("fence"), "{fenced_err}");
    fenced.turn.attempt_id = "attempt-after-fence".into();
    memory.e1_admit(&fenced, &current).unwrap();

    let withdraw_ctx = context(dir.path(), owner, E1Scope::NoProject, "withdraw-origin", 2);
    let withdrawn = memory
        .e1_rule(&command(
            &withdraw_ctx,
            "withdraw",
            "Отзываю правило сводки.",
            E1RuleChange::Withdraw { target: r2.revision.clone() },
        ))
        .unwrap();
    assert_eq!(withdrawn.status, "withdrawn");
    assert_eq!(memory.e1_rule(&command(
        &withdraw_ctx,
        "withdraw",
        "Отзываю правило сводки.",
        E1RuleChange::Withdraw { target: r2.revision.clone() },
    )).unwrap(), withdrawn);
    let history = memory.e1_revision(&receipt.revision.memory_id, 1).unwrap();
    assert_eq!(history.exceptions, exceptions());
    assert_eq!(memory.e1_revision(&receipt.revision.memory_id, 3).unwrap().status, "withdrawn");
    let ack = memory.e1_late_ack(&confirm.event_id).unwrap();
    assert_eq!(ack.ack_state, "historical-received");
    assert!(!ack.current);
    assert_eq!(memory.e1_late_ack(&confirm.event_id).unwrap(), ack);
    assert_eq!(memory.e1_submission_state(&confirm.event_id).unwrap(), "historical-received");
    let prepared = BeginTurn {
        project: ProjectRef::for_path(dir.path()),
        session_key: "ordinary".into(),
        consumer: "test".into(),
        prompt: "Сделай короткую сводку".into(),
        user_authority: true,
        ..Default::default()
    };
    assert!(memory.begin_turn(&prepared).unwrap().block.is_none());
    let memories: i64 = memory.connection().query_row("SELECT count(*) FROM memories", [], |row| row.get(0)).unwrap();
    assert_eq!(memories, 0, "E1 rules stay out of project recall");
}

#[test]
fn failed_commit_rolls_back_receipt_and_outbox() {
    let dir = tempfile::tempdir().unwrap();
    let (_db, mut memory) = open(dir.path());
    memory.set_test_failpoint(Some("e1_before_commit"));
    let ctx = context(dir.path(), "owner-a", E1Scope::NoProject, "fail-origin", 1);
    let err = memory
        .e1_rule(&command(
            &ctx,
            "confirm",
            "Подтверждаю правило, которое не должно сохраниться.",
            E1RuleChange::Confirm {
                rule: rule("Короткая инструкция.", "обычный ответ", &["исключение целое"]),
            },
        ))
        .unwrap_err()
        .to_string();
    assert!(err.contains("e1_before_commit"), "{err}");
    assert_eq!(count(&memory, "e1_receipts"), 0);
    assert_eq!(count(&memory, "e1_outbox"), 0);
    assert_eq!(count(&memory, "e1_rule_revisions"), 0);
}

#[test]
fn wal_reopen_keeps_the_committed_rule() {
    let dir = tempfile::tempdir().unwrap();
    let (db, mut memory) = open(dir.path());
    let ctx = context(dir.path(), "owner-a", E1Scope::NoProject, "wal-origin", 1);
    let receipt = memory
        .e1_rule(&command(
            &ctx,
            "confirm",
            "Подтверждаю правило для проверки WAL.",
            E1RuleChange::Confirm {
                rule: rule("Сначала строка итога.", "сводка", &exceptions().iter().map(String::as_str).collect::<Vec<_>>()),
            },
        ))
        .unwrap();
    memory.checkpoint().unwrap();
    drop(memory);
    let memory = Memory::open(&db).unwrap();
    let stored = memory.e1_revision(&receipt.revision.memory_id, 1).unwrap();
    assert_eq!(stored.exceptions, exceptions());
    assert_eq!(memory.e1_submission_state(&ctx.turn.origin_id).unwrap(), "absent");
    assert_eq!(memory.e1_submission_state("wal-origin/confirm").unwrap(), "possibly-submitted");
}

#[test]
fn restore_replays_current_controls_and_blocks_unknown_withdrawals() {
    let dir = tempfile::tempdir().unwrap();
    let (db, mut memory) = open(dir.path());
    let ctx = context(dir.path(), "owner-a", E1Scope::NoProject, "snap-origin", 1);
    let receipt = memory
        .e1_rule(&command(
            &ctx,
            "confirm",
            "Первая редакция для снимка.",
            E1RuleChange::Confirm {
                rule: rule(
                    "Во внутрикомандной сводке сначала строка «Итог», затем короткие пункты.",
                    "внутрикомандная сводка",
                    &exceptions().iter().map(String::as_str).collect::<Vec<_>>(),
                ),
            },
        ))
        .unwrap();
    let snapshot = dir.path().join("snap.db");
    memory.snapshot(&snapshot).unwrap();
    let correct = context(dir.path(), "owner-a", E1Scope::NoProject, "snap-correct", 1);
    memory
        .e1_rule(&command(
            &correct,
            "correct",
            "Вторая редакция после снимка.",
            E1RuleChange::Correct {
                target: receipt.revision.clone(),
                instruction: "Во внутрикомандной сводке сначала строка «Риски», затем короткие пункты.".into(),
            },
        ))
        .unwrap();
    let target = dir.path().join("restored").join("store.db");
    memory.restore(&snapshot, &target, false).unwrap();
    let restored = Memory::open(&target).unwrap();
    let current = restored.e1_revision(&receipt.revision.memory_id, 2).unwrap();
    assert_eq!(current.status, "active");
    assert!(current.instruction.contains("«Риски»"));
    assert_eq!(current.exceptions, exceptions());
    assert_eq!(restored.e1_revision(&receipt.revision.memory_id, 1).unwrap().status, "superseded");
    let receipts: i64 = restored.connection().query_row("SELECT count(*) FROM e1_receipts", [], |row| row.get(0)).unwrap();
    assert!(receipts >= 2);

    memory.e1_mark_withdrawals_unknown("guard actuality lost in the local fixture").unwrap();
    let blocked = dir.path().join("blocked").join("store.db");
    memory.restore(&snapshot, &blocked, false).unwrap();
    let mut blocked_memory = Memory::open(&blocked).unwrap();
    let err = blocked_memory.e1_revision(&receipt.revision.memory_id, 1).unwrap_err().to_string();
    assert!(err.contains("withdrawal actuality"), "{err}");
    assert!(blocked_memory.e1_prepare(&ctx).unwrap_err().to_string().contains("authority"));
    let kept: String = blocked_memory
        .connection()
        .query_row(
            "SELECT instruction FROM e1_rule_revisions WHERE memory_id=?1 AND revision=2",
            [&receipt.revision.memory_id],
            |row| row.get(0),
        )
        .unwrap();
    assert!(kept.contains("«Риски»"));
    assert!(blocked_memory.begin_turn(&BeginTurn {
        project: ProjectRef::for_path(dir.path()),
        session_key: "ordinary".into(),
        consumer: "test".into(),
        prompt: "Обычный независимый запрос".into(),
        user_authority: true,
        ..Default::default()
    }).unwrap().block.is_none());
    let _ = db;
}

#[test]
fn secret_rule_text_is_not_stored() {
    let dir = tempfile::tempdir().unwrap();
    let (_db, mut memory) = open(dir.path());
    let ctx = context(dir.path(), "owner-a", E1Scope::NoProject, "secret-origin", 1);
    let err = memory
        .e1_rule(&command(
            &ctx,
            "confirm",
            "Не сохраняй этот секрет.",
            E1RuleChange::Confirm {
                rule: rule(
                    "token=abcdefghijklmnop sk-abcdefghijklmnopqrstuvwxyz",
                    "обычный ответ",
                    &["исключение"],
                ),
            },
        ))
        .unwrap_err()
        .to_string();
    assert!(err.contains("intact"), "{err}");
    assert_eq!(count(&memory, "e1_rule_revisions"), 0);
}

#[test]
fn replay_after_lost_response_ignores_generation_and_commit_sees_a_new_fence() {
    let dir = tempfile::tempdir().unwrap();
    let (_db, mut memory) = open(dir.path());
    let ctx = context(dir.path(), "owner-a", E1Scope::NoProject, "replay-origin", 1);
    let cmd = command(
        &ctx,
        "confirm",
        "Подтверждаю правило для повтора после потери ответа.",
        E1RuleChange::Confirm {
            rule: rule("Сначала строка итога.", "сводка", &["исключение целое"]),
        },
    );
    let receipt = memory.e1_rule(&cmd).unwrap();
    let mut retry = cmd.clone();
    retry.context.turn.client_generation = 9;
    retry.context.turn.owner_epoch = 4;
    retry.context.turn.attempt_id = "attempt-after-lost-response".into();
    assert_eq!(memory.e1_rule(&retry).unwrap(), receipt);
    assert_eq!(count(&memory, "e1_receipts"), 1);
    assert_eq!(count(&memory, "e1_outbox"), 1);
    assert_eq!(count(&memory, "e1_rule_revisions"), 1);

    let mut other_owner = cmd.clone();
    other_owner.context.owner_id = "owner-b".into();
    let conflict = memory.e1_rule(&other_owner).unwrap_err().to_string();
    assert!(conflict.contains("conflict"), "{conflict}");
    assert_eq!(count(&memory, "e1_rule_revisions"), 1);

    memory.set_test_failpoint(Some("e1_fence_before_rule_commit"));
    let later = context(dir.path(), "owner-a", E1Scope::NoProject, "later-origin", 1);
    let fenced = memory
        .e1_rule(&command(
            &later,
            "confirm",
            "Новое правило между подготовкой и commit.",
            E1RuleChange::Confirm {
                rule: rule("Другая инструкция.", "другой случай", &["исключение"]),
            },
        ))
        .unwrap_err()
        .to_string();
    assert!(fenced.contains("fence"), "{fenced}");
    assert_eq!(count(&memory, "e1_rule_revisions"), 1);
    assert_eq!(count(&memory, "e1_fences"), 0);

    memory.set_test_failpoint(Some("e1_withdrawals_before_rule_commit"));
    let lost = memory
        .e1_rule(&command(
            &later,
            "confirm",
            "Новое правило при утрате authority внутри commit.",
            E1RuleChange::Confirm {
                rule: rule("Другая инструкция.", "другой случай", &["исключение"]),
            },
        ))
        .unwrap_err()
        .to_string();
    assert!(lost.contains("authority"), "{lost}");
    assert_eq!(memory.e1_rule(&retry).unwrap(), receipt);
    let known: i64 = memory
        .connection()
        .query_row("SELECT withdrawals_known FROM e1_authority WHERE id=1", [], |row| row.get(0))
        .unwrap();
    assert_eq!(known, 1);
}

#[test]
fn admit_compares_ready_bytes_and_native_binding() {
    let dir = tempfile::tempdir().unwrap();
    let (_db, mut memory) = open(dir.path());
    let ctx = context(dir.path(), "owner-a", E1Scope::NoProject, "admit-origin", 1);
    let cmd = command(
        &ctx,
        "confirm",
        "Подтверждаю пакет для допуска.",
        E1RuleChange::Confirm {
            rule: rule("Сначала строка итога.", "сводка", &["исключение целое"]),
        },
    );
    memory.e1_rule(&cmd).unwrap();
    let packet = memory.e1_prepare(&ctx).unwrap().unwrap();
    let mut forged = packet.clone();
    forged.text = "Подменённый текст пакета".into();
    let forged_err = memory.e1_admit(&ctx, &forged).unwrap_err().to_string();
    assert!(forged_err.contains("packet text"), "{forged_err}");
    assert_eq!(count(&memory, "e1_delivery_admits"), 0);

    memory.e1_admit(&ctx, &packet).unwrap();
    let ground: String = memory
        .connection()
        .query_row("SELECT ground FROM e1_delivery_admits", [], |row| row.get(0))
        .unwrap();
    assert_eq!(ground, fractal_mem::E1_LOCAL_ADMIT_GROUND);
    let stored_text: String = memory
        .connection()
        .query_row("SELECT packet_text FROM e1_delivery_admits", [], |row| row.get(0))
        .unwrap();
    assert_eq!(stored_text.as_bytes(), packet.text.as_bytes());

    let mut other_thread = ctx.clone();
    other_thread.native.as_mut().unwrap().thread_id = "thread-2".into();
    let thread_err = memory.e1_admit(&other_thread, &packet).unwrap_err().to_string();
    assert!(thread_err.contains("another native recipient"), "{thread_err}");

    let mut other_generation = ctx.clone();
    other_generation.turn.client_generation = 8;
    let generation_err = memory.e1_admit(&other_generation, &packet).unwrap_err().to_string();
    assert!(generation_err.contains("another native recipient"), "{generation_err}");
    assert_eq!(count(&memory, "e1_delivery_admits"), 1);
    memory.e1_admit(&ctx, &packet).unwrap();

    let ack = memory.e1_late_ack(&cmd.event_id).unwrap();
    assert_eq!(ack.ground, fractal_mem::E1_SERVICE_OUTBOX_ACK);
    assert_ne!(ack.ground, ground);
    let outbox_ground: String = memory
        .connection()
        .query_row("SELECT ack_ground FROM e1_outbox", [], |row| row.get(0))
        .unwrap();
    assert_eq!(outbox_ground, fractal_mem::E1_SERVICE_OUTBOX_ACK);
}

#[test]
fn bounded_admit_returns_when_the_writer_is_busy() {
    let dir = tempfile::tempdir().unwrap();
    let (db, mut memory) = open(dir.path());
    let ctx = context(dir.path(), "owner-a", E1Scope::NoProject, "busy-origin", 1);
    memory
        .e1_rule(&command(
            &ctx,
            "confirm",
            "Подтверждаю правило до занятой записи.",
            E1RuleChange::Confirm {
                rule: rule("Короткая инструкция.", "обычный ответ", &["исключение"]),
            },
        ))
        .unwrap();
    let packet = memory.e1_prepare(&ctx).unwrap().unwrap();
    let holder = rusqlite::Connection::open(&db).unwrap();
    holder.execute_batch("BEGIN IMMEDIATE").unwrap();
    let mut ready = fractal_mem::Memory::open_ready(&db).unwrap();
    let started = std::time::Instant::now();
    let err = ready.e1_admit_bounded(&ctx, &packet).unwrap_err().to_string();
    assert!(
        started.elapsed() < std::time::Duration::from_millis(800),
        "bounded admit waited {:?}",
        started.elapsed()
    );
    assert!(err.contains("busy"), "{err}");
    drop(holder);
}

#[test]
fn bounded_admit_on_an_independent_store_proceeds_while_another_writer_is_held() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let (db_a, mut memory_a) = open(first.path());
    let (db_b, mut memory_b) = open(second.path());
    let ctx_a = context(first.path(), "owner-a", E1Scope::NoProject, "held-origin", 1);
    let ctx_b = context(second.path(), "owner-a", E1Scope::NoProject, "free-origin", 1);
    let rule_text = E1RuleChange::Confirm {
        rule: rule("Короткая инструкция.", "обычный ответ", &["исключение"]),
    };
    memory_a
        .e1_rule(&command(&ctx_a, "confirm", "Подтверждаю правило в первом хранилище.", rule_text.clone()))
        .unwrap();
    memory_b
        .e1_rule(&command(&ctx_b, "confirm", "Подтверждаю правило во втором хранилище.", rule_text))
        .unwrap();
    let packet_a = memory_a.e1_prepare(&ctx_a).unwrap().unwrap();
    let packet_b = memory_b.e1_prepare(&ctx_b).unwrap().unwrap();
    let holder = rusqlite::Connection::open(&db_a).unwrap();
    holder.execute_batch("BEGIN IMMEDIATE").unwrap();
    let started = std::time::Instant::now();
    let mut ready_b = fractal_mem::Memory::open_ready(&db_b).unwrap();
    ready_b.e1_admit_bounded(&ctx_b, &packet_b).unwrap();
    assert!(
        started.elapsed() < std::time::Duration::from_millis(800),
        "independent admit waited {:?}",
        started.elapsed()
    );
    let mut ready_a = fractal_mem::Memory::open_ready(&db_a).unwrap();
    let err = ready_a.e1_admit_bounded(&ctx_a, &packet_a).unwrap_err().to_string();
    assert!(err.contains("busy"), "{err}");
    assert_eq!(count(&ready_b, "e1_delivery_admits"), 1);
    assert_eq!(count(&memory_a, "e1_delivery_admits"), 0);
    drop(holder);
}

#[test]
fn open_ready_does_not_create_a_missing_store_or_guard() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("absent.db");
    let mut threads = Vec::new();
    for _ in 0..8 {
        let missing = missing.clone();
        threads.push(std::thread::spawn(move || {
            for _ in 0..30 {
                let err = fractal_mem::Memory::open_ready(&missing).unwrap_err().to_string();
                assert!(err.contains("not ready"), "{err}");
            }
        }));
    }
    for thread in threads {
        thread.join().unwrap();
    }
    assert!(!missing.exists());
    assert!(!dir.path().join("guard.db").exists());

    let (db, memory) = open(dir.path().join("ready").as_path());
    let guard = memory.guard_path().to_path_buf();
    drop(memory);
    std::fs::remove_file(&guard).unwrap();
    let err = fractal_mem::Memory::open_ready(&db).unwrap_err().to_string();
    assert!(err.contains("not ready"), "{err}");
    assert!(db.is_file());
    assert!(!guard.exists());
}

#[test]
fn canonical_ready_store_prepares_noproject_r1_for_another_tab() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing.db");
    assert!(Memory::open_ready(&missing).unwrap_err().to_string().contains("not ready"));
    assert!(!missing.exists());
    assert!(!dir.path().join("guard.db").exists());

    let (db, mut memory) = open(dir.path());
    let owner = "local-owner";
    let seed = context(dir.path(), owner, E1Scope::NoProject, "seed-origin", 1);
    memory
        .e1_rule(&command(
            &seed,
            "confirm",
            "Подтверждаю правило для другой вкладки.",
            E1RuleChange::Confirm {
                rule: rule(
                    "Сначала строка «Итог».",
                    "внутрикомандная сводка",
                    &["Для учебного разбора оставляй шаги"],
                ),
            },
        ))
        .unwrap();
    drop(memory);

    let canonical = std::fs::canonicalize(&db).unwrap();
    #[cfg(windows)]
    assert!(
        canonical.to_string_lossy().starts_with(r"\\?\"),
        "canonicalize did not keep the extended prefix: {}",
        canonical.display()
    );
    let mut ready = Memory::open_ready(&canonical).unwrap();
    let mut other = context(dir.path(), owner, E1Scope::NoProject, "other-tab", 1);
    other.turn.session_id = "session-2".into();
    let packet = ready
        .e1_prepare(&other)
        .unwrap()
        .expect("another tab receives the active noproject r1");
    assert!(matches!(packet.visibility, E1Scope::NoProject));
    assert!(packet.text.contains("«Итог»"));
    assert!(packet.text.contains("Для учебного разбора оставляй шаги"));
    assert_eq!(packet.owner_id, owner);
}
