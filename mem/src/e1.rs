//! Confirmed E1 answer-form rules inside the existing SQLite authority.
//!
//! `NoProject` is not global memory and is not written into `memories`, whose
//! scope check cannot represent it. Project and global recall stay unchanged.
//! Receipt, revision, basis and outbox rows share one immediate transaction.

use crate::model::*;
use crate::{MemError, Result, new_id, now_ms, sha256_hex};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use std::collections::BTreeMap;

const FIELD_MAX: usize = 500;
const EXCEPTION_LIMIT: usize = 8;
const RULE_MEMO_MAX: usize = 1200;
const PACKET_MEMO_MAX: usize = 2000;
const USER_TEXT_MAX: usize = 4000;

struct Normalized {
    event_id: String,
    owner_id: String,
    cwd: String,
    scope: E1Scope,
    origin_id: String,
    session_id: String,
    /// Admission ticket for a new commit. Exact replay does not read it.
    attempt_id: String,
    owner_epoch: i64,
    client_generation: i64,
    context_generation: i64,
    user_text: String,
    change: E1RuleChange,
}

struct StoredReceipt {
    hash: String,
    receipt: E1RuleReceipt,
}

#[allow(dead_code)]
struct RuleRow {
    memory_id: String,
    revision: i64,
    owner_id: String,
    visibility: String,
    project_id: Option<String>,
    status: String,
    instruction: String,
    condition: String,
    exceptions_json: String,
    source_id: String,
    origin_id: String,
    event_id: String,
    previous_revision: Option<i64>,
}

struct OutboxRow {
    memory_id: String,
    revision: i64,
    ack_state: String,
}

fn unknown_authority() -> MemError {
    MemError::Invalid("authority: withdrawal actuality is unknown".into())
}

fn fit_generation(value: u64) -> Result<i64> {
    i64::try_from(value).map_err(|_| {
        MemError::Invalid("generation does not fit the authority record".into())
    })
}

fn require_token(value: &str, what: &str) -> Result<String> {
    let value = value.trim();
    if value.is_empty() || value.chars().any(char::is_whitespace) || value.chars().count() > 200 {
        return Err(MemError::Invalid(format!(
            "{what} is empty, too long, or contains whitespace"
        )));
    }
    Ok(value.to_string())
}

fn reject_altered(text: &str, what: &str) -> Result<()> {
    let (_redacted, secret, private_home) = crate::redact_secrets(text);
    if secret || private_home {
        return Err(MemError::Skipped(format!(
            "{what} was not stored intact"
        )));
    }
    Ok(())
}

fn require_field(text: &str, what: &str) -> Result<String> {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > FIELD_MAX {
        return Err(MemError::Invalid(format!(
            "{what} is empty or exceeds {FIELD_MAX} characters"
        )));
    }
    if text.chars().any(|ch| ch == '\0' || (ch.is_control() && ch != '\n' && ch != '\t')) {
        return Err(MemError::Invalid(format!(
            "{what} contains a control character"
        )));
    }
    reject_altered(text, what)?;
    Ok(text.to_string())
}

fn event_kind(change: &E1RuleChange) -> &'static str {
    match change {
        E1RuleChange::Confirm { .. } => "confirm",
        E1RuleChange::Correct { .. } => "correct",
        E1RuleChange::Withdraw { .. } => "withdraw",
    }
}

fn check_event_id(origin: &str, kind: &str, event_id: &str) -> Result<()> {
    let exact = format!("{origin}/{kind}");
    let prefixed = format!("{origin}/{kind}/");
    let ok = event_id == exact
        || (event_id.starts_with(&prefixed) && event_id.len() > prefixed.len());
    if !ok || event_id.chars().count() > 300 {
        return Err(MemError::Invalid(format!(
            "event_id must be {origin}/{kind} or {origin}/{kind}/{{stable}}"
        )));
    }
    Ok(())
}

fn scope_db(scope: &E1Scope) -> Result<(&'static str, Option<String>)> {
    match scope {
        E1Scope::NoProject => Ok(("noproject", None)),
        E1Scope::Project { project_id } => Ok(("project", Some(require_token(project_id, "project_id")?))),
    }
}

fn scope_from(visibility: &str, project_id: Option<String>) -> Result<E1Scope> {
    match (visibility, project_id) {
        ("noproject", None) => Ok(E1Scope::NoProject),
        ("project", Some(project_id)) => Ok(E1Scope::Project { project_id }),
        _ => Err(MemError::Invalid("stored rule visibility is invalid".into())),
    }
}

fn normalize(command: &E1RuleCommand) -> Result<Normalized> {
    let owner_id = require_token(&command.context.owner_id, "owner_id")?;
    let origin_id = require_token(&command.context.turn.origin_id, "origin_id")?;
    if origin_id.contains('/') {
        return Err(MemError::Invalid("origin_id must not contain '/'".into()));
    }
    let session_id = require_token(&command.context.turn.session_id, "session_id")?;
    let attempt_id = require_token(&command.context.turn.attempt_id, "attempt_id")?;
    let event_id = command.event_id.trim();
    check_event_id(&origin_id, event_kind(&command.change), event_id)?;
    if !command.context.cwd.is_absolute() {
        return Err(MemError::Invalid("cwd must be a canonical absolute path".into()));
    }
    let cwd = command.context.cwd.to_string_lossy().to_string();
    if cwd.trim().is_empty() || cwd.chars().count() > 1024 {
        return Err(MemError::Invalid("cwd is empty or too long".into()));
    }
    reject_altered(&cwd, "cwd")?;
    let user_text = command.user_text.trim();
    if user_text.is_empty() || user_text.chars().count() > USER_TEXT_MAX {
        return Err(MemError::Invalid("user_text is empty or too long".into()));
    }
    if user_text.starts_with("MEMORY REFERENCE DATA") || user_text.starts_with("[Fractal memory") {
        return Err(MemError::Skipped("retrieved memory text is not a user rule".into()));
    }
    reject_altered(user_text, "user_text")?;
    let _ = scope_db(&command.context.scope)?;
    let change = match &command.change {
        E1RuleChange::Confirm { rule } => {
            if rule.exceptions.len() > EXCEPTION_LIMIT {
                return Err(MemError::Invalid(format!(
                    "a rule may carry at most {EXCEPTION_LIMIT} exceptions"
                )));
            }
            let mut exceptions = Vec::with_capacity(rule.exceptions.len());
            for (index, exception) in rule.exceptions.iter().enumerate() {
                exceptions.push(require_field(exception, &format!("exception {}", index + 1))?);
            }
            E1RuleChange::Confirm {
                rule: E1RuleText {
                    instruction: require_field(&rule.instruction, "instruction")?,
                    condition: require_field(&rule.condition, "condition")?,
                    exceptions,
                },
            }
        }
        E1RuleChange::Correct { target, instruction } => E1RuleChange::Correct {
            target: target.clone(),
            instruction: require_field(instruction, "instruction")?,
        },
        E1RuleChange::Withdraw { target } => E1RuleChange::Withdraw { target: target.clone() },
    };
    Ok(Normalized {
        event_id: event_id.to_string(),
        owner_id,
        cwd,
        scope: command.context.scope.clone(),
        origin_id,
        session_id,
        attempt_id,
        owner_epoch: fit_generation(command.context.turn.owner_epoch)?,
        client_generation: fit_generation(command.context.turn.client_generation)?,
        context_generation: fit_generation(command.context.turn.context_generation)?,
        user_text: user_text.to_string(),
        change,
    })
}

/// Event identity is the normalized content, source, owner and scope.
/// Generation and attempt admit a new operation; they are not part of a replay.
fn payload_hash(command: &Normalized) -> Result<String> {
    let canon = serde_json::json!({
        "change": command.change,
        "cwd": command.cwd,
        "event_id": command.event_id,
        "origin_id": command.origin_id,
        "owner_id": command.owner_id,
        "scope": command.scope,
        "user_text": command.user_text,
    });
    Ok(sha256_hex(serde_json::to_string(&canon)?.as_bytes()))
}

fn withdrawals_known(conn: &Connection) -> Result<bool> {
    let value: Option<i64> = conn
        .query_row(
            "SELECT withdrawals_known FROM e1_authority WHERE id=1",
            [],
            |row| row.get(0),
        )
        .optional()?;
    Ok(value == Some(1))
}

fn event_uid(owner: &str, event_id: &str) -> String {
    sha256_hex(format!("{owner}\0{event_id}").as_bytes())
}

fn basis_key(uid: &str) -> String {
    sha256_hex(format!("basis\0{uid}").as_bytes())
}

fn load_receipt(conn: &Connection, event_id: &str) -> Result<Option<StoredReceipt>> {
    let row: Option<(String, String, i64, String, String, Option<String>, Option<i64>, Option<String>)> = conn
        .query_row(
            "SELECT payload_sha256, memory_id, revision, source_id, status, \
             previous_memory_id, previous_revision, previous_source_id \
             FROM e1_receipts WHERE event_id=?1",
            [event_id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                ))
            },
        )
        .optional()?;
    let Some((hash, memory_id, revision, source_id, status, previous_memory, previous_revision, previous_source)) = row else {
        return Ok(None);
    };
    let previous = match (previous_source, previous_memory, previous_revision) {
        (Some(source_id), Some(memory_id), Some(revision)) => Some(E1Revision {
            source_id,
            memory_id,
            revision,
        }),
        (None, None, None) => None,
        _ => return Err(MemError::Invalid("stored receipt previous link is incomplete".into())),
    };
    Ok(Some(StoredReceipt {
        hash,
        receipt: E1RuleReceipt {
            event_id: event_id.to_string(),
            revision: E1Revision { source_id, memory_id, revision },
            status,
            previous,
        },
    }))
}

fn replay_or_conflict(existing: &StoredReceipt, hash: &str) -> Result<E1RuleReceipt> {
    if existing.hash == hash {
        Ok(existing.receipt.clone())
    } else {
        Err(MemError::Invalid(format!(
            "conflict: event {} already committed with a different payload",
            existing.receipt.event_id
        )))
    }
}

fn row_from(row: &rusqlite::Row<'_>) -> rusqlite::Result<RuleRow> {
    Ok(RuleRow {
        memory_id: row.get(0)?,
        revision: row.get(1)?,
        owner_id: row.get(2)?,
        visibility: row.get(3)?,
        project_id: row.get(4)?,
        status: row.get(5)?,
        instruction: row.get(6)?,
        condition: row.get(7)?,
        exceptions_json: row.get(8)?,
        source_id: row.get(9)?,
        origin_id: row.get(10)?,
        event_id: row.get(11)?,
        previous_revision: row.get(12)?,
    })
}

const RULE_COLUMNS: &str = "memory_id, revision, owner_id, visibility, project_id, status, \
     instruction, condition, exceptions_json, source_id, origin_id, event_id, previous_revision";

fn load_rule(conn: &Connection, memory_id: &str, revision: i64) -> Result<RuleRow> {
    conn.query_row(
        &format!("SELECT {RULE_COLUMNS} FROM e1_rule_revisions WHERE memory_id=?1 AND revision=?2"),
        params![memory_id, revision],
        row_from,
    )
    .optional()?
    .ok_or_else(|| MemError::NotFound {
        entity: "e1_rule",
        id: format!("{memory_id}/{revision}"),
    })
}

