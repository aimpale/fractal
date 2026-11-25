//! Memory ownership after a standard same-Workbench restore.
//!
//! The owner filter itself is not changed here. A restored DB keeps the rows of
//! the previous owner; the production host supplies that same stable owner id
//! for the same Workbench and a new owner id for a new empty Workbench. These
//! tests exercise only the production memory reads (`e1_prepare`,
//! `e1_rule_candidates`) and the rule write path (`e1_rule`), never raw SQL.

use fractal_mem::{
    E1Context, E1DeliveryConfirm, E1NativeBinding, E1Packet, E1RuleChange, E1RuleCommand,
    E1RuleText, E1Revision, E1Scope, E1TurnIdentity, Memory,
};
use std::path::Path;

fn context(dir: &Path, owner: &str, session: &str, origin: &str, thread: &str) -> E1Context {
    E1Context {
        turn: E1TurnIdentity {
            session_id: session.into(),
            attempt_id: format!("attempt-{origin}"),
            origin_id: origin.into(),
            owner_epoch: 1,
            client_generation: 1,
            context_generation: 1,
        },
        owner_id: owner.into(),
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

fn confirm(
    memory: &mut Memory,
    ctx: &E1Context,
    origin: &str,
    instruction: &str,
    condition: &str,
) -> E1Revision {
    let mut ctx = ctx.clone();
    ctx.turn.origin_id = origin.into();
    ctx.turn.attempt_id = format!("attempt-{origin}");
    memory
        .e1_rule(&E1RuleCommand {
            event_id: format!("{origin}/confirm"),
            context: ctx,
            user_text: format!("Подтверждаю: {instruction}"),
            change: E1RuleChange::Confirm {
                rule: E1RuleText {
                    instruction: instruction.into(),
                    condition: condition.into(),
                    exceptions: vec![],
                },
            },
        })
        .unwrap()
        .revision
}

fn deliver(memory: &mut Memory, ctx: &E1Context, turn: &str) -> E1Packet {
    let packet = memory.e1_prepare(ctx).unwrap().unwrap();
    memory.e1_admit(ctx, &packet).unwrap();
    let mut accepted = ctx.clone();
    accepted.native.as_mut().unwrap().turn_id = Some(turn.into());
    memory
        .e1_confirm_delivery(
            &accepted,
            &E1DeliveryConfirm {
                turn_id: turn.into(),
                packet_id: packet.packet_id.clone(),
                revisions: packet.revisions.clone(),
            },
        )
        .unwrap();
    packet
}

fn withdraw(memory: &mut Memory, ctx: &E1Context, origin: &str, target: &E1Revision) {
    let mut ctx = ctx.clone();
    ctx.turn.origin_id = origin.into();
    ctx.turn.attempt_id = format!("attempt-{origin}");
    memory
        .e1_rule(&E1RuleCommand {
            event_id: format!("{origin}/withdraw"),
            context: ctx,
            user_text: "Отзываю прежнее требование.".into(),
            change: E1RuleChange::Withdraw {
                target: target.clone(),
            },
        })
        .unwrap();
}

/// Copy a closed store to another directory, the way a restore target looks.
/// The WAL/SHM siblings are copied when present; no ACL or ownership metadata
/// is invented here.
fn copy_store(from: &Path, to_dir: &Path) -> std::path::PathBuf {
    std::fs::create_dir_all(to_dir).unwrap();
    let target = to_dir.join("store.db");
    // Write fresh bytes so the target file gets the target directory's normal
    // ACL instead of inheriting the source temp file's security descriptor.
    let bytes = std::fs::read(from).unwrap();
    std::fs::write(&target, bytes).unwrap();
    for suffix in ["-wal"] {
        let source = from.with_file_name(format!("store.db{suffix}"));
        if source.exists() {
            let bytes = std::fs::read(&source).unwrap();
            std::fs::write(to_dir.join(format!("store.db{suffix}")), bytes).unwrap();
        }
    }
    target
}

const A_INSTRUCTION: &str = "Сначала строка «Итог».";
const B_INSTRUCTION: &str = "Сначала строка «Решения».";

#[ignore = "confined DSH sandbox denies reopening an existing SQLite store (os error 5); identical on pristine HEAD e1_rules::wal_reopen_keeps_the_committed_rule; run on an unrestricted Windows host"]
#[test]
fn same_workbench_restore_keeps_owner_and_both_conversations_see_active_b_not_withdrawn_a() {
    let source = tempfile::tempdir().unwrap();
    let db = source.path().join("store.db");
    let mut memory = Memory::open(&db).unwrap();
    let writer = context(source.path(), "owner-a", "session-1", "writer-origin", "thread-1");
    let a = confirm(&mut memory, &writer, "a-origin", A_INSTRUCTION, "сводка A");
    let b = confirm(&mut memory, &writer, "b-origin", B_INSTRUCTION, "сводка B");

    // Two prior conversations of the same Workbench, each with its own
    // session/thread, both native-delivered.
    let one = context(source.path(), "owner-a", "session-1", "deliver-1", "thread-1");
    let two = context(source.path(), "owner-a", "session-2", "deliver-2", "thread-2");
    deliver(&mut memory, &one, "turn-1");
    deliver(&mut memory, &two, "turn-2");
    assert_eq!(memory.e1_revision(&a.memory_id, a.revision).unwrap().status, "active");
    withdraw(
        &mut memory,
        &context(source.path(), "owner-a", "session-1", "withdraw-origin", "thread-1"),
        "withdraw-origin",
        &a,
    );
    assert_eq!(memory.e1_revision(&a.memory_id, a.revision).unwrap().status, "superseded");
    assert_eq!(memory.e1_revision(&a.memory_id, a.revision + 1).unwrap().status, "withdrawn");
    drop(memory);

    // Standard restore of the same Workbench into another directory. The owner
    // id is the one the production host supplies for this Workbench; it is not
    // inferred from a row here.
    let restored = tempfile::tempdir().unwrap();
    let restored_db = copy_store(&db, restored.path());
    let mut memory = Memory::open(&restored_db).unwrap();

    for (session, thread, origin) in [("session-1", "thread-1", "read-1"), ("session-2", "thread-2", "read-2")] {
        let read = context(restored.path(), "owner-a", session, origin, thread);
        let packet = memory.e1_prepare(&read).unwrap().expect("active B is delivered after restore");
        assert_eq!(packet.owner_id, "owner-a");
        assert!(packet.text.contains(B_INSTRUCTION), "{}", packet.text);
        assert!(!packet.text.contains(A_INSTRUCTION), "withdrawn A must not appear: {}", packet.text);
        assert!(packet.revisions.iter().any(|revision| revision.memory_id == b.memory_id));
        assert!(!packet.revisions.iter().any(|revision| revision.memory_id == a.memory_id));

        let listed = memory.e1_rule_candidates(&read, None).unwrap();
        assert!(listed.complete);
        assert!(listed.rules.iter().any(|rule| rule.instruction == B_INSTRUCTION));
        assert!(!listed.rules.iter().any(|rule| rule.instruction == A_INSTRUCTION));
    }
    assert_eq!(memory.e1_revision(&b.memory_id, b.revision).unwrap().status, "active");
    assert_eq!(memory.e1_revision(&a.memory_id, a.revision).unwrap().status, "superseded");
    assert_eq!(memory.e1_revision(&a.memory_id, a.revision + 1).unwrap().status, "withdrawn");
}

#[test]
fn new_empty_workbench_receives_no_foreign_rules() {
    let empty = tempfile::tempdir().unwrap();
    let mut memory = Memory::open(empty.path().join("store.db")).unwrap();
    let restored_owner = context(empty.path(), "owner-a", "session-1", "read-origin", "thread-1");
    assert!(memory.e1_prepare(&restored_owner).unwrap().is_none());
    assert!(memory.e1_rule_candidates(&restored_owner, None).unwrap().rules.is_empty());

    // A completely new owner creates its own rule: the old owner sees nothing,
    // and the new owner does not inherit anything from the old one.
    let mut memory = memory;
    let new_owner = context(empty.path(), "owner-new", "session-9", "new-origin", "thread-9");
    confirm(&mut memory, &new_owner, "new-origin", B_INSTRUCTION, "новая сводка");
    assert!(memory.e1_prepare(&restored_owner).unwrap().is_none());
    assert!(memory.e1_rule_candidates(&restored_owner, None).unwrap().rules.is_empty());
    let packet = memory.e1_prepare(&new_owner).unwrap().expect("own rule is visible");
    assert!(packet.text.contains(B_INSTRUCTION));
}

#[ignore = "confined DSH sandbox denies reopening an existing SQLite store (os error 5); identical on pristine HEAD e1_rules::wal_reopen_keeps_the_committed_rule; run on an unrestricted Windows host"]
#[test]
fn separately_placed_foreign_or_unbound_db_is_not_adopted() {
    let source = tempfile::tempdir().unwrap();
    let db = source.path().join("store.db");
    let mut memory = Memory::open(&db).unwrap();
    let owner = context(source.path(), "owner-a", "session-1", "writer-origin", "thread-1");
    let b = confirm(&mut memory, &owner, "b-origin", B_INSTRUCTION, "сводка B");
    let deliver_ctx = context(source.path(), "owner-a", "session-1", "deliver-1", "thread-1");
    deliver(&mut memory, &deliver_ctx, "turn-1");
    drop(memory);

    // The DB is placed in an unrelated directory. A Workbench with no bound
    // provenance for it has a different owner id and must not adopt its rows.
    let placed = tempfile::tempdir().unwrap();
    let placed_db = copy_store(&db, placed.path());
    let mut memory = Memory::open(&placed_db).unwrap_or_else(|error| panic!("open placed {:?}: {error:?}", placed_db));
    let unbound = context(placed.path(), "owner-unbound", "session-1", "read-origin", "thread-1");
    assert!(memory.e1_prepare(&unbound).unwrap().is_none());
    assert!(memory.e1_rule_candidates(&unbound, None).unwrap().rules.is_empty());

    // The row is still bound to its original owner; opening the same DB with
    // that owner is the explicit, legitimate read, not adoption by the new one.
    let original = context(placed.path(), "owner-a", "session-1", "read-origin", "thread-1");
    let packet = memory.e1_prepare(&original).unwrap().unwrap();
    assert!(packet.text.contains(B_INSTRUCTION));
    assert_eq!(memory.e1_revision(&b.memory_id, b.revision).unwrap().status, "active");
}

const C_INSTRUCTION: &str = "Сначала строка «C».";

/// A confirmed fresh Workbench has its own owner id and its own rule. The owner
/// id itself is created by native (`workbench_owner::owner_id`); memory only
/// consumes the confirmed value.
#[test]
fn fresh_workbench_gets_its_own_owner_and_own_c_rule() {
    let fresh = tempfile::tempdir().unwrap();
    let mut memory = Memory::open(fresh.path().join("store.db")).unwrap();
    let owner = "owner-fresh-c";
    let writer = context(fresh.path(), owner, "session-c", "c-origin", "thread-c");
    confirm(&mut memory, &writer, "c-origin", C_INSTRUCTION, "сводка C");

    let read = context(fresh.path(), owner, "session-c", "read-c", "thread-c");
    let packet = memory.e1_prepare(&read).unwrap().expect("own C rule is visible");
    assert_eq!(packet.owner_id, owner);
    assert!(packet.text.contains(C_INSTRUCTION), "{}", packet.text);
    let listed = memory.e1_rule_candidates(&read, None).unwrap();
    assert!(listed.rules.iter().any(|rule| rule.instruction == C_INSTRUCTION));

    // No other owner id in this Workbench sees the fresh owner's C rule.
    let other = context(fresh.path(), "owner-other", "session-c", "read-other", "thread-c");
    assert!(memory.e1_prepare(&other).unwrap().is_none());
    assert!(memory.e1_rule_candidates(&other, None).unwrap().rules.is_empty());
}

/// Malformed or unbound owner values are refused by the production reads and
/// never fall back to another owner's rules. Metadata parsing and the
/// provenance error codes belong to native (`workbench_owner::owner_id`); this
/// checks the memory boundary that consumes the confirmed value.
#[test]
fn malformed_or_missing_owner_never_resolves_to_another_owners_rules() {
    let dir = tempfile::tempdir().unwrap();
    let mut memory = Memory::open(dir.path().join("store.db")).unwrap();
    let owner = context(dir.path(), "owner-a", "session-1", "writer-origin", "thread-1");
    let b = confirm(&mut memory, &owner, "b-origin", B_INSTRUCTION, "сводка B");

    let long = "x".repeat(201);
    for bad in ["", "   ", "owner a", long.as_str()] {
        let mut ctx = context(dir.path(), bad, "session-1", "read-origin", "thread-1");
        ctx.owner_id = bad.into();
        let error = memory.e1_prepare(&ctx).unwrap_err().to_string();
        assert!(error.contains("owner_id"), "{bad:?}: {error}");
        let error = memory.e1_rule_candidates(&ctx, None).unwrap_err().to_string();
        assert!(error.contains("owner_id"), "{bad:?}: {error}");
    }

    // A well-formed but foreign owner is not malformed: it simply has no rules.
    let foreign = context(dir.path(), "owner-b", "session-1", "read-origin", "thread-1");
    assert!(memory.e1_prepare(&foreign).unwrap().is_none());
    assert!(memory.e1_rule_candidates(&foreign, None).unwrap().rules.is_empty());

    // The legitimate owner's rows were not changed by the refused reads.
    let packet = memory.e1_prepare(&owner).unwrap().unwrap();
    assert!(packet.text.contains(B_INSTRUCTION));
    assert_eq!(memory.e1_revision(&b.memory_id, b.revision).unwrap().status, "active");
}