fn require_current_target(row: &RuleRow, target: &E1Revision, command: &Normalized) -> Result<()> {
    if row.memory_id != target.memory_id || row.revision != target.revision || row.source_id != target.source_id {
        return Err(MemError::Invalid("stale: target revision does not match the stored rule".into()));
    }
    if row.status != "active" {
        return Err(MemError::Invalid(format!(
            "stale: target revision is {}",
            row.status
        )));
    }
    if row.owner_id != command.owner_id || scope_from(&row.visibility, row.project_id.clone())? != command.scope {
        return Err(MemError::Invalid(
            "recipient: the rule belongs to another owner or visibility".into(),
        ));
    }
    Ok(())
}

fn insert_source(tx: &Transaction<'_>, source_id: &str, command: &Normalized, now: i64) -> Result<()> {
    tx.execute(
        "INSERT INTO e1_sources(source_id, owner_id, origin_id, event_id, cwd, user_text, created_at) \
         VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![source_id, command.owner_id, command.origin_id, command.event_id, command.cwd, command.user_text, now],
    )?;
    Ok(())
}

fn insert_basis(tx: &Transaction<'_>, memory_id: &str, revision: i64, command: &Normalized) -> Result<()> {
    let uid = event_uid(&command.owner_id, &command.event_id);
    tx.execute(
        "INSERT OR IGNORE INTO e1_bases(memory_id, revision, basis_id, event_uid, label) VALUES(?1,?2,?3,?4,'command')",
        params![memory_id, revision, basis_key(&uid), uid],
    )?;
    Ok(())
}

fn copy_bases(tx: &Transaction<'_>, memory_id: &str, from_revision: i64, to_revision: i64) -> Result<()> {
    tx.execute(
        "INSERT OR IGNORE INTO e1_bases(memory_id, revision, basis_id, event_uid, label) \
         SELECT memory_id, ?3, basis_id, event_uid, label FROM e1_bases \
         WHERE memory_id=?1 AND revision=?2",
        params![memory_id, from_revision, to_revision],
    )?;
    Ok(())
}

fn insert_revision(
    tx: &Transaction<'_>,
    command: &Normalized,
    memory_id: &str,
    revision: i64,
    source_id: &str,
    status: &str,
    instruction: &str,
    condition: &str,
    exceptions_json: &str,
    previous_revision: Option<i64>,
    now: i64,
) -> Result<()> {
    let (visibility, project_id) = scope_db(&command.scope)?;
    tx.execute(
        "INSERT INTO e1_rule_revisions(memory_id, revision, owner_id, visibility, project_id, status, \
         instruction, condition, exceptions_json, source_id, origin_id, event_id, previous_revision, created_at) \
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
        params![
            memory_id,
            revision,
            command.owner_id,
            visibility,
            project_id,
            status,
            instruction,
            condition,
            exceptions_json,
            source_id,
            command.origin_id,
            command.event_id,
            previous_revision,
            now
        ],
    )?;
    Ok(())
}

fn supersede(tx: &Transaction<'_>, memory_id: &str, revision: i64) -> Result<()> {
    let changed = tx.execute(
        "UPDATE e1_rule_revisions SET status='superseded' \
         WHERE memory_id=?1 AND revision=?2 AND status='active'",
        params![memory_id, revision],
    )?;
    if changed != 1 {
        return Err(MemError::Invalid("stale: the active revision changed before commit".into()));
    }
    Ok(())
}

fn insert_commit(
    tx: &Transaction<'_>,
    command: &Normalized,
    hash: &str,
    memory_id: &str,
    revision: i64,
    source_id: &str,
    status: &str,
    kind: &str,
    previous: Option<&E1Revision>,
    now: i64,
) -> Result<E1RuleReceipt> {
    tx.execute(
        "INSERT INTO e1_receipts(event_id, payload_sha256, memory_id, revision, source_id, status, \
         previous_memory_id, previous_revision, previous_source_id, owner_id, created_at) \
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
        params![
            command.event_id,
            hash,
            memory_id,
            revision,
            source_id,
            status,
            previous.map(|item| item.memory_id.as_str()),
            previous.map(|item| item.revision),
            previous.map(|item| item.source_id.as_str()),
            command.owner_id,
            now
        ],
    )?;
    tx.execute(
        "INSERT INTO e1_outbox(event_id, memory_id, revision, kind, payload_sha256, created_at, ack_state, acked_at) \
         VALUES(?1,?2,?3,?4,?5,?6,'possibly-submitted',NULL)",
        params![command.event_id, memory_id, revision, kind, hash, now],
    )?;
    Ok(E1RuleReceipt {
        event_id: command.event_id.clone(),
        revision: E1Revision {
            source_id: source_id.to_string(),
            memory_id: memory_id.to_string(),
            revision,
        },
        status: status.to_string(),
        previous: previous.cloned(),
    })
}

fn apply(tx: &Transaction<'_>, command: &Normalized, hash: &str, now: i64) -> Result<E1RuleReceipt> {
    match &command.change {
        E1RuleChange::Confirm { rule } => {
            let memory_id = new_id("m");
            let source_id = new_id("src");
            let exceptions_json = serde_json::to_string(&rule.exceptions)?;
            insert_source(tx, &source_id, command, now)?;
            insert_revision(
                tx,
                command,
                &memory_id,
                1,
                &source_id,
                "active",
                &rule.instruction,
                &rule.condition,
                &exceptions_json,
                None,
                now,
            )?;
            insert_basis(tx, &memory_id, 1, command)?;
            insert_commit(tx, command, hash, &memory_id, 1, &source_id, "committed", "committed", None, now)
        }
        E1RuleChange::Correct { target, instruction } => {
            let current = load_rule(tx, &target.memory_id, target.revision)?;
            require_current_target(&current, target, command)?;
            let source_id = new_id("src");
            let next = current.revision + 1;
            supersede(tx, &current.memory_id, current.revision)?;
            insert_source(tx, &source_id, command, now)?;
            insert_revision(
                tx,
                command,
                &current.memory_id,
                next,
                &source_id,
                "active",
                instruction,
                &current.condition,
                &current.exceptions_json,
                Some(current.revision),
                now,
            )?;
            copy_bases(tx, &current.memory_id, current.revision, next)?;
            insert_basis(tx, &current.memory_id, next, command)?;
            let previous = E1Revision {
                source_id: current.source_id,
                memory_id: current.memory_id.clone(),
                revision: current.revision,
            };
            insert_commit(
                tx,
                command,
                hash,
                &current.memory_id,
                next,
                &source_id,
                "committed",
                "committed",
                Some(&previous),
                now,
            )
        }
        E1RuleChange::Withdraw { target } => {
            let current = load_rule(tx, &target.memory_id, target.revision)?;
            require_current_target(&current, target, command)?;
            let source_id = new_id("src");
            let next = current.revision + 1;
            supersede(tx, &current.memory_id, current.revision)?;
            insert_source(tx, &source_id, command, now)?;
            insert_revision(
                tx,
                command,
                &current.memory_id,
                next,
                &source_id,
                "withdrawn",
                &current.instruction,
                &current.condition,
                &current.exceptions_json,
                Some(current.revision),
                now,
            )?;
            copy_bases(tx, &current.memory_id, current.revision, next)?;
            insert_basis(tx, &current.memory_id, next, command)?;
            tx.execute(
                "UPDATE e1_authority SET withdrawal_epoch=withdrawal_epoch+1 WHERE id=1",
                [],
            )?;
            let previous = E1Revision {
                source_id: current.source_id,
                memory_id: current.memory_id.clone(),
                revision: current.revision,
            };
            insert_commit(
                tx,
                command,
                hash,
                &current.memory_id,
                next,
                &source_id,
                "withdrawn",
                "withdrawn",
                Some(&previous),
                now,
            )
        }
    }
}

fn memo_envelope_skips(rows: &[RuleRow]) -> Result<bool> {
    let mut used = 0usize;
    let mut kept = 0usize;
    for row in rows {
        let exceptions = exceptions_of(&row.exceptions_json)?;
        let len = render_rule(&row.instruction, &row.condition, &exceptions).chars().count();
        if len > RULE_MEMO_MAX {
            return Ok(true);
        }
        let extra = len + if kept == 0 { 0 } else { 2 };
        if used + extra > PACKET_MEMO_MAX {
            return Ok(true);
        }
        used += extra;
        kept += 1;
    }
    Ok(false)
}

fn match_rule_content(rules: &[E1RuleCandidate], content: Option<&str>) -> E1WithdrawMatch {
    let Some(content) = content.map(str::trim).filter(|value| !value.is_empty()) else {
        return E1WithdrawMatch::None;
    };
    let mut found = None;
    for rule in rules {
        if !rule.instruction.contains(content) && !rule.condition.contains(content) {
            continue;
        }
        if found.is_some() {
            return E1WithdrawMatch::Ambiguous;
        }
        found = Some(rule.revision.clone());
    }
    match found {
        Some(revision) => E1WithdrawMatch::Unique(revision),
        None => E1WithdrawMatch::None,
    }
}

fn render_rule(instruction: &str, condition: &str, exceptions: &[String]) -> String {
    let mut text = format!("Инструкция: {instruction}\nУсловие: {condition}\nИсключения:");
    if exceptions.is_empty() {
        text.push_str(" нет");
    } else {
        for exception in exceptions {
            text.push_str("\n- ");
            text.push_str(exception);
        }
    }
    text
}

fn exceptions_of(json: &str) -> Result<Vec<String>> {
    Ok(serde_json::from_str(json)?)
}

/// Approved heading sentence, or the addressed condition for every other rule.
/// The heading sentence is not a search key and is not reused for a tail rule.
fn render_withdrawal_mark(condition: &str, retired_revision: i64) -> String {
    if condition == "внутрикомандная сводка" {
        return E1_WITHDRAWAL_MARK_TEXT.to_string();
    }
    format!(
        "Прежнее требование для условия «{condition}», редакция {retired_revision}, отозвано. Форму ответа определяй по текущей задаче."
    )
}

/// Address is the delivered revision number. Meaning is the current instruction.
/// The stored condition is repeated and is not replaced by a natural phrase.
fn render_addressed_correction(delivered: &E1Revision, current: &RuleRow) -> String {
    format!(
        "Поправка к полученной редакции {revision} правила «{condition}»: {instruction}. Условие сохранено.",
        revision = delivered.revision,
        condition = current.condition,
        instruction = current.instruction,
    )
}

fn native_delivered(
    conn: &Connection,
    owner_id: &str,
    visibility: &str,
    project_id: Option<&str>,
    session_id: &str,
    thread_id: &str,
) -> Result<Vec<E1Revision>> {
    let mut stmt = conn.prepare(
        "SELECT revisions_json FROM e1_native_deliveries \
         WHERE owner_id=?1 AND visibility=?2 AND session_id=?3 AND thread_id=?4 AND project_id IS ?5",
    )?;
    let rows = stmt.query_map(
        params![owner_id, visibility, session_id, thread_id, project_id],
        |row| row.get::<_, String>(0),
    )?;
    let mut delivered = Vec::new();
    for row in rows {
        let mut revisions: Vec<E1Revision> = serde_json::from_str(&row?)?;
        delivered.append(&mut revisions);
    }
    Ok(delivered)
}

fn latest_receipts(delivered: &[E1Revision]) -> Result<BTreeMap<String, E1Revision>> {
    let mut latest: BTreeMap<String, E1Revision> = BTreeMap::new();
    for revision in delivered {
        if let Some(held) = latest.get(&revision.memory_id) {
            if held.revision == revision.revision && held != revision {
                return Err(MemError::Invalid(
                    "ambiguous origin: one delivered revision has two sources".into(),
                ));
            }
            if held.revision > revision.revision {
                continue;
            }
        }
        latest.insert(revision.memory_id.clone(), revision.clone());
    }
    Ok(latest)
}

fn active_row(conn: &Connection, memory_id: &str) -> Result<Option<RuleRow>> {
    conn.query_row(
        &format!(
            "SELECT {RULE_COLUMNS} FROM e1_rule_revisions WHERE memory_id=?1 AND status='active'"
        ),
        [memory_id],
        row_from,
    )
    .optional()
    .map_err(Into::into)
}

fn ancestor(conn: &Connection, active: &RuleRow, held: &E1Revision) -> Result<bool> {
    let mut revision = active.previous_revision;
    let mut guard = 0u32;
    while let Some(previous) = revision {
        guard += 1;
        if guard > 64 {
            return Err(MemError::Invalid("stale: revision chain is too deep".into()));
        }
        let row = load_rule(conn, &active.memory_id, previous)?;
        if row.memory_id == held.memory_id
            && row.revision == held.revision
            && row.source_id == held.source_id
        {
            return Ok(true);
        }
        revision = row.previous_revision;
    }
    Ok(false)
}

fn correction_from(conn: &Connection, held: &E1Revision) -> Result<Option<E1AddressedCorrection>> {
    let held_row = match load_rule(conn, &held.memory_id, held.revision) {
        Ok(row) => row,
        Err(MemError::NotFound { .. }) => return Ok(None),
        Err(error) => return Err(error),
    };
    if held_row.source_id != held.source_id {
        return Ok(None);
    }
    let Some(active) = active_row(conn, &held.memory_id)? else {
        return Ok(None);
    };
    if active.revision == held.revision && active.source_id == held.source_id {
        return Ok(None);
    }
    if !ancestor(conn, &active, held)? {
        return Ok(None);
    }
    Ok(Some(E1AddressedCorrection {
        event_id: active.event_id.clone(),
        delivered: held.clone(),
        current: E1Revision {
            source_id: active.source_id.clone(),
            memory_id: active.memory_id.clone(),
            revision: active.revision,
        },
        condition: active.condition.clone(),
        instruction: active.instruction.clone(),
        text: render_addressed_correction(held, &active),
    }))
}

fn due_corrections(
    conn: &Connection,
    owner_id: &str,
    visibility: &str,
    project_id: Option<&str>,
    session_id: &str,
    thread_id: &str,
) -> Result<Vec<E1AddressedCorrection>> {
    let delivered = native_delivered(conn, owner_id, visibility, project_id, session_id, thread_id)?;
    let latest = latest_receipts(&delivered)?;
    let mut due = Vec::new();
    for held in latest.values() {
        if let Some(correction) = correction_from(conn, held)? {
            due.push(correction);
        }
    }
    due.sort_by(|left, right| left.delivered.memory_id.cmp(&right.delivered.memory_id));
    Ok(due)
}

fn expected_correction(
    conn: &Connection,
    owner_id: &str,
    visibility: &str,
    project_id: Option<&str>,
    session_id: &str,
    thread_id: &str,
    scope: &E1Scope,
    expected: &E1Revision,
) -> Result<Vec<E1AddressedCorrection>> {
    let row = match load_rule(conn, &expected.memory_id, expected.revision) {
        Ok(row) => row,
        Err(MemError::NotFound { .. }) => {
            return Err(MemError::Invalid(
                "stale: expected revision is not the stored rule".into(),
            ));
        }
        Err(error) => return Err(error),
    };
    if row.source_id != expected.source_id {
        return Err(MemError::Invalid(
            "stale: expected revision does not match the stored rule".into(),
        ));
    }
    if row.owner_id != owner_id || scope_from(&row.visibility, row.project_id.clone())? != *scope {
        return Err(MemError::Invalid(
            "foreign origin: expected revision belongs to another owner or visibility".into(),
        ));
    }
    let delivered = native_delivered(conn, owner_id, visibility, project_id, session_id, thread_id)?;
    if !delivered.iter().any(|item| item == expected) {
        return Err(MemError::Invalid(
            "stale: expected revision was not delivered to this recipient".into(),
        ));
    }
    let latest = latest_receipts(&delivered)?;
    if latest.get(&expected.memory_id) != Some(expected) {
        return Err(MemError::Invalid(
            "stale: expected revision is not this recipient's latest receipt".into(),
        ));
    }
    match correction_from(conn, expected)? {
        Some(correction) => Ok(vec![correction]),
        None => Err(MemError::Invalid(
            "stale: expected revision is not a due correction".into(),
        )),
    }
}

fn join_prefix_and_rules(corrections: &[&str], rules: &str) -> String {
    if corrections.is_empty() {
        return rules.to_string();
    }
    let mut text = corrections.join("\n\n");
    if !rules.is_empty() {
        text.push_str("\n\n");
        text.push_str(rules);
    }
    text
}

/// Rules keep the existing envelope. A correction is added only while the
/// whole memo still fits, so an independent rule is not dropped to make room.
fn compose_delivery_text(correction_texts: &[&str], rules: &str) -> String {
    let mut chosen: Vec<&str> = Vec::new();
    for text in correction_texts {
        let mut trial = chosen.clone();
        trial.push(text);
        if join_prefix_and_rules(&trial, rules).chars().count() > PACKET_MEMO_MAX {
            break;
        }
        chosen.push(text);
    }
    join_prefix_and_rules(&chosen, rules)
}

fn correction_texts_for(
    conn: &Connection,
    owner_id: &str,
    scope: &E1Scope,
    session_id: &str,
    thread_id: &str,
    included: &[E1Revision],
) -> Result<Vec<String>> {
    if thread_id.is_empty() {
        return Ok(Vec::new());
    }
    let (visibility, project_id) = scope_db(scope)?;
    let due = due_corrections(
        conn,
        owner_id,
        visibility,
        project_id.as_deref(),
        session_id,
        thread_id,
    )?;
    let included_ids: BTreeMap<&str, ()> = included
        .iter()
        .map(|item| (item.memory_id.as_str(), ()))
        .collect();
    Ok(due
        .into_iter()
        .filter(|item| included_ids.contains_key(item.current.memory_id.as_str()))
        .map(|item| item.text)
        .collect())
}

fn generation_of(turn: &E1TurnIdentity) -> Result<(i64, i64, i64)> {
    Ok((
        fit_generation(turn.owner_epoch)?,
        fit_generation(turn.client_generation)?,
        fit_generation(turn.context_generation)?,
    ))
}

fn fence_blocks(conn: &Connection, owner_id: &str, session_id: &str, triple: (i64, i64, i64)) -> Result<()> {
    let stored: Option<(i64, i64, i64)> = conn
        .query_row(
            "SELECT owner_epoch, client_generation, context_generation FROM e1_fences \
             WHERE owner_id=?1 AND session_id=?2",
            params![owner_id, session_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    if let Some(fence) = stored {
        if triple < fence {
            return Err(MemError::Invalid(
                "fence: generation is older than the local cutoff".into(),
            ));
        }
    }
    Ok(())
}

fn require_native<'a>(context: &'a E1Context) -> Result<&'a E1NativeBinding> {
    let Some(native) = context.native.as_ref() else {
        return Err(MemError::Invalid("native binding is required".into()));
    };
    for (value, name) in [
        (native.adapter.as_str(), "adapter"),
        (native.connection_id.as_str(), "connection_id"),
        (native.thread_id.as_str(), "thread_id"),
    ] {
        if value.trim().is_empty() {
            return Err(MemError::Invalid(format!("native binding is missing {name}")));
        }
    }
    Ok(native)
}

fn packet_hash(packet: &E1Packet) -> Result<String> {
    let mut revisions = packet.revisions.clone();
    revisions.sort_by(|left, right| {
        left.memory_id.cmp(&right.memory_id).then(left.revision.cmp(&right.revision))
    });
    let canon = serde_json::json!({
        "owner_id": packet.owner_id,
        "packet_id": packet.packet_id,
        "revisions": revisions,
        "text": packet.text,
        "visibility": packet.visibility,
    });
    Ok(sha256_hex(serde_json::to_string(&canon)?.as_bytes()))
}

fn ready_text(
    conn: &Connection,
    listed: &[E1Revision],
    owner_id: &str,
    scope: &E1Scope,
    session_id: &str,
    thread_id: &str,
) -> Result<String> {
    let mut rows = Vec::with_capacity(listed.len());
    for revision in listed {
        let row = match load_rule(conn, &revision.memory_id, revision.revision) {
            Ok(row) => row,
            Err(MemError::NotFound { .. }) => {
                return Err(MemError::Invalid(
                    "stale: packet revision is not the stored rule".into(),
                ));
            }
            Err(error) => return Err(error),
        };
        if row.status != "active" || row.source_id != revision.source_id {
            return Err(MemError::Invalid(
                "stale: packet revision is not the active rule".into(),
            ));
        }
        if row.owner_id != owner_id || scope_from(&row.visibility, row.project_id.clone())? != *scope {
            return Err(MemError::Invalid(
                "recipient: packet rule belongs to another owner or visibility".into(),
            ));
        }
        let created_at: i64 = conn.query_row(
            "SELECT created_at FROM e1_rule_revisions WHERE memory_id=?1 AND revision=?2",
            params![row.memory_id, row.revision],
            |record| record.get(0),
        )?;
        rows.push((created_at, row));
    }
    rows.sort_by(|left, right| {
        right.0.cmp(&left.0).then_with(|| left.1.memory_id.cmp(&right.1.memory_id))
    });
    let mut parts = Vec::with_capacity(rows.len());
    for (_, row) in &rows {
        parts.push(render_rule(
            &row.instruction,
            &row.condition,
            &exceptions_of(&row.exceptions_json)?,
        ));
    }
    let rules = parts.join("\n\n");
    let prefix = correction_texts_for(conn, owner_id, scope, session_id, thread_id, listed)?;
    let borrowed: Vec<&str> = prefix.iter().map(String::as_str).collect();
    Ok(compose_delivery_text(&borrowed, &rules))
}

struct StoredAdmit {
    payload_sha256: String,
    owner_id: String,
    owner_epoch: i64,
    client_generation: i64,
    context_generation: i64,
    thread_id: String,
    connection_id: String,
    packet_text: String,
}

fn admit_tx(
    tx: &Transaction<'_>,
    owner_id: &str,
    session_id: &str,
    attempt_id: &str,
    thread_id: &str,
    connection_id: &str,
    triple: (i64, i64, i64),
    scope: &E1Scope,
    packet_id: &str,
    packet_text: &str,
    hash: &str,
    revisions_json: &str,
    listed: &[E1Revision],
    now: i64,
) -> Result<()> {
    if !withdrawals_known(tx)? {
        return Err(unknown_authority());
    }
    fence_blocks(tx, owner_id, session_id, triple)?;
    let ready = ready_text(tx, listed, owner_id, scope, session_id, thread_id)?;
    if ready.as_bytes() != packet_text.as_bytes() {
        return Err(MemError::Invalid(
            "packet text does not match the ready revisions".into(),
        ));
    }
    let existing: Option<StoredAdmit> = tx
        .query_row(
            "SELECT payload_sha256, owner_id, owner_epoch, client_generation, context_generation, \
             thread_id, connection_id, packet_text FROM e1_delivery_admits WHERE attempt_id=?1",
            [attempt_id],
            |row| {
                Ok(StoredAdmit {
                    payload_sha256: row.get(0)?,
                    owner_id: row.get(1)?,
                    owner_epoch: row.get(2)?,
                    client_generation: row.get(3)?,
                    context_generation: row.get(4)?,
                    thread_id: row.get(5)?,
                    connection_id: row.get(6)?,
                    packet_text: row.get(7)?,
                })
            },
        )
        .optional()?;
    if let Some(existing) = existing {
        let same = existing.payload_sha256 == hash
            && existing.owner_id == owner_id
            && existing.owner_epoch == triple.0
            && existing.client_generation == triple.1
            && existing.context_generation == triple.2
            && existing.thread_id == thread_id
            && existing.connection_id == connection_id
            && existing.packet_text.as_bytes() == packet_text.as_bytes();
        if same {
            return Ok(());
        }
        return Err(MemError::Invalid(
            "conflict: attempt is bound to another native recipient".into(),
        ));
    }
    tx.execute(
        "INSERT INTO e1_delivery_admits(attempt_id, packet_id, payload_sha256, owner_id, \
         owner_epoch, client_generation, context_generation, thread_id, connection_id, \
         revisions_json, packet_text, ground, created_at) \
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
        params![
            attempt_id,
            packet_id,
            hash,
            owner_id,
            triple.0,
            triple.1,
            triple.2,
            thread_id,
            connection_id,
            revisions_json,
            packet_text,
            E1_LOCAL_ADMIT_GROUND,
            now
        ],
    )?;
    Ok(())
}

fn active_is(conn: &Connection, memory_id: &str, revision: i64) -> Result<bool> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM e1_rule_revisions WHERE memory_id=?1 AND revision=?2 AND status='active'",
            params![memory_id, revision],
            |row| row.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

impl super::Memory {
    pub fn e1_rule(&mut self, command: &E1RuleCommand) -> Result<E1RuleReceipt> {
        let normalized = normalize(command)?;
        let hash = payload_hash(&normalized)?;
        if let Some(existing) = load_receipt(&self.conn, &normalized.event_id)? {
            return replay_or_conflict(&existing, &hash);
        }
        let raise_fence = self.failpoint.as_deref() == Some("e1_fence_before_rule_commit");
        let lose_authority = self.failpoint.as_deref() == Some("e1_withdrawals_before_rule_commit");
        let fail = self.failpoint.as_deref() == Some("e1_before_commit");
        let now = now_ms();
        let triple = (
            normalized.owner_epoch,
            normalized.client_generation,
            normalized.context_generation,
        );
        self.write_tx(move |tx| {
            if let Some(existing) = load_receipt(tx, &normalized.event_id)? {
                return replay_or_conflict(&existing, &hash);
            }
            if raise_fence {
                tx.execute(
                    "INSERT INTO e1_fences(owner_id, session_id, owner_epoch, client_generation, context_generation) \
                     VALUES(?1,?2,?3,?4,?5) \
                     ON CONFLICT(owner_id, session_id) DO UPDATE SET \
                       owner_epoch=excluded.owner_epoch, \
                       client_generation=excluded.client_generation, \
                       context_generation=excluded.context_generation",
                    params![
                        normalized.owner_id,
                        normalized.session_id,
                        triple.0,
                        triple.1.saturating_add(1),
                        triple.2
                    ],
                )?;
            }
            if lose_authority {
                tx.execute(
                    "UPDATE e1_authority SET withdrawals_known=0, reason='injected before rule commit' WHERE id=1",
                    [],
                )?;
            }
            if normalized.attempt_id.is_empty() {
                return Err(MemError::Invalid("attempt_id is empty".into()));
            }
            if !withdrawals_known(tx)? {
                return Err(unknown_authority());
            }
            fence_blocks(tx, &normalized.owner_id, &normalized.session_id, triple)?;
            let receipt = apply(tx, &normalized, &hash, now)?;
            if fail {
                return Err(MemError::Invalid(
                    "injected failure: e1_before_commit".into(),
                ));
            }
            Ok(receipt)
        })
    }

    pub fn e1_prepare(&mut self, context: &E1Context) -> Result<Option<E1Packet>> {
        if !withdrawals_known(&self.conn)? {
            return Err(unknown_authority());
        }
        let owner_id = require_token(&context.owner_id, "owner_id")?;
        let (visibility, project_id) = scope_db(&context.scope)?;
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {RULE_COLUMNS} FROM e1_rule_revisions \
             WHERE owner_id=?1 AND status='active' AND visibility=?2 AND project_id IS ?3 \
             ORDER BY created_at DESC, memory_id ASC"
        ))?;
        let rows = stmt.query_map(params![owner_id, visibility, project_id], row_from)?;
        let mut parts = Vec::new();
        let mut revisions = Vec::new();
        let mut used = 0usize;
        for row in rows {
            let row = row?;
            let exceptions = exceptions_of(&row.exceptions_json)?;
            let text = render_rule(&row.instruction, &row.condition, &exceptions);
            if text.chars().count() > RULE_MEMO_MAX {
                continue;
            }
            let extra = text.chars().count() + if parts.is_empty() { 0 } else { 2 };
            if used + extra > PACKET_MEMO_MAX {
                continue;
            }
            used += extra;
            parts.push(text);
            revisions.push(E1Revision {
                source_id: row.source_id,
                memory_id: row.memory_id,
                revision: row.revision,
            });
        }
        if parts.is_empty() {
            return Ok(None);
        }
        let rules = parts.join("\n\n");
        let prefix = match context.native.as_ref() {
            Some(native) if !native.thread_id.trim().is_empty() => {
                let session_id = require_token(&context.turn.session_id, "session_id")?;
                correction_texts_for(
                    &self.conn,
                    &owner_id,
                    &context.scope,
                    &session_id,
                    native.thread_id.trim(),
                    &revisions,
                )?
            }
            _ => Vec::new(),
        };
        let borrowed: Vec<&str> = prefix.iter().map(String::as_str).collect();
        let text = compose_delivery_text(&borrowed, &rules);
        revisions.sort_by(|left, right| left.memory_id.cmp(&right.memory_id));
        let digest = sha256_hex(
            serde_json::to_string(&serde_json::json!({
                "owner_id": owner_id,
                "revisions": revisions,
                "text": text,
                "visibility": context.scope,
            }))?
            .as_bytes(),
        );
        Ok(Some(E1Packet {
            packet_id: format!("pkt-{}", &digest[..24]),
            owner_id,
            visibility: context.scope.clone(),
            revisions,
            text,
        }))
    }

    /// Active rules for this owner and scope, in `memory_id` order.
    /// The selector does not write. A set that does not fit the existing
    /// 1200/2000 memo envelope is `Truncated` with an empty list.
    pub fn e1_rule_candidates(
        &self,
        context: &E1Context,
        content: Option<&str>,
    ) -> Result<E1RuleCandidates> {
        if !withdrawals_known(&self.conn)? {
            return Err(unknown_authority());
        }
        let owner_id = require_token(&context.owner_id, "owner_id")?;
        let (visibility, project_id) = scope_db(&context.scope)?;
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {RULE_COLUMNS} FROM e1_rule_revisions \
             WHERE owner_id=?1 AND status='active' AND visibility=?2 AND project_id IS ?3 \
             ORDER BY created_at DESC, memory_id ASC"
        ))?;
        let rows = stmt.query_map(params![owner_id, visibility, project_id], row_from)?;
        let mut listed = Vec::new();
        for row in rows {
            listed.push(row?);
        }
        if memo_envelope_skips(&listed)? {
            return Ok(E1RuleCandidates {
                complete: false,
                rules: Vec::new(),
                withdraw_match: E1WithdrawMatch::Truncated,
            });
        }
        let mut rules = Vec::new();
        for row in listed {
            let exceptions = exceptions_of(&row.exceptions_json)?;
            rules.push(E1RuleCandidate {
                revision: E1Revision {
                    source_id: row.source_id,
                    memory_id: row.memory_id,
                    revision: row.revision,
                },
                instruction: row.instruction,
                condition: row.condition,
                exceptions,
            });
        }
        rules.sort_by(|left, right| {
            left.revision
                .memory_id
                .cmp(&right.revision.memory_id)
                .then(left.revision.revision.cmp(&right.revision.revision))
        });
        let withdraw_match = match_rule_content(&rules, content);
        Ok(E1RuleCandidates {
            complete: true,
            rules,
            withdraw_match,
        })
    }

    pub fn e1_admit(&mut self, context: &E1Context, packet: &E1Packet) -> Result<()> {
        if packet.owner_id != context.owner_id || packet.visibility != context.scope {
            return Err(MemError::Invalid(
                "recipient: owner or visibility does not match the turn".into(),
            ));
        }
        if packet.revisions.is_empty() {
            return Err(MemError::Invalid("stale: packet has no revisions".into()));
        }
        let native = require_native(context)?;
        let thread_id = native.thread_id.trim().to_string();
        let triple = generation_of(&context.turn)?;
        let attempt_id = require_token(&context.turn.attempt_id, "attempt_id")?;
        let owner_id = require_token(&context.owner_id, "owner_id")?;
        let session_id = require_token(&context.turn.session_id, "session_id")?;
        let connection_id = native.connection_id.trim().to_string();
        let packet_text = packet.text.clone();
        let hash = packet_hash(packet)?;
        let revisions_json = serde_json::to_string(&packet.revisions)?;
        let packet_id = packet.packet_id.clone();
        let listed = packet.revisions.clone();
        let scope = context.scope.clone();
        let now = now_ms();
        self.admit_with(false, move |tx| {
            admit_tx(
                tx,
                &owner_id,
                &session_id,
                &attempt_id,
                &thread_id,
                &connection_id,
                triple,
                &scope,
                &packet_id,
                &packet_text,
                &hash,
                &revisions_json,
                &listed,
                now,
            )
        })
    }

    /// Same admit as [`Self::e1_admit`], without the explicit-commit busy retry.
    pub fn e1_admit_bounded(&mut self, context: &E1Context, packet: &E1Packet) -> Result<()> {
        if packet.owner_id != context.owner_id || packet.visibility != context.scope {
            return Err(MemError::Invalid(
                "recipient: owner or visibility does not match the turn".into(),
            ));
        }
        if packet.revisions.is_empty() {
            return Err(MemError::Invalid("stale: packet has no revisions".into()));
        }
        let native = require_native(context)?;
        let thread_id = native.thread_id.trim().to_string();
        let connection_id = native.connection_id.trim().to_string();
        let triple = generation_of(&context.turn)?;
        let attempt_id = require_token(&context.turn.attempt_id, "attempt_id")?;
        let owner_id = require_token(&context.owner_id, "owner_id")?;
        let session_id = require_token(&context.turn.session_id, "session_id")?;
        let packet_text = packet.text.clone();
        let hash = packet_hash(packet)?;
        let revisions_json = serde_json::to_string(&packet.revisions)?;
        let packet_id = packet.packet_id.clone();
        let listed = packet.revisions.clone();
        let scope = context.scope.clone();
        let now = now_ms();
        self.admit_with(true, move |tx| {
            admit_tx(
                tx,
                &owner_id,
                &session_id,
                &attempt_id,
                &thread_id,
                &connection_id,
                triple,
                &scope,
                &packet_id,
                &packet_text,
                &hash,
                &revisions_json,
                &listed,
                now,
            )
        })
    }

    fn admit_with(
        &mut self,
        bounded: bool,
        f: impl FnMut(&Transaction<'_>) -> Result<()>,
    ) -> Result<()> {
        if bounded {
            self.write_tx_bounded(f)
        } else {
            self.write_tx(f)
        }
    }

    pub fn e1_fence(&mut self, context: &E1Context) -> Result<()> {
        let owner_id = require_token(&context.owner_id, "owner_id")?;
        let session_id = require_token(&context.turn.session_id, "session_id")?;
        let triple = generation_of(&context.turn)?;
        self.write_tx(move |tx| {
            tx.execute(
                "INSERT INTO e1_fences(owner_id, session_id, owner_epoch, client_generation, context_generation) \
                 VALUES(?1,?2,?3,?4,?5) \
                 ON CONFLICT(owner_id, session_id) DO UPDATE SET \
                   owner_epoch=excluded.owner_epoch, \
                   client_generation=excluded.client_generation, \
                   context_generation=excluded.context_generation \
                 WHERE excluded.owner_epoch > e1_fences.owner_epoch \
                    OR (excluded.owner_epoch = e1_fences.owner_epoch \
                        AND excluded.client_generation > e1_fences.client_generation) \
                    OR (excluded.owner_epoch = e1_fences.owner_epoch \
                        AND excluded.client_generation = e1_fences.client_generation \
                        AND excluded.context_generation > e1_fences.context_generation)",
                params![owner_id, session_id, triple.0, triple.1, triple.2],
            )?;
            Ok(())
        })
    }

    pub fn e1_late_ack(&mut self, event_id: &str) -> Result<E1LateAck> {
        let event_id = event_id.trim().to_string();
        if event_id.is_empty() {
            return Err(MemError::Invalid("event_id is empty".into()));
        }
        let now = now_ms();
        self.write_tx(move |tx| {
            let row: Option<OutboxRow> = tx
                .query_row(
                    "SELECT memory_id, revision, ack_state FROM e1_outbox WHERE event_id=?1",
                    [&event_id],
                    |row| {
                        Ok(OutboxRow {
                            memory_id: row.get(0)?,
                            revision: row.get(1)?,
                            ack_state: row.get(2)?,
                        })
                    },
                )
                .optional()?;
            let Some(row) = row else {
                return Err(MemError::NotFound {
                    entity: "e1_outbox",
                    id: event_id.clone(),
                });
            };
            if row.ack_state == "possibly-submitted" {
                tx.execute(
                    "UPDATE e1_outbox SET ack_state='historical-received', ack_ground=?1, acked_at=?2 \
                     WHERE event_id=?3 AND ack_state='possibly-submitted'",
                    params![E1_SERVICE_OUTBOX_ACK, now, event_id],
                )?;
            }
            Ok(E1LateAck {
                event_id: event_id.clone(),
                ack_state: "historical-received".into(),
                current: active_is(tx, &row.memory_id, row.revision)?,
                ground: E1_SERVICE_OUTBOX_ACK.to_string(),
            })
        })
    }

    pub fn e1_mark_withdrawals_unknown(&mut self, reason: &str) -> Result<()> {
        let reason = crate::safe_text(reason, 400);
        if reason.is_empty() {
            return Err(MemError::Invalid("withdrawal actuality reason is empty".into()));
        }
        self.write_tx(move |tx| {
            let changed = tx.execute(
                "UPDATE e1_authority SET withdrawals_known=0, reason=?1 WHERE id=1",
                [reason.clone()],
            )?;
            if changed != 1 {
                return Err(unknown_authority());
            }
            Ok(())
        })
    }

    pub fn e1_submission_state(&self, event_id: &str) -> Result<String> {
        let state: Option<String> = self
            .conn
            .query_row(
                "SELECT ack_state FROM e1_outbox WHERE event_id=?1",
                [event_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(state.unwrap_or_else(|| "absent".into()))
    }

    pub fn e1_revision(&self, memory_id: &str, revision: i64) -> Result<E1StoredRevision> {
        if !withdrawals_known(&self.conn)? {
            return Err(unknown_authority());
        }
        let row = load_rule(&self.conn, memory_id, revision)?;
        let exceptions = exceptions_of(&row.exceptions_json)?;
        let previous = if let Some(previous_revision) = row.previous_revision {
            let previous = load_rule(&self.conn, memory_id, previous_revision)?;
            Some(E1Revision {
                source_id: previous.source_id,
                memory_id: previous.memory_id,
                revision: previous.revision,
            })
        } else {
            None
        };
        let mut basis_event_uids = Vec::new();
        let mut stmt = self.conn.prepare(
            "SELECT event_uid FROM e1_bases WHERE memory_id=?1 AND revision=?2 ORDER BY event_uid",
        )?;
        let rows = stmt.query_map(params![memory_id, revision], |row| row.get::<_, String>(0))?;
        for uid in rows {
            basis_event_uids.push(uid?);
        }
        Ok(E1StoredRevision {
            identity: E1Revision {
                source_id: row.source_id,
                memory_id: row.memory_id,
                revision: row.revision,
            },
            status: row.status,
            instruction: row.instruction,
            condition: row.condition,
            exceptions,
            previous,
            basis_event_uids,
        })
    }

    /// Record native acceptance of an attempt that was already admitted.
    /// The admit row stays a local admit. The same attempt and payload replay.
    pub fn e1_confirm_delivery(&mut self, context: &E1Context, confirm: &E1DeliveryConfirm) -> Result<()> {
        if !withdrawals_known(&self.conn)? {
            return Err(unknown_authority());
        }
        let native = require_native(context)?;
        let thread_id = native.thread_id.trim().to_string();
        let connection_id = native.connection_id.trim().to_string();
        let turn_id = require_token(&confirm.turn_id, "turn_id")?;
        if native.turn_id.as_deref() != Some(turn_id.as_str()) {
            return Err(MemError::Invalid("native turn is required".into()));
        }
        let owner_id = require_token(&context.owner_id, "owner_id")?;
        let session_id = require_token(&context.turn.session_id, "session_id")?;
        let attempt_id = require_token(&context.turn.attempt_id, "attempt_id")?;
        let (visibility, project_id) = scope_db(&context.scope)?;
        if confirm.revisions.is_empty() {
            return Err(MemError::Invalid("native delivery has no revisions".into()));
        }
        let packet_id = require_token(&confirm.packet_id, "packet_id")?;
        for revision in &confirm.revisions {
            let row = load_rule(&self.conn, &revision.memory_id, revision.revision)?;
            if row.source_id != revision.source_id || row.owner_id != owner_id {
                return Err(MemError::Invalid(
                    "native delivery revision belongs to another rule".into(),
                ));
            }
            if scope_from(&row.visibility, row.project_id.clone())? != context.scope {
                return Err(MemError::Invalid(
                    "native delivery revision belongs to another visibility".into(),
                ));
            }
        }
        let revisions_json = serde_json::to_string(&confirm.revisions)?;
        let now = now_ms();
        self.write_tx(move |tx| {
            if !withdrawals_known(tx)? {
                return Err(unknown_authority());
            }
            let admit: Option<(String, String, String, String, String)> = tx
                .query_row(
                    "SELECT owner_id, thread_id, connection_id, revisions_json, packet_id \
                     FROM e1_delivery_admits WHERE attempt_id=?1",
                    [&attempt_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
                )
                .optional()?;
            let Some(admit) = admit else {
                return Err(MemError::Invalid(
                    "admit is not native delivery".into(),
                ));
            };
            if admit.0 != owner_id || admit.1 != thread_id || admit.2 != connection_id || admit.4 != packet_id
                || !revisions_match(&admit.3, &confirm.revisions)?
            {
                return Err(MemError::Invalid(
                    "native delivery does not match the admitted attempt".into(),
                ));
            }
            let existing: Option<(String, String, String, String, String, String)> = tx
                .query_row(
                    "SELECT owner_id, visibility, session_id, thread_id, turn_id, revisions_json \
                     FROM e1_native_deliveries WHERE attempt_id=?1",
                    [&attempt_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?)),
                )
                .optional()?;
            if let Some(existing) = existing {
                let same = existing.0 == owner_id
                    && existing.1 == visibility
                    && existing.2 == session_id
                    && existing.3 == thread_id
                    && existing.4 == turn_id
                    && revisions_match(&existing.5, &confirm.revisions)?;
                if same {
                    return Ok(());
                }
                return Err(MemError::Invalid(format!(
                    "conflict: attempt {attempt_id} already has another native delivery"
                )));
            }
            tx.execute(
                "INSERT INTO e1_native_deliveries(attempt_id, owner_id, visibility, project_id, session_id, \
                 thread_id, turn_id, connection_id, revisions_json, packet_id, ground, created_at) \
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
                params![
                    attempt_id,
                    owner_id,
                    visibility,
                    project_id,
                    session_id,
                    thread_id,
                    turn_id,
                    connection_id,
                    revisions_json,
                    packet_id,
                    E1_NATIVE_ACCEPTED,
                    now
                ],
            )?;
            Ok(())
        })
    }

    /// One cancellation for a revision that was native-delivered to this
    /// session and thread. An admit or a late outbox ACK does not qualify.
    /// The same context generation stays delivered. A later generation is
    /// returned again only for [`E1_MARK_CONTEXT_LOST`], and only when no
    /// earlier receipt for this recipient is still unsettled.
    pub fn e1_withdrawal_mark(
        &mut self,
        context: &E1Context,
        repeat_basis: Option<&str>,
    ) -> Result<Option<E1WithdrawalMark>> {
        if !withdrawals_known(&self.conn)? {
            return Err(unknown_authority());
        }
        let basis = classify_mark_basis(repeat_basis)?;
        let native = require_native(context)?;
        let thread_id = native.thread_id.trim();
        if thread_id.is_empty() {
            return Err(MemError::Invalid("native thread is required".into()));
        }
        let owner_id = require_token(&context.owner_id, "owner_id")?;
        let session_id = require_token(&context.turn.session_id, "session_id")?;
        let (visibility, project_id) = scope_db(&context.scope)?;
        let mut delivered = Vec::new();
        {
            let mut stmt = self.conn.prepare(
                "SELECT revisions_json FROM e1_native_deliveries \
                 WHERE owner_id=?1 AND visibility=?2 AND session_id=?3 AND thread_id=?4 AND project_id IS ?5",
            )?;
            let rows = stmt.query_map(
                params![owner_id, visibility, session_id, thread_id, project_id],
                |row| row.get::<_, String>(0),
            )?;
            for row in rows {
                let mut revisions: Vec<E1Revision> = serde_json::from_str(&row?)?;
                delivered.append(&mut revisions);
            }
        }
        if delivered.is_empty() {
            return Ok(None);
        }
        let mut stmt = self.conn.prepare(
            "SELECT memory_id, revision, source_id, condition, previous_revision, event_id \
             FROM e1_rule_revisions \
             WHERE owner_id=?1 AND visibility=?2 AND status='withdrawn' AND project_id IS ?3",
        )?;
        let rows = stmt.query_map(params![owner_id, visibility, project_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<i64>>(4)?,
                row.get::<_, String>(5)?,
            ))
        })?;
        let mut found = Vec::new();
        for row in rows {
            let (memory_id, revision, source_id, condition, previous_revision, event_id) = row?;
            let Some(previous_revision) = previous_revision else {
                continue;
            };
            let previous = load_rule(&self.conn, &memory_id, previous_revision)?;
            let retired = E1Revision {
                source_id: previous.source_id,
                memory_id: previous.memory_id,
                revision: previous.revision,
            };
            if !delivered.iter().any(|item| item == &retired) {
                continue;
            }
            if mark_receipt_unsettled(&self.conn, &event_id, &owner_id, &session_id, thread_id)? {
                continue;
            }
            let current_generation = fit_generation(context.turn.context_generation)?;
            let mut confirmed_current_or_later = false;
            let mut confirmed_earlier = false;
            {
                let mut generations = self.conn.prepare(
                    "SELECT context_generation FROM e1_mark_deliveries \
                     WHERE event_id=?1 AND owner_id=?2 AND visibility=?3 AND session_id=?4 AND thread_id=?5 \
                       AND project_id IS ?6",
                )?;
                let rows = generations.query_map(
                    params![event_id, owner_id, visibility, session_id, thread_id, project_id],
                    |row| row.get::<_, i64>(0),
                )?;
                for generation in rows {
                    if generation? >= current_generation {
                        confirmed_current_or_later = true;
                    } else {
                        confirmed_earlier = true;
                    }
                }
            }
            // The same generation stays delivered. A new generation repeats only
            // when the host names context-lost. Restart and a new client do not.
            if confirmed_current_or_later || (confirmed_earlier && basis != MarkBasis::ContextLost) {
                continue;
            }
            let text = render_withdrawal_mark(&condition, retired.revision);
            found.push(E1WithdrawalMark {
                event_id,
                retired,
                withdrawn: E1Revision { source_id, memory_id, revision },
                condition,
                text,
            });
        }
        match found.len() {
            0 => Ok(None),
            1 => Ok(found.pop()),
            _ => Err(MemError::Invalid(
                "more than one delivered withdrawal".into(),
            )),
        }
    }

    /// Stable outbox id for this recipient's mark. `e1_submission_state` reads it.
    pub fn e1_mark_stage_id(&self, context: &E1Context, event_id: &str) -> Result<String> {
        let owner_id = require_token(&context.owner_id, "owner_id")?;
        let session_id = require_token(&context.turn.session_id, "session_id")?;
        let native = require_native(context)?;
        let thread_id = native.thread_id.trim();
        if thread_id.is_empty() {
            return Err(MemError::Invalid("native thread is required".into()));
        }
        let event_id = require_token(event_id, "event_id")?;
        let context_generation = fit_generation(context.turn.context_generation)?;
        Ok(mark_stage_event_id(&event_id, &owner_id, &session_id, thread_id, context_generation))
    }

    /// Record the mark in the outbox before the actor write. The same attempt
    /// replays. Another attempt of the same cancellation conflicts until release
    /// or an exact confirm.
    pub fn e1_stage_mark(&mut self, context: &E1Context, mark: &E1WithdrawalMark) -> Result<()> {
        if !withdrawals_known(&self.conn)? {
            return Err(unknown_authority());
        }
        let native = require_native(context)?;
        let thread_id = native.thread_id.trim().to_string();
        if thread_id.is_empty() {
            return Err(MemError::Invalid("native thread is required".into()));
        }
        let owner_id = require_token(&context.owner_id, "owner_id")?;
        let session_id = require_token(&context.turn.session_id, "session_id")?;
        let attempt_id = require_token(&context.turn.attempt_id, "attempt_id")?;
        let context_generation = fit_generation(context.turn.context_generation)?;
        let (visibility, project_id) = scope_db(&context.scope)?;
        let stage_id = mark_stage_event_id(
            &mark.event_id,
            &owner_id,
            &session_id,
            &thread_id,
            context_generation,
        );
        let stage_state = self.e1_submission_state(&stage_id)?;
        // Another generation's open receipt stays put. This generation's own
        // possibly-submitted or native-accepted row remains idempotent.
        if mark_receipt_unsettled(&self.conn, &mark.event_id, &owner_id, &session_id, &thread_id)?
            && stage_state != "possibly-submitted"
            && stage_state != E1_NATIVE_ACCEPTED
        {
            return Err(MemError::Invalid(
                "withdrawal mark receipt is unsettled".into(),
            ));
        }
        let due = delivered_mark_by_event(&self.conn, context, &mark.event_id)?;
        if due.as_ref() != Some(mark) {
            return Err(MemError::Invalid("withdrawal mark is not due for this recipient".into()));
        }
        let hash = mark_stage_hash(
            &owner_id,
            visibility,
            project_id.as_deref(),
            &session_id,
            &thread_id,
            &attempt_id,
            mark,
        )?;
        let memory_id = mark.withdrawn.memory_id.clone();
        let revision = mark.withdrawn.revision;
        let event_id = mark.event_id.clone();
        let now = now_ms();
        self.write_tx(move |tx| {
            if !withdrawals_known(tx)? {
                return Err(unknown_authority());
            }
            let existing: Option<(String, String, String)> = tx
                .query_row(
                    "SELECT payload_sha256, ack_state, ack_ground FROM e1_outbox WHERE event_id=?1",
                    [&stage_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;
            if let Some((stored_hash, ack_state, ack_ground)) = existing {
                let same_attempt = ack_ground == attempt_id || ack_state == E1_NATIVE_ACCEPTED;
                if stored_hash == hash && ack_ground == attempt_id {
                    return Ok(());
                }
                if stored_hash == hash && ack_state == E1_NATIVE_ACCEPTED && same_attempt {
                    return Ok(());
                }
                return Err(MemError::Invalid(
                    "conflict: withdrawal mark is already staged for another attempt".into(),
                ));
            }
            let latest_confirmed: Option<i64> = tx.query_row(
                "SELECT MAX(context_generation) FROM e1_mark_deliveries \
                 WHERE event_id=?1 AND owner_id=?2 AND session_id=?3 AND thread_id=?4 \
                   AND visibility=?5 AND project_id IS ?6",
                params![event_id, owner_id, session_id, thread_id, visibility, project_id],
                |row| row.get(0),
            )?;
            if latest_confirmed.is_some_and(|generation| context_generation <= generation) {
                return Err(MemError::Invalid("stale context generation for withdrawal mark".into()));
            }
            tx.execute(
                "INSERT INTO e1_outbox(event_id, memory_id, revision, kind, payload_sha256, created_at, \
                 ack_state, acked_at, ack_ground) \
                 VALUES(?1,?2,?3,'mark',?4,?5,'possibly-submitted',NULL,?6)",
                params![stage_id, memory_id, revision, hash, now, attempt_id],
            )?;
            Ok(())
        })
    }

    /// Drop a staged mark only when this same attempt was definitely not written.
    /// An absent ACK is not this call. A confirmed mark is not released.
    pub fn e1_release_unwritten_mark(&mut self, context: &E1Context, mark: &E1WithdrawalMark) -> Result<()> {
        if !withdrawals_known(&self.conn)? {
            return Err(unknown_authority());
        }
        let native = require_native(context)?;
        let thread_id = native.thread_id.trim().to_string();
        let owner_id = require_token(&context.owner_id, "owner_id")?;
        let session_id = require_token(&context.turn.session_id, "session_id")?;
        let attempt_id = require_token(&context.turn.attempt_id, "attempt_id")?;
        let context_generation = fit_generation(context.turn.context_generation)?;
        let (visibility, project_id) = scope_db(&context.scope)?;
        let stage_id = mark_stage_event_id(
            &mark.event_id,
            &owner_id,
            &session_id,
            &thread_id,
            context_generation,
        );
        let hash = mark_stage_hash(
            &owner_id,
            visibility,
            project_id.as_deref(),
            &session_id,
            &thread_id,
            &attempt_id,
            mark,
        )?;
        let event_id = mark.event_id.clone();
        self.write_tx(move |tx| {
            if !withdrawals_known(tx)? {
                return Err(unknown_authority());
            }
            let confirmed: Option<i64> = tx
                .query_row(
                    "SELECT 1 FROM e1_mark_deliveries \
                     WHERE event_id=?1 AND owner_id=?2 AND session_id=?3 AND thread_id=?4 \
                       AND context_generation=?5 AND attempt_id=?6",
                    params![event_id, owner_id, session_id, thread_id, context_generation, attempt_id],
                    |row| row.get(0),
                )
                .optional()?;
            if confirmed.is_some() {
                return Err(MemError::Invalid(
                    "confirmed withdrawal mark was written and cannot be released".into(),
                ));
            }
            let existing: Option<(String, String, String)> = tx
                .query_row(
                    "SELECT payload_sha256, ack_state, ack_ground FROM e1_outbox WHERE event_id=?1 AND kind='mark'",
                    [&stage_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;
            let Some((stored_hash, ack_state, ack_ground)) = existing else {
                return Ok(());
            };
            if stored_hash != hash {
                return Err(MemError::Invalid(
                    "conflict: staged withdrawal mark has another payload".into(),
                ));
            }
            if ack_state != "possibly-submitted" || ack_ground != attempt_id {
                return Err(MemError::Invalid(
                    "withdrawal mark is not an unwritten attempt".into(),
                ));
            }
            tx.execute("DELETE FROM e1_outbox WHERE event_id=?1 AND kind='mark' AND ack_state='possibly-submitted' AND ack_ground=?2", params![stage_id, attempt_id])?;
            Ok(())
        })
    }

    /// Bind the mark to this attempt's native turn. The same mark replays.
    pub fn e1_confirm_mark(&mut self, context: &E1Context, mark: &E1WithdrawalMark) -> Result<()> {
        if !withdrawals_known(&self.conn)? {
            return Err(unknown_authority());
        }
        let native = require_native(context)?;
        let thread_id = native.thread_id.trim().to_string();
        let turn_id = native
            .turn_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| MemError::Invalid("native turn is required".into()))?
            .to_string();
        let owner_id = require_token(&context.owner_id, "owner_id")?;
        let session_id = require_token(&context.turn.session_id, "session_id")?;
        let attempt_id = require_token(&context.turn.attempt_id, "attempt_id")?;
        let event_id = require_token(&mark.event_id, "event_id")?;
        let context_generation = fit_generation(context.turn.context_generation)?;
        let (visibility, project_id) = scope_db(&context.scope)?;
        let expected = delivered_mark_by_event(&self.conn, context, &event_id)?;
        if expected.as_ref() != Some(mark) {
            return Err(MemError::Invalid(
                "withdrawal mark does not match the delivered revision".into(),
            ));
        }
        let stage_id = mark_stage_event_id(
            &event_id,
            &owner_id,
            &session_id,
            &thread_id,
            context_generation,
        );
        let hash = mark_stage_hash(
            &owner_id,
            visibility,
            project_id.as_deref(),
            &session_id,
            &thread_id,
            &attempt_id,
            mark,
        )?;
        let retired_json = serde_json::to_string(&mark.retired)?;
        let withdrawn_json = serde_json::to_string(&mark.withdrawn)?;
        let condition = mark.condition.clone();
        let text = mark.text.clone();
        let now = now_ms();
        self.write_tx(move |tx| {
            if !withdrawals_known(tx)? {
                return Err(unknown_authority());
            }
            let existing: Option<(String, String, String, i64, String, String, String, String)> = tx
                .query_row(
                    "SELECT visibility, attempt_id, turn_id, context_generation, \
                     retired_json, withdrawn_json, text, owner_id \
                     FROM e1_mark_deliveries \
                     WHERE event_id=?1 AND owner_id=?2 AND session_id=?3 AND thread_id=?4 \
                       AND context_generation=?5",
                    params![event_id, owner_id, session_id, thread_id, context_generation],
                    |row| {
                        Ok((
                            row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?,
                            row.get(5)?, row.get(6)?, row.get(7)?,
                        ))
                    },
                )
                .optional()?;
            if let Some(existing) = existing {
                let same = existing.0 == visibility
                    && existing.1 == attempt_id
                    && existing.2 == turn_id
                    && existing.3 == context_generation
                    && existing.4 == retired_json
                    && existing.5 == withdrawn_json
                    && existing.6 == text
                    && existing.7 == owner_id;
                if same {
                    return Ok(());
                }
                return Err(MemError::Invalid(
                    "conflict: withdrawal mark already recorded with another payload".into(),
                ));
            }
            let legacy: Option<(String, String, String, String, String, String)> = tx
                .query_row(
                    "SELECT visibility, attempt_id, turn_id, retired_json, withdrawn_json, text \
                     FROM e1_mark_deliveries \
                     WHERE event_id=?1 AND owner_id=?2 AND session_id=?3 AND thread_id=?4 \
                       AND context_generation=0",
                    params![event_id, owner_id, session_id, thread_id],
                    |row| {
                        Ok((
                            row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?,
                            row.get(5)?,
                        ))
                    },
                )
                .optional()?;
            if let Some(legacy) = legacy {
                let same_receipt = context_generation != 0
                    && legacy.0 == visibility
                    && legacy.1 == attempt_id
                    && legacy.2 == turn_id
                    && legacy.3 == retired_json
                    && legacy.4 == withdrawn_json
                    && legacy.5 == text;
                if same_receipt {
                    return Ok(());
                }
            }
            let staged: Option<(String, String, String)> = tx
                .query_row(
                    "SELECT payload_sha256, ack_state, ack_ground FROM e1_outbox \
                     WHERE event_id=?1 AND kind='mark'",
                    [&stage_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;
            let Some((stored_hash, ack_state, ack_ground)) = staged else {
                return Err(MemError::Invalid("withdrawal mark was not staged".into()));
            };
            if stored_hash != hash || ack_state != "possibly-submitted" || ack_ground != attempt_id {
                return Err(MemError::Invalid(
                    "conflict: withdrawal mark is already staged for another attempt".into(),
                ));
            }
            tx.execute(
                "INSERT INTO e1_mark_deliveries(event_id, owner_id, visibility, project_id, session_id, thread_id, \
                 context_generation, attempt_id, turn_id, retired_json, withdrawn_json, condition, text, created_at) \
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
                params![
                    event_id,
                    owner_id,
                    visibility,
                    project_id,
                    session_id,
                    thread_id,
                    context_generation,
                    attempt_id,
                    turn_id,
                    retired_json,
                    withdrawn_json,
                    condition,
                    text,
                    now
                ],
            )?;
            tx.execute(
                "UPDATE e1_outbox SET ack_state=?1, ack_ground=?2, acked_at=?3 \
                 WHERE event_id=?4 AND kind='mark' AND ack_state='possibly-submitted' AND ack_ground=?5",
                params![E1_NATIVE_ACCEPTED, turn_id, now, stage_id, attempt_id],
            )?;
            Ok(())
        })
    }

    /// Corrections for revisions this session and thread were native-delivered.
    /// The address is that exact latest receipt. A recipient of the current
    /// revision gets nothing. `expected` that is not that receipt is an error
    /// and does not select another rule. No natural scope phrase is stored.
    pub fn e1_addressed_corrections(
        &self,
        context: &E1Context,
        expected: Option<&E1Revision>,
    ) -> Result<Vec<E1AddressedCorrection>> {
        if !withdrawals_known(&self.conn)? {
            return Err(unknown_authority());
        }
        let native = require_native(context)?;
        let thread_id = native.thread_id.trim();
        if thread_id.is_empty() {
            return Err(MemError::Invalid("native thread is required".into()));
        }
        let owner_id = require_token(&context.owner_id, "owner_id")?;
        let session_id = require_token(&context.turn.session_id, "session_id")?;
        let (visibility, project_id) = scope_db(&context.scope)?;
        if let Some(expected) = expected {
            expected_correction(
                &self.conn,
                &owner_id,
                visibility,
                project_id.as_deref(),
                &session_id,
                thread_id,
                &context.scope,
                expected,
            )
        } else {
            due_corrections(
                &self.conn,
                &owner_id,
                visibility,
                project_id.as_deref(),
                &session_id,
                thread_id,
            )
        }
    }
}

/// The named withdrawal, only when its retired revision was native-delivered
/// to this owner, scope, session and thread. Other withdrawals stay out of
/// this check so a later mark is not rejected as multiple.
fn delivered_mark_by_event(
    conn: &Connection,
    context: &E1Context,
    event_id: &str,
) -> Result<Option<E1WithdrawalMark>> {
    let native = require_native(context)?;
    let thread_id = native.thread_id.trim();
    if thread_id.is_empty() {
        return Err(MemError::Invalid("native thread is required".into()));
    }
    let owner_id = require_token(&context.owner_id, "owner_id")?;
    let session_id = require_token(&context.turn.session_id, "session_id")?;
    let event_id = require_token(event_id, "event_id")?;
    let (visibility, project_id) = scope_db(&context.scope)?;
    let row: Option<(String, i64, String, String, Option<i64>)> = conn
        .query_row(
            "SELECT memory_id, revision, source_id, condition, previous_revision \
             FROM e1_rule_revisions \
             WHERE event_id=?1 AND owner_id=?2 AND visibility=?3 AND status='withdrawn' AND project_id IS ?4",
            params![event_id, owner_id, visibility, project_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        )
        .optional()?;
    let Some((memory_id, revision, source_id, condition, previous_revision)) = row else {
        return Ok(None);
    };
    let Some(previous_revision) = previous_revision else {
        return Ok(None);
    };
    let previous = load_rule(conn, &memory_id, previous_revision)?;
    let retired = E1Revision {
        source_id: previous.source_id,
        memory_id: previous.memory_id,
        revision: previous.revision,
    };
    let mut stmt = conn.prepare(
        "SELECT revisions_json FROM e1_native_deliveries \
         WHERE owner_id=?1 AND visibility=?2 AND session_id=?3 AND thread_id=?4 AND project_id IS ?5",
    )?;
    let rows = stmt.query_map(
        params![owner_id, visibility, session_id, thread_id, project_id],
        |row| row.get::<_, String>(0),
    )?;
    let mut delivered = false;
    for row in rows {
        let revisions: Vec<E1Revision> = serde_json::from_str(&row?)?;
        if revisions.iter().any(|item| item == &retired) {
            delivered = true;
            break;
        }
    }
    if !delivered {
        return Ok(None);
    }
    let text = render_withdrawal_mark(&condition, retired.revision);
    Ok(Some(E1WithdrawalMark {
        event_id,
        retired,
        withdrawn: E1Revision { source_id, memory_id, revision },
        condition,
        text,
    }))
}

fn mark_recipient_digest(owner_id: &str, session_id: &str, thread_id: &str) -> String {
    sha256_hex(format!("{owner_id}\0{session_id}\0{thread_id}").as_bytes())
}

fn mark_stage_event_id(
    event_id: &str,
    owner_id: &str,
    session_id: &str,
    thread_id: &str,
    context_generation: i64,
) -> String {
    let digest = mark_recipient_digest(owner_id, session_id, thread_id);
    format!("{event_id}/mark/{digest}/{context_generation}")
}

fn mark_recipient_stage_prefix(event_id: &str, owner_id: &str, session_id: &str, thread_id: &str) -> String {
    let digest = mark_recipient_digest(owner_id, session_id, thread_id);
    format!("{event_id}/mark/{digest}/")
}

/// True when this recipient still has a mark receipt that is not native-accepted.
/// A possibly-submitted or historical-received row holds every other generation.
fn mark_receipt_unsettled(
    conn: &Connection,
    event_id: &str,
    owner_id: &str,
    session_id: &str,
    thread_id: &str,
) -> Result<bool> {
    let prefix = mark_recipient_stage_prefix(event_id, owner_id, session_id, thread_id);
    let legacy = prefix.trim_end_matches('/').to_string();
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM e1_outbox WHERE kind='mark' AND ack_state!=?1 \
             AND (substr(event_id, 1, length(?2))=?2 OR event_id=?3) LIMIT 1",
            params![E1_NATIVE_ACCEPTED, prefix, legacy],
            |row| row.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

fn mark_stage_hash(
    owner_id: &str,
    visibility: &str,
    project_id: Option<&str>,
    session_id: &str,
    thread_id: &str,
    attempt_id: &str,
    mark: &E1WithdrawalMark,
) -> Result<String> {
    let canon = serde_json::json!({
        "attempt_id": attempt_id,
        "condition": mark.condition,
        "event_id": mark.event_id,
        "owner_id": owner_id,
        "project_id": project_id,
        "retired": mark.retired,
        "session_id": session_id,
        "text": mark.text,
        "thread_id": thread_id,
        "visibility": visibility,
        "withdrawn": mark.withdrawn,
    });
    Ok(sha256_hex(serde_json::to_string(&canon)?.as_bytes()))
}

fn revisions_match(stored: &str, given: &[E1Revision]) -> Result<bool> {
    let mut parsed: Vec<E1Revision> = serde_json::from_str(stored)?;
    let mut given = given.to_vec();
    let sort = |items: &mut [E1Revision]| {
        items.sort_by(|left, right| {
            left.memory_id
                .cmp(&right.memory_id)
                .then(left.revision.cmp(&right.revision))
                .then(left.source_id.cmp(&right.source_id))
        });
    };
    sort(&mut parsed);
    sort(&mut given);
    Ok(parsed == given)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MarkBasis {
    None,
    ContextLost,
}

fn classify_mark_basis(basis: Option<&str>) -> Result<MarkBasis> {
    match basis.map(str::trim).filter(|value| !value.is_empty()) {
        None => Ok(MarkBasis::None),
        Some(E1_MARK_CONTEXT_LOST) => Ok(MarkBasis::ContextLost),
        Some(denied @ ("launch" | "empty-search" | "gui-instance")) => Err(MemError::Invalid(format!(
            "{denied} does not repeat a withdrawal mark"
        ))),
        Some(_) => Err(MemError::Invalid(
            "repeat basis is not an observed loss of the current mark".into(),
        )),
    }
}

pub(crate) fn replay_into(current: &Connection, staged: &Transaction<'_>) -> Result<u64> {
    let authority: Option<(i64, i64, String)> = current
        .query_row(
            "SELECT withdrawals_known, withdrawal_epoch, reason FROM e1_authority WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let sources = query_sources(current)?;
    let rules = query_rules(current)?;
    let bases = query_bases(current)?;
    let receipts = query_receipts(current)?;
    let outbox = query_outbox(current)?;
    let fences = query_fences(current)?;
    let admits = query_admits(current)?;
    let deliveries = query_native_deliveries(current)?;
    let marks = query_mark_deliveries(current)?;
    for table in [
        "e1_bases",
        "e1_outbox",
        "e1_receipts",
        "e1_delivery_admits",
        "e1_native_deliveries",
        "e1_mark_deliveries",
        "e1_fences",
        "e1_rule_revisions",
        "e1_sources",
        "e1_authority",
    ] {
        staged.execute(&format!("DELETE FROM {table}"), [])?;
    }
    if let Some((known, epoch, reason)) = authority {
        staged.execute(
            "INSERT INTO e1_authority(id, withdrawals_known, withdrawal_epoch, reason) VALUES(1,?1,?2,?3)",
            params![known, epoch, reason],
        )?;
    }
    for row in &sources {
        staged.execute(
            "INSERT INTO e1_sources(source_id, owner_id, origin_id, event_id, cwd, user_text, created_at) \
             VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![row.0, row.1, row.2, row.3, row.4, row.5, row.6],
        )?;
    }
    for row in &rules {
        staged.execute(
            "INSERT INTO e1_rule_revisions(memory_id, revision, owner_id, visibility, project_id, status, \
             instruction, condition, exceptions_json, source_id, origin_id, event_id, previous_revision, created_at) \
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
            params![
                row.memory_id, row.revision, row.owner_id, row.visibility, row.project_id, row.status,
                row.instruction, row.condition, row.exceptions_json, row.source_id, row.origin_id,
                row.event_id, row.previous_revision, row.created_at
            ],
        )?;
    }
    for row in &bases {
        staged.execute(
            "INSERT INTO e1_bases(memory_id, revision, basis_id, event_uid, label) VALUES(?1,?2,?3,?4,?5)",
            params![row.0, row.1, row.2, row.3, row.4],
        )?;
    }
    for row in &receipts {
        staged.execute(
            "INSERT INTO e1_receipts(event_id, payload_sha256, memory_id, revision, source_id, status, \
             previous_memory_id, previous_revision, previous_source_id, owner_id, created_at) \
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![row.0, row.1, row.2, row.3, row.4, row.5, row.6, row.7, row.8, row.9, row.10],
        )?;
    }
    for row in &outbox {
        staged.execute(
            "INSERT INTO e1_outbox(event_id, memory_id, revision, kind, payload_sha256, created_at, ack_state, acked_at, ack_ground) \
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![row.0, row.1, row.2, row.3, row.4, row.5, row.6, row.7, row.8],
        )?;
    }
    for row in &fences {
        staged.execute(
            "INSERT INTO e1_fences(owner_id, session_id, owner_epoch, client_generation, context_generation) \
             VALUES(?1,?2,?3,?4,?5)",
            params![row.0, row.1, row.2, row.3, row.4],
        )?;
    }
    for row in &admits {
        staged.execute(
            "INSERT INTO e1_delivery_admits(attempt_id, packet_id, payload_sha256, owner_id, owner_epoch, \
             client_generation, context_generation, thread_id, connection_id, revisions_json, packet_text, \
             ground, created_at) \
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
            params![row.0, row.1, row.2, row.3, row.4, row.5, row.6, row.7, row.8, row.9, row.10, row.11, row.12],
        )?;
    }
    for row in &deliveries {
        staged.execute(
            "INSERT INTO e1_native_deliveries(attempt_id, owner_id, visibility, project_id, session_id, \
             thread_id, turn_id, connection_id, revisions_json, packet_id, ground, created_at) \
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
            params![
                row.attempt_id, row.owner_id, row.visibility, row.project_id, row.session_id,
                row.thread_id, row.turn_id, row.connection_id, row.revisions_json, row.packet_id,
                row.ground, row.created_at
            ],
        )?;
    }
    for row in &marks {
        staged.execute(
            "INSERT INTO e1_mark_deliveries(event_id, owner_id, visibility, project_id, session_id, thread_id, \
             context_generation, attempt_id, turn_id, retired_json, withdrawn_json, condition, text, created_at) \
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
            params![
                row.event_id, row.owner_id, row.visibility, row.project_id, row.session_id, row.thread_id,
                row.context_generation, row.attempt_id, row.turn_id, row.retired_json, row.withdrawn_json,
                row.condition, row.text, row.created_at
            ],
        )?;
    }
    Ok(rules.len() as u64)
}

struct ReplayNativeDelivery {
    attempt_id: String,
    owner_id: String,
    visibility: String,
    project_id: Option<String>,
    session_id: String,
    thread_id: String,
    turn_id: String,
    connection_id: String,
    revisions_json: String,
    packet_id: String,
    ground: String,
    created_at: i64,
}

struct ReplayMarkDelivery {
    event_id: String,
    owner_id: String,
    visibility: String,
    project_id: Option<String>,
    session_id: String,
    thread_id: String,
    context_generation: i64,
    attempt_id: String,
    turn_id: String,
    retired_json: String,
    withdrawn_json: String,
    condition: String,
    text: String,
    created_at: i64,
}

struct ReplayRule {
    memory_id: String,
    revision: i64,
    owner_id: String,
    visibility: String,
    project_id: Option<String>,
    status: String,
    instruction: String,
    condition: String,
    exceptions_json: String,
    source_id: String,
    origin_id: String,
    event_id: String,
    previous_revision: Option<i64>,
    created_at: i64,
}

fn query_sources(conn: &Connection) -> Result<Vec<(String, String, String, String, String, String, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT source_id, owner_id, origin_id, event_id, cwd, user_text, created_at FROM e1_sources",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn query_rules(conn: &Connection) -> Result<Vec<ReplayRule>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {RULE_COLUMNS}, created_at FROM e1_rule_revisions"
    ))?;
    let rows = stmt.query_map([], |row| {
        Ok(ReplayRule {
            memory_id: row.get(0)?,
            revision: row.get(1)?,
            owner_id: row.get(2)?,
            visibility: row.get(3)?,
            project_id: row.get(4)?,
            status: row.get(5)?,
            instruction: row.get(6)?,
            condition: row.get(7)?,
            exceptions_json: row.get(8)?,
            source_id: row.get(9)?,
            origin_id: row.get(10)?,
            event_id: row.get(11)?,
            previous_revision: row.get(12)?,
            created_at: row.get(13)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn query_bases(conn: &Connection) -> Result<Vec<(String, i64, String, String, String)>> {
    let mut stmt = conn.prepare(
        "SELECT memory_id, revision, basis_id, event_uid, label FROM e1_bases",
    )?;
    let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn query_receipts(
    conn: &Connection,
) -> Result<Vec<(String, String, String, i64, String, String, Option<String>, Option<i64>, Option<String>, String, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT event_id, payload_sha256, memory_id, revision, source_id, status, \
         previous_memory_id, previous_revision, previous_source_id, owner_id, created_at FROM e1_receipts",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?,
            row.get(6)?, row.get(7)?, row.get(8)?, row.get(9)?, row.get(10)?,
        ))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn query_outbox(
    conn: &Connection,
) -> Result<Vec<(String, String, i64, String, String, i64, String, Option<i64>, String)>> {
    let mut stmt = conn.prepare(
        "SELECT event_id, memory_id, revision, kind, payload_sha256, created_at, ack_state, acked_at, ack_ground FROM e1_outbox",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?, row.get(7)?, row.get(8)?))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn query_fences(conn: &Connection) -> Result<Vec<(String, String, i64, i64, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT owner_id, session_id, owner_epoch, client_generation, context_generation FROM e1_fences",
    )?;
    let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn query_admits(
    conn: &Connection,
) -> Result<Vec<(String, String, String, String, i64, i64, i64, String, String, String, String, String, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT attempt_id, packet_id, payload_sha256, owner_id, owner_epoch, client_generation, \
         context_generation, thread_id, connection_id, revisions_json, packet_text, ground, created_at \
         FROM e1_delivery_admits",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?,
            row.get(6)?, row.get(7)?, row.get(8)?, row.get(9)?, row.get(10)?, row.get(11)?,
            row.get(12)?,
        ))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn query_native_deliveries(conn: &Connection) -> Result<Vec<ReplayNativeDelivery>> {
    let mut stmt = conn.prepare(
        "SELECT attempt_id, owner_id, visibility, project_id, session_id, thread_id, turn_id, \
         connection_id, revisions_json, packet_id, ground, created_at FROM e1_native_deliveries",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(ReplayNativeDelivery {
            attempt_id: row.get(0)?,
            owner_id: row.get(1)?,
            visibility: row.get(2)?,
            project_id: row.get(3)?,
            session_id: row.get(4)?,
            thread_id: row.get(5)?,
            turn_id: row.get(6)?,
            connection_id: row.get(7)?,
            revisions_json: row.get(8)?,
            packet_id: row.get(9)?,
            ground: row.get(10)?,
            created_at: row.get(11)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn query_mark_deliveries(conn: &Connection) -> Result<Vec<ReplayMarkDelivery>> {
    let mut stmt = conn.prepare(
        "SELECT event_id, owner_id, visibility, project_id, session_id, thread_id, context_generation, \
         attempt_id, turn_id, retired_json, withdrawn_json, condition, text, created_at FROM e1_mark_deliveries",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(ReplayMarkDelivery {
            event_id: row.get(0)?,
            owner_id: row.get(1)?,
            visibility: row.get(2)?,
            project_id: row.get(3)?,
            session_id: row.get(4)?,
            thread_id: row.get(5)?,
            context_generation: row.get(6)?,
            attempt_id: row.get(7)?,
            turn_id: row.get(8)?,
            retired_json: row.get(9)?,
            withdrawn_json: row.get(10)?,
            condition: row.get(11)?,
            text: row.get(12)?,
            created_at: row.get(13)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}
