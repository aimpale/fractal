//! One small SQLite journal/outbox for the control owner.
//!
//! Invariants enforced here:
//! - logical work/revision/grant are separate from native connection/thread IDs;
//! - an exact bounded task is the delegation intent; same call ID + same payload
//!   reuses the record, same call ID + different payload is Conflict;
//! - the possibly-sent marker is committed before a native effect and is never
//!   automatically retried;
//! - result artifact and durable pending notification commit in one transaction;
//! - revoke removes permission for new effects without claiming native
//!   cancellation; late results remain inspectable but cannot reopen work.

use crate::evidence::{EventDraft, bound_result, truncate_utf8};
use crate::ids::{BoundTask, new_id, now_ms, sha256_hex};
use crate::model::*;
use crate::ids::canonical_hash;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::sync::Arc;
use crate::process::OwnerLease;

pub const DB_FILE: &str = "control.db";
const OBSERVER_BUSY_MS: u64 = 5_000;
/// Addressed delivery is additive to the accepted schema 2 layout.  A schema 2
/// store is migrated once, in the owner transaction, before any addressed write.
const MIGRATABLE_SCHEMA: u32 = 2;
const ADDITIVE_SCHEMA_OBJECTS: [&str; 4] = [
    "table/addressed_delivery",
    "index/addressed_delivery_result_recipient",
    "index/addressed_delivery_recipient",
    "index/addressed_delivery_work",
];

#[derive(Debug)]
pub enum ControlError {
    Io(String),
    Sql(String),
    NotFound(String),
    Conflict(String),
    Authority(String),
    Schema(String),
    Process(String),
    Protocol(String),
    Timeout(String),
}

impl fmt::Display for ControlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Io(_) => "control_io_failed", Self::Sql(_) => "control_storage_failed",
            Self::NotFound(_) => "control_not_found", Self::Conflict(_) => "control_conflict",
            Self::Authority(_) => "control_authority_denied", Self::Schema(_) => "unsupported_control_schema",
            Self::Process(_) => "native_process_failed", Self::Protocol(_) => "native_protocol_failed",
            Self::Timeout(_) => "control_deadline_elapsed",
        })
    }
}

impl std::error::Error for ControlError {}

impl From<rusqlite::Error> for ControlError {
    fn from(value: rusqlite::Error) -> Self {
        Self::Sql(value.to_string())
    }
}

impl From<std::io::Error> for ControlError {
    fn from(error: std::io::Error) -> Self { Self::Io(format!("control I/O failed: {error}")) }
}

pub(crate) type Result<T> = std::result::Result<T, ControlError>;

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct RecoveryReport {
    pub unknown_attempts: usize,
    pub unknown_notifications: usize,
    pub unknown_assignments: usize,
    pub stale_connections: usize,
    pub unknown_deliveries: usize,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct RevokeReport {
    pub work_id: String,
    pub changed: bool,
    pub revoked_at_ms: i64,
    pub assignments_marked_revoked: usize,
    pub notifications_blocked: usize,
    pub addressed_blocked: usize,
}

#[derive(Clone, Debug)]
pub struct SendPermit {
    pub notification: Notification,
}

pub struct Store {
    conn: crate::source_copy::OwnedConnection,
    home: PathBuf,
    observer: bool,
    _lease: Option<Arc<OwnerLease>>,
}

fn configure(conn: &Connection) -> Result<()> {
    conn.busy_timeout(Duration::from_millis(OBSERVER_BUSY_MS))?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "FULL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    Ok(())
}

fn init_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS meta (
          key TEXT PRIMARY KEY NOT NULL,
          value TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS owner_epoch (
          epoch INTEGER PRIMARY KEY AUTOINCREMENT,
          pid INTEGER NOT NULL,
          started_at_ms INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS work (
          id TEXT PRIMARY KEY NOT NULL,
          project TEXT NOT NULL,
          scope TEXT NOT NULL,
          created_at_ms INTEGER NOT NULL,
          revoked_at_ms INTEGER,
          revoke_reason TEXT
        );
        CREATE TABLE IF NOT EXISTS revision (
          work_id TEXT NOT NULL,
          rev INTEGER NOT NULL,
          created_at_ms INTEGER NOT NULL,
          authority TEXT NOT NULL,
          state TEXT NOT NULL,
          PRIMARY KEY (work_id, rev)
        );
        CREATE TABLE IF NOT EXISTS grant (
          id TEXT PRIMARY KEY NOT NULL,
          work_id TEXT NOT NULL,
          rev INTEGER NOT NULL,
          destination TEXT NOT NULL,
          scope TEXT NOT NULL,
          allowed_task TEXT NOT NULL,
          allowed_task_hash TEXT NOT NULL,
          max_assignments INTEGER NOT NULL,
          used_assignments INTEGER NOT NULL,
          continuation INTEGER NOT NULL,
          created_at_ms INTEGER NOT NULL,
          revoked_at_ms INTEGER,
          authority TEXT NOT NULL,
          execution_policy TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS binding (
          id TEXT PRIMARY KEY NOT NULL,
          work_id TEXT NOT NULL,
          rev INTEGER NOT NULL,
          adapter TEXT NOT NULL,
          adapter_version TEXT NOT NULL,
          connection_id TEXT NOT NULL,
          thread_id TEXT NOT NULL,
          model_reported TEXT,
          effort_reported TEXT,
          cwd TEXT NOT NULL,
          created_at_ms INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS assignment (
          id TEXT PRIMARY KEY NOT NULL,
          work_id TEXT NOT NULL,
          rev INTEGER NOT NULL,
          grant_id TEXT NOT NULL,
          binding_id TEXT NOT NULL,
          origin_connection TEXT NOT NULL,
          origin_thread TEXT NOT NULL,
          origin_turn TEXT NOT NULL,
          origin_call TEXT NOT NULL,
          payload_hash TEXT NOT NULL,
          payload_json TEXT NOT NULL,
          state TEXT NOT NULL,
          ack_json TEXT NOT NULL,
          created_at_ms INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS call_alias (
          connection_id TEXT NOT NULL,
          call_id TEXT NOT NULL,
          assignment_id TEXT NOT NULL,
          payload_hash TEXT NOT NULL,
          created_at_ms INTEGER NOT NULL,
          PRIMARY KEY (connection_id, call_id)
        );
        CREATE TABLE IF NOT EXISTS attempt (
          id TEXT PRIMARY KEY NOT NULL,
          assignment_id TEXT NOT NULL,
          work_id TEXT NOT NULL,
          rev INTEGER NOT NULL,
          binding_id TEXT NOT NULL,
          destination TEXT NOT NULL,
          adapter_version TEXT NOT NULL,
          route_json TEXT NOT NULL,
          state TEXT NOT NULL,
          presend_at_ms INTEGER NOT NULL,
          started_at_ms INTEGER,
          ended_at_ms INTEGER,
          pid INTEGER,
          native_session TEXT,
          exit_code INTEGER,
          diagnostic TEXT,
          native_cancel_requested_at_ms INTEGER,
          native_terminal TEXT,
          owner_epoch INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS result (
          id TEXT PRIMARY KEY NOT NULL,
          assignment_id TEXT NOT NULL,
          work_id TEXT NOT NULL,
          rev INTEGER NOT NULL,
          status TEXT NOT NULL,
          text TEXT NOT NULL,
          bytes INTEGER NOT NULL,
          sha256 TEXT NOT NULL,
          reason TEXT NOT NULL,
          produced_at_ms INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS notification (
          id TEXT PRIMARY KEY NOT NULL,
          assignment_id TEXT NOT NULL,
          work_id TEXT NOT NULL,
          rev INTEGER NOT NULL,
          result_id TEXT NOT NULL,
          target_connection TEXT NOT NULL,
          target_thread TEXT NOT NULL,
          payload_text TEXT NOT NULL,
          delivery_id TEXT NOT NULL,
          state TEXT NOT NULL,
          created_at_ms INTEGER NOT NULL,
          sending_at_ms INTEGER,
          accepted_at_ms INTEGER,
          observed_at_ms INTEGER,
          continued_at_ms INTEGER,
          last_error TEXT,
          owner_epoch INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS addressed_delivery (
          id TEXT PRIMARY KEY NOT NULL,
          result_id TEXT NOT NULL,
          work_id TEXT NOT NULL,
          rev INTEGER NOT NULL,
          assignment_id TEXT NOT NULL,
          attempt_id TEXT,
          recipient_id TEXT NOT NULL,
          logical_session_id TEXT NOT NULL,
          target_connection TEXT NOT NULL,
          target_thread TEXT NOT NULL,
          recipient_work_id TEXT NOT NULL,
          recipient_rev INTEGER NOT NULL,
          grant_id TEXT NOT NULL,
          continuation INTEGER NOT NULL,
          visibility TEXT NOT NULL,
          state TEXT NOT NULL,
          created_at_ms INTEGER NOT NULL,
          sending_at_ms INTEGER,
          accepted_at_ms INTEGER,
          observed_at_ms INTEGER,
          read_at_ms INTEGER,
          received_at_ms INTEGER,
          receipt_id TEXT,
          last_error TEXT,
          owner_epoch INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS continuation (
          id TEXT PRIMARY KEY NOT NULL,
          notification_id TEXT NOT NULL,
          work_id TEXT NOT NULL,
          rev INTEGER NOT NULL,
          native_thread TEXT NOT NULL,
          turn_id TEXT NOT NULL,
          parent_turn TEXT,
          root_turn TEXT,
          started_at_ms INTEGER NOT NULL,
          completed_at_ms INTEGER,
          state TEXT NOT NULL,
          final_text TEXT
        );
        CREATE TABLE IF NOT EXISTS native_connection (
          id TEXT PRIMARY KEY NOT NULL,
          adapter TEXT NOT NULL,
          pid INTEGER NOT NULL,
          cli_version TEXT,
          home_reported TEXT,
          thread_id TEXT,
          status TEXT NOT NULL,
          started_at_ms INTEGER NOT NULL,
          ended_at_ms INTEGER,
          owner_epoch INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS primary_intent (
          work_id TEXT NOT NULL, rev INTEGER NOT NULL, owner_epoch INTEGER NOT NULL,
          connection_id TEXT NOT NULL, phase TEXT NOT NULL, state TEXT NOT NULL,
          updated_at_ms INTEGER NOT NULL, PRIMARY KEY(work_id,rev)
        );
        CREATE TABLE IF NOT EXISTS event (
          id TEXT PRIMARY KEY NOT NULL,
          work_id TEXT NOT NULL,
          kind TEXT NOT NULL,
          producer TEXT NOT NULL,
          adapter_version TEXT NOT NULL,
          epistemic TEXT NOT NULL,
          observed INTEGER NOT NULL,
          refs_json TEXT NOT NULL,
          payload_json TEXT NOT NULL,
          created_at_ms INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS assignment_work_rev ON assignment(work_id, rev);
        CREATE INDEX IF NOT EXISTS assignment_hash ON assignment(work_id, rev, payload_hash);
        CREATE INDEX IF NOT EXISTS attempt_assignment ON attempt(assignment_id);
        CREATE INDEX IF NOT EXISTS result_assignment ON result(assignment_id);
        CREATE UNIQUE INDEX IF NOT EXISTS result_assignment_unique ON result(assignment_id);
        CREATE UNIQUE INDEX IF NOT EXISTS notification_result_unique ON notification(result_id);
        CREATE UNIQUE INDEX IF NOT EXISTS continuation_notification_unique ON continuation(notification_id);
        CREATE INDEX IF NOT EXISTS notification_work_rev ON notification(work_id, rev);
        CREATE UNIQUE INDEX IF NOT EXISTS addressed_delivery_result_recipient ON addressed_delivery(result_id, recipient_id);
        CREATE INDEX IF NOT EXISTS addressed_delivery_recipient ON addressed_delivery(recipient_id, created_at_ms);
        CREATE INDEX IF NOT EXISTS addressed_delivery_work ON addressed_delivery(work_id, rev);
        CREATE INDEX IF NOT EXISTS event_work ON event(work_id, created_at_ms);
        "#,
    )?;
    let current: Option<String> = conn
        .query_row("SELECT value FROM meta WHERE key='schema'", [], |r| r.get(0))
        .optional()?;
    match current.as_deref() {
        None => {
            conn.execute(
                "INSERT INTO meta(key,value) VALUES('schema',?1)",
                params![SCHEMA.to_string()],
            )?;
        }
        Some(v) if v.parse::<u32>().ok() == Some(SCHEMA) => {}
        Some(v) if v.parse::<u32>().ok() == Some(MIGRATABLE_SCHEMA) => {
            // The accepted schema 2 body is unchanged; only the addressed
            // delivery table/indexes above are additive.  The owner transaction
            // records the new marker after the exact layout is verified.
            conn.execute(
                "UPDATE meta SET value=?1 WHERE key='schema'",
                params![SCHEMA.to_string()],
            )?;
        }
        Some(v) => {
            return Err(ControlError::Schema(format!(
                "control schema {v} is not {SCHEMA}"
            )));
        }
    }
    Ok(())
}

impl Store {
    pub fn preflight(home: &Path) -> Result<()> {
        let mut pair = crate::source_copy::SourcePair::open(&home.join(DB_FILE), std::time::Instant::now())?;
        if !pair.empty() { pair.inspect(false, |conn, _| verify_schema_compatible(conn))?; }
        pair.verify()
    }
    pub(crate) fn open_owner(home: &Path, lease: Arc<OwnerLease>) -> Result<Self> {
        let path = home.join(DB_FILE);
        let nonempty = match std::fs::metadata(&path) {
            Ok(m) => m.len() != 0,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(_) => return Err(ControlError::Io("control database metadata unavailable".into())),
        };
        if nonempty {
            Self::preflight(home)?;
        }
        let mut conn = Connection::open(&path)
            .map_err(|_| ControlError::Io("control database cannot be opened".into()))?;
        configure(&conn)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        init_schema(&tx)?;
        tx.commit()?;
        verify_schema(&conn)?;
        Ok(Self { conn:crate::source_copy::OwnedConnection::live(conn), home: home.to_path_buf(), observer: false, _lease: Some(lease) })
    }

    /// Observer open: never creates control state and never starts work.  SQLite
    /// reads a bounded private owned DB+WAL copy. SQLite never opens the source.
    pub fn open_observer(home: &Path) -> Result<Self> {
        let path = home.join(DB_FILE);
        if !path.exists() {
            return Err(ControlError::NotFound(format!(
                "no control database at {}",
                path.display()
            )));
        }
        let mut pair = crate::source_copy::SourcePair::open(&path, std::time::Instant::now())?;
        let conn = pair.connection()?;
        verify_schema_compatible(&conn)?;
        pair.verify()?;
        Ok(Self {
            conn,
            home: home.to_path_buf(),
            observer: true,
            _lease: None,
        })
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn has_primary_intent(&self, work: &str, revision: u64) -> Result<bool> {
        Ok(self.conn.query_row("SELECT EXISTS(SELECT 1 FROM primary_intent WHERE work_id=?1 AND rev=?2)", params![work,revision as i64], |r| r.get(0))?)
    }
    pub fn begin_primary_intent(&mut self, work: &str, revision: u64, epoch: i64, connection: &str) -> Result<()> {
        self.require_writer()?;
        self.conn.execute("INSERT INTO primary_intent(work_id,rev,owner_epoch,connection_id,phase,state,updated_at_ms) VALUES(?1,?2,?3,?4,'launch','presend',?5)",params![work,revision as i64,epoch,connection,now_ms()])?;
        Ok(())
    }
    pub fn primary_phase(&mut self, work: &str, revision: u64, phase: &str, state: &str) -> Result<()> {
        self.require_writer()?;
        self.conn.execute("UPDATE primary_intent SET phase=?1,state=?2,updated_at_ms=?3 WHERE work_id=?4 AND rev=?5",params![phase,state,now_ms(),work,revision as i64])?;
        Ok(())
    }

    pub fn is_observer(&self) -> bool {
        self.observer
    }

    fn require_writer(&self) -> Result<()> {
        if self.observer || self._lease.is_none() {
            return Err(ControlError::Authority(
                "observer connection is read-only and cannot perform owner effects".to_string(),
            ));
        }
        Ok(())
    }

    /// Test-only seam used to install a SQLite trigger for transaction-fault
    /// tests.  It does not bypass the owner flag; callers can mutate only their
    /// own temporary home.
    #[doc(hidden)]
    pub fn raw_conn(&self) -> &Connection {
        &self.conn
    }

    pub fn begin_owner_epoch(&mut self, pid: u32) -> Result<i64> {
        self.require_writer()?;
        self.conn.execute(
            "INSERT INTO owner_epoch(pid,started_at_ms) VALUES(?1,?2)",
            params![pid as i64, now_ms()],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn current_owner_epoch(&self) -> Result<Option<i64>> {
        Ok(self
            .conn
            .query_row("SELECT MAX(epoch) FROM owner_epoch", [], |r| {
                r.get::<_, Option<i64>>(0)
            })
            .optional()?
            .flatten())
    }

    /// Mark states left by a previous owner as Unknown.  This never retries and
    /// never treats native absence/idle as proof that an effect did not happen.
    pub fn recover_after_crash(&mut self, epoch: i64) -> Result<RecoveryReport> {
        self.require_writer()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = now_ms();
        tx.execute("UPDATE primary_intent SET state='unknown_after_crash',updated_at_ms=?1 WHERE owner_epoch<>?2 AND state IN ('presend','in_flight','accepted')", params![now,epoch])?;
        let unknown_attempts = tx.execute(
            "UPDATE attempt SET state=?1, ended_at_ms=?2, \
             diagnostic='previous owner ended while possibly-sent; no automatic retry' \
             WHERE owner_epoch<>?3 AND state IN (?4,?5)",
            params![
                attempt_state::UNKNOWN_AFTER_CRASH,
                now,
                epoch,
                attempt_state::PRESEND,
                attempt_state::RUNNING
            ],
        )?;
        let unknown_notifications = tx.execute(
            "UPDATE notification SET state=?1, last_error=?2 \
             WHERE owner_epoch<>?3 AND state=?4",
            params![
                notification_state::UNKNOWN,
                "previous owner ended after the possibly-sent marker; no automatic retry",
                epoch,
                notification_state::SENDING
            ],
        )?;
        tx.execute("UPDATE continuation SET state='unknown_after_crash' WHERE state='started' AND notification_id IN (SELECT id FROM notification WHERE owner_epoch<>?1)",params![epoch])?;
        tx.execute("UPDATE notification SET state='unknown' WHERE owner_epoch<>?1 AND state IN ('accepted','observed')",params![epoch])?;
        let unknown_deliveries = tx.execute(
            "UPDATE addressed_delivery SET state=?1, last_error=?2 \
             WHERE owner_epoch<>?3 AND state=?4",
            params![
                delivery_state::UNKNOWN,
                "previous owner ended after the possibly-sent addressed marker; no automatic retry",
                epoch,
                delivery_state::SENDING
            ],
        )?;
        let unknown_assignments = tx.execute(
            "UPDATE assignment SET state=?1 \
             WHERE id IN (SELECT assignment_id FROM attempt WHERE state=?2)",
            params![
                assignment_state::UNKNOWN,
                attempt_state::UNKNOWN_AFTER_CRASH
            ],
        )?;
        let stale_connections = tx.execute(
            "UPDATE native_connection SET status=?1, ended_at_ms=?2 \
             WHERE owner_epoch<>?3 AND status=?4",
            params!["unknown_after_crash", now, epoch, "running"],
        )?;
        let report = RecoveryReport {
            unknown_attempts,
            unknown_notifications,
            unknown_assignments,
            stale_connections,
            unknown_deliveries,
        };
        let event = EventDraft::host(
            "",
            "owner.recovery",
            "control/owner",
            env!("CARGO_PKG_VERSION"),
            json!({}),
            json!(report),
        );
        insert_event(&tx, &event.into_event())?;
        tx.commit()?;
        Ok(report)
    }

    pub fn issue_work(
        &mut self,
        req: &StartRequest,
        _epoch: i64,
    ) -> Result<StartView> {
        self.require_writer()?;
        validate_start(req)?;
        let work_id = new_id("work");
        let revision = 1u64;
        let grant_id = new_id("grant");
        let now = now_ms();
        let task_hash = BoundTask {
            task: req.allowed_task.clone(),
        }
        .hash();
        let work = Work {
            id: work_id.clone(),
            project: req.project.clone(),
            scope: req.scope.clone(),
            created_at_ms: now,
            revoked_at_ms: None,
            revoke_reason: None,
        };
        let rev = Revision {
            work_id: work_id.clone(),
            revision,
            created_at_ms: now,
            authority: req.authority.clone(),
            state: revision_state::OPEN.to_string(),
        };
        let grant = Grant {
            id: grant_id.clone(),
            work_id: work_id.clone(),
            revision,
            destination: req.destination.clone(),
            scope: req.scope.clone(),
            allowed_task: req.allowed_task.clone(),
            allowed_task_hash: task_hash.clone(),
            max_assignments: req.max_assignments,
            used_assignments: 0,
            continuation: req.continuation,
            created_at_ms: now,
            revoked_at_ms: None,
            authority: req.authority.clone(),
            execution_policy: policy_for(req)?,
        };
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO work(id,project,scope,created_at_ms) VALUES(?1,?2,?3,?4)",
            params![work.id, work.project, work.scope, work.created_at_ms],
        )?;
        tx.execute(
            "INSERT INTO revision(work_id,rev,created_at_ms,authority,state) \
             VALUES(?1,?2,?3,?4,?5)",
            params![rev.work_id, rev.revision as i64, rev.created_at_ms, rev.authority, rev.state],
        )?;
        tx.execute(
            "INSERT INTO grant(id,work_id,rev,destination,scope,allowed_task,allowed_task_hash,\
             max_assignments,used_assignments,continuation,created_at_ms,revoked_at_ms,authority,execution_policy) \
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,0,?9,?10,NULL,?11,?12)",
            params![
                grant.id,
                grant.work_id,
                grant.revision as i64,
                grant.destination,
                grant.scope,
                grant.allowed_task,
                grant.allowed_task_hash,
                grant.max_assignments as i64,
                if grant.continuation { 1 } else { 0 },
                grant.created_at_ms,
                grant.authority,
                serde_json::to_string(&grant.execution_policy).map_err(|_| ControlError::Schema("invalid execution policy".into()))?
            ],
        )?;
        let refs = json!({
            "work_id": work.id,
            "revision": revision,
            "grant_id": grant.id,
            "task_hash": task_hash,
            "destination": grant.destination,
            "max_assignments": grant.max_assignments,
            "continuation": grant.continuation,
        });
        insert_event(
            &tx,
            &EventDraft::host(
                &work.id,
                "work.started",
                "control/owner",
                env!("CARGO_PKG_VERSION"),
                refs.clone(),
                json!({"project": work.project, "scope": work.scope}),
            )
            .into_event(),
        )?;
        insert_event(
            &tx,
            &EventDraft::host(
                &work.id,
                "grant.issued",
                "control/owner",
                env!("CARGO_PKG_VERSION"),
                refs,
                json!({"authority": grant.authority}),
            )
            .into_event(),
        )?;
        tx.commit()?;
        Ok(StartView {
            work,
            revision: rev,
            grant,
        })
    }

    /// Explicit trusted revision.  Old grants are closed; a late result for an
    /// old revision remains inspectable but cannot open the new revision.
    pub fn add_revision(
        &mut self,
        work_id: &str,
        req: &StartRequest,
        epoch: i64,
    ) -> Result<StartView> {
        self.require_writer()?;
        validate_start(req)?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let work = load_work_tx(&tx, work_id)?
            .ok_or_else(|| ControlError::NotFound(format!("unknown work {work_id}")))?;
        if work.revoked_at_ms.is_some() {
            return Err(ControlError::Authority(
                "revoked work cannot receive a new revision by this path".to_string(),
            ));
        }
        let current: i64 = tx.query_row(
            "SELECT COALESCE(MAX(rev),0) FROM revision WHERE work_id=?1",
            params![work_id],
            |r| r.get(0),
        )?;
        let revision = (current as u64).saturating_add(1);
        let now = now_ms();
        let grant_id = new_id("grant");
        let task_hash = BoundTask {
            task: req.allowed_task.clone(),
        }
        .hash();
        tx.execute(
            "UPDATE revision SET state=?1 WHERE work_id=?2 AND state=?3",
            params![revision_state::SUPERSEDED, work_id, revision_state::OPEN],
        )?;
        tx.execute(
            "UPDATE grant SET revoked_at_ms=?1 WHERE work_id=?2 AND revoked_at_ms IS NULL",
            params![now, work_id],
        )?;
        let rev = Revision {
            work_id: work_id.to_string(),
            revision,
            created_at_ms: now,
            authority: req.authority.clone(),
            state: revision_state::OPEN.to_string(),
        };
        let grant = Grant {
            id: grant_id,
            work_id: work_id.to_string(),
            revision,
            destination: req.destination.clone(),
            scope: req.scope.clone(),
            allowed_task: req.allowed_task.clone(),
            allowed_task_hash: task_hash.clone(),
            max_assignments: req.max_assignments,
            used_assignments: 0,
            continuation: req.continuation,
            created_at_ms: now,
            revoked_at_ms: None,
            authority: req.authority.clone(),
            execution_policy: policy_for(req)?,
        };
        tx.execute(
            "INSERT INTO revision(work_id,rev,created_at_ms,authority,state) \
             VALUES(?1,?2,?3,?4,?5)",
            params![rev.work_id, rev.revision as i64, rev.created_at_ms, rev.authority, rev.state],
        )?;
        tx.execute(
            "INSERT INTO grant(id,work_id,rev,destination,scope,allowed_task,allowed_task_hash,\
             max_assignments,used_assignments,continuation,created_at_ms,revoked_at_ms,authority,execution_policy) \
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,0,?9,?10,NULL,?11,?12)",
            params![
                grant.id,
                grant.work_id,
                grant.revision as i64,
                grant.destination,
                grant.scope,
                grant.allowed_task,
                grant.allowed_task_hash,
                grant.max_assignments as i64,
                if grant.continuation { 1 } else { 0 },
                grant.created_at_ms,
                grant.authority,
                serde_json::to_string(&grant.execution_policy).map_err(|_| ControlError::Schema("invalid execution policy".into()))?
            ],
        )?;
        insert_event(
            &tx,
            &EventDraft::host(
                work_id,
                "revision.opened",
                "control/owner",
                env!("CARGO_PKG_VERSION"),
                json!({"work_id": work_id, "revision": revision, "grant_id": grant.id, "task_hash": task_hash}),
                json!({"authority": req.authority, "epoch": epoch}),
            )
            .into_event(),
        )?;
        tx.commit()?;
        Ok(StartView {
            work,
            revision: rev,
            grant,
        })
    }

    pub fn revoke(
        &mut self,
        work_id: &str,
        reason: &str,
        requester: &str,
    ) -> Result<RevokeReport> {
        self.require_writer()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let work = load_work_tx(&tx, work_id)?
            .ok_or_else(|| ControlError::NotFound(format!("unknown work {work_id}")))?;
        let now = now_ms();
        if work.revoked_at_ms.is_some() {
            let report = RevokeReport {
                work_id: work_id.to_string(),
                changed: false,
                revoked_at_ms: work.revoked_at_ms.unwrap_or(now),
                assignments_marked_revoked: 0,
                notifications_blocked: 0,
                addressed_blocked: 0,
            };
            tx.commit()?;
            return Ok(report);
        }
        tx.execute(
            "UPDATE work SET revoked_at_ms=?1, revoke_reason=?2 WHERE id=?3",
            params![now, reason, work_id],
        )?;
        let revisions = tx.execute(
            "UPDATE revision SET state=?1 WHERE work_id=?2 AND state IN (?3,?4)",
            params![
                revision_state::REVOKED,
                work_id,
                revision_state::OPEN,
                revision_state::SUPERSEDED
            ],
        )?;
        tx.execute(
            "UPDATE grant SET revoked_at_ms=?1 WHERE work_id=?2 AND revoked_at_ms IS NULL",
            params![now, work_id],
        )?;
        let assignments = tx.execute(
            "UPDATE assignment SET state=?1 WHERE work_id=?2 AND state IN (?3,?4,?5)",
            params![
                assignment_state::REVOKED,
                work_id,
                assignment_state::ACCEPTED,
                assignment_state::WORKER_RUNNING,
                assignment_state::UNKNOWN
            ],
        )?;
        let notifications = tx.execute(
            "UPDATE notification SET state=?1, last_error=?2 \
             WHERE work_id=?3 AND state=?4",
            params![
                notification_state::BLOCKED,
                "work revoked before the return was sent",
                work_id,
                notification_state::PENDING
            ],
        )?;
        // A `sending` row is already possibly sent.  Leave it for the runtime to
        // classify Unknown; revocation cannot retract a native effect.
        // A recipient may be in another work/tab; revoking either side holds the
        // dependent model effect while leaving visibility/read evidence intact.
        let addressed = tx.execute(
            "UPDATE addressed_delivery SET state=?1, last_error=?2 \
             WHERE (work_id=?3 OR recipient_work_id=?3) AND state=?4",
            params![
                delivery_state::BLOCKED,
                "work or recipient authority revoked before the addressed effect",
                work_id,
                delivery_state::PENDING
            ],
        )?;
        insert_event(
            &tx,
            &EventDraft::host(
                work_id,
                "revoke.applied",
                "control/owner",
                env!("CARGO_PKG_VERSION"),
                json!({"work_id": work_id, "revision_state_changed": revisions}),
                json!({
                    "reason": reason,
                    "requester": requester,
                    "assignments_marked_revoked": assignments,
                    "notifications_blocked": notifications,
                    "addressed_blocked": addressed,
                    "native_cancellation_claimed": false
                }),
            )
            .into_event(),
        )?;
        tx.commit()?;
        Ok(RevokeReport {
            work_id: work_id.to_string(),
            changed: true,
            revoked_at_ms: now,
            assignments_marked_revoked: assignments,
            notifications_blocked: notifications,
            addressed_blocked: addressed,
        })
    }

    pub fn load_work(&self, work_id: &str) -> Result<Option<Work>> {
        load_work_tx(&self.conn, work_id)
    }

    pub fn load_current_revision(&self, work_id: &str) -> Result<Option<Revision>> {
        let mut stmt = self.conn.prepare(
            "SELECT work_id,rev,created_at_ms,authority,state FROM revision \
             WHERE work_id=?1 ORDER BY rev DESC LIMIT 1",
        )?;
        let row = stmt
            .query_row(params![work_id], map_revision)
            .optional()?;
        Ok(row)
    }

    pub fn load_grant_for_revision(&self, work_id: &str, rev: u64) -> Result<Option<Grant>> {
        let mut stmt = self.conn.prepare(
            "SELECT id,work_id,rev,destination,scope,allowed_task,allowed_task_hash,\
             max_assignments,used_assignments,continuation,created_at_ms,revoked_at_ms,authority,execution_policy \
             FROM grant WHERE work_id=?1 AND rev=?2 ORDER BY created_at_ms DESC LIMIT 1",
        )?;
        Ok(stmt
            .query_row(params![work_id, rev as i64], map_grant)
            .optional()?)
    }

    pub fn load_grant(&self, grant_id: &str) -> Result<Option<Grant>> {
        let mut stmt = self.conn.prepare(
            "SELECT id,work_id,rev,destination,scope,allowed_task,allowed_task_hash,\
             max_assignments,used_assignments,continuation,created_at_ms,revoked_at_ms,authority,execution_policy \
             FROM grant WHERE id=?1",
        )?;
        Ok(stmt.query_row(params![grant_id], map_grant).optional()?)
    }

    pub fn load_binding(&self, binding_id: &str) -> Result<Option<NativeBinding>> {
        let mut stmt = self.conn.prepare(
            "SELECT id,work_id,rev,adapter,adapter_version,connection_id,thread_id,\
             model_reported,effort_reported,cwd,created_at_ms FROM binding WHERE id=?1",
        )?;
        Ok(stmt.query_row(params![binding_id], map_binding).optional()?)
    }

    pub fn binding_for_revision(
        &self,
        work_id: &str,
        rev: u64,
    ) -> Result<Option<NativeBinding>> {
        let mut stmt = self.conn.prepare(
            "SELECT id,work_id,rev,adapter,adapter_version,connection_id,thread_id,\
             model_reported,effort_reported,cwd,created_at_ms FROM binding \
             WHERE work_id=?1 AND rev=?2 ORDER BY created_at_ms DESC LIMIT 1",
        )?;
        Ok(stmt
            .query_row(params![work_id, rev as i64], map_binding)
            .optional()?)
    }

    pub fn load_assignment(&self, assignment_id: &str) -> Result<Option<Assignment>> {
        let mut stmt = self.conn.prepare(
            "SELECT id,work_id,rev,grant_id,binding_id,origin_connection,origin_thread,\
             origin_turn,origin_call,payload_hash,payload_json,state,ack_json,created_at_ms \
             FROM assignment WHERE id=?1",
        )?;
        Ok(stmt
            .query_row(params![assignment_id], map_assignment)
            .optional()?)
    }

    pub fn load_assignment_for_call(
        &self,
        connection_id: &str,
        call_id: &str,
    ) -> Result<Option<Assignment>> {
        let mut stmt = self.conn.prepare(
            "SELECT a.id,a.work_id,a.rev,a.grant_id,a.binding_id,a.origin_connection,\
             a.origin_thread,a.origin_turn,a.origin_call,a.payload_hash,a.payload_json,\
             a.state,a.ack_json,a.created_at_ms \
             FROM assignment a JOIN call_alias c ON c.assignment_id=a.id \
             WHERE c.connection_id=?1 AND c.call_id=?2",
        )?;
        Ok(stmt
            .query_row(params![connection_id, call_id], map_assignment)
            .optional()?)
    }

    pub fn load_attempt(&self, attempt_id: &str) -> Result<Option<Attempt>> {
        let mut stmt = self.conn.prepare(
            "SELECT id,assignment_id,work_id,rev,binding_id,destination,adapter_version,\
             route_json,state,presend_at_ms,started_at_ms,ended_at_ms,pid,native_session,\
             exit_code,diagnostic,native_cancel_requested_at_ms,native_terminal \
             FROM attempt WHERE id=?1",
        )?;
        Ok(stmt.query_row(params![attempt_id], map_attempt).optional()?)
    }

    pub fn attempt_for_assignment(&self, assignment_id: &str) -> Result<Option<Attempt>> {
        let mut stmt = self.conn.prepare(
            "SELECT id,assignment_id,work_id,rev,binding_id,destination,adapter_version,\
             route_json,state,presend_at_ms,started_at_ms,ended_at_ms,pid,native_session,\
             exit_code,diagnostic,native_cancel_requested_at_ms,native_terminal \
             FROM attempt WHERE assignment_id=?1 ORDER BY presend_at_ms DESC LIMIT 1",
        )?;
        Ok(stmt
            .query_row(params![assignment_id], map_attempt)
            .optional()?)
    }

    pub fn result_for_assignment(
        &self,
        assignment_id: &str,
    ) -> Result<Option<ResultArtifact>> {
        let mut stmt = self.conn.prepare(
            "SELECT id,assignment_id,work_id,rev,status,text,bytes,sha256,reason,produced_at_ms \
             FROM result WHERE assignment_id=?1 ORDER BY produced_at_ms DESC LIMIT 1",
        )?;
        Ok(stmt
            .query_row(params![assignment_id], map_result)
            .optional()?)
    }

    /// Stable public reference for a stored result, without copying its body.
    pub fn result_ref(&self, result_id: &str) -> Result<Option<ResultRef>> {
        let result = self
            .conn
            .query_row(
                "SELECT id,assignment_id,work_id,rev,status,text,bytes,sha256,reason,produced_at_ms \
                 FROM result WHERE id=?1",
                params![result_id],
                map_result,
            )
            .optional()?;
        let Some(result) = result else {
            return Ok(None);
        };
        let attempt_id = self
            .conn
            .query_row(
                "SELECT id FROM attempt WHERE assignment_id=?1 ORDER BY presend_at_ms DESC LIMIT 1",
                params![result.assignment_id],
                |r| r.get::<_, String>(0),
            )
            .optional()?;
        Ok(Some(result.result_ref(attempt_id)))
    }

    pub fn load_notification(&self, id: &str) -> Result<Option<Notification>> {
        let mut stmt = self.conn.prepare(
            "SELECT id,assignment_id,work_id,rev,result_id,target_connection,target_thread,\
             payload_text,delivery_id,state,created_at_ms,sending_at_ms,accepted_at_ms,\
             observed_at_ms,continued_at_ms,last_error \
             FROM notification WHERE id=?1",
        )?;
        Ok(stmt
            .query_row(params![id], map_notification)
            .optional()?)
    }

    pub fn notifications_for_work(&self, work_id: &str) -> Result<Vec<Notification>> {
        let mut stmt = self.conn.prepare(
            "SELECT id,assignment_id,work_id,rev,result_id,target_connection,target_thread,\
             payload_text,delivery_id,state,created_at_ms,sending_at_ms,accepted_at_ms,\
             observed_at_ms,continued_at_ms,last_error FROM notification \
             WHERE work_id=?1 ORDER BY created_at_ms",
        )?;
        let rows = stmt.query_map(params![work_id], map_notification)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn notification_for_assignment(
        &self,
        assignment_id: &str,
    ) -> Result<Option<Notification>> {
        let mut stmt = self.conn.prepare(
            "SELECT id,assignment_id,work_id,rev,result_id,target_connection,target_thread,\
             payload_text,delivery_id,state,created_at_ms,sending_at_ms,accepted_at_ms,\
             observed_at_ms,continued_at_ms,last_error FROM notification \
             WHERE assignment_id=?1 ORDER BY created_at_ms DESC LIMIT 1",
        )?;
        Ok(stmt
            .query_row(params![assignment_id], map_notification)
            .optional()?)
    }

    pub fn load_continuation(&self, id: &str) -> Result<Option<Continuation>> {
        let mut stmt = self.conn.prepare(
            "SELECT id,notification_id,work_id,rev,native_thread,turn_id,parent_turn,root_turn,\
             started_at_ms,completed_at_ms,state,final_text FROM continuation WHERE id=?1",
        )?;
        Ok(stmt
            .query_row(params![id], map_continuation)
            .optional()?)
    }

    pub fn record_native_connection(
        &mut self,
        conn: &NativeConnection,
        epoch: i64,
    ) -> Result<()> {
        self.require_writer()?;
        self.conn.execute(
            "INSERT INTO native_connection(id,adapter,pid,cli_version,home_reported,thread_id,\
             status,started_at_ms,ended_at_ms,owner_epoch) \
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                conn.id,
                conn.adapter,
                conn.pid as i64,
                conn.cli_version,
                conn.home_reported,
                conn.thread_id,
                conn.status,
                conn.started_at_ms,
                conn.ended_at_ms,
                epoch
            ],
        )?;
        Ok(())
    }

    pub fn update_native_connection(
        &mut self,
        id: &str,
        thread_id: Option<&str>,
        cli_version: Option<&str>,
        home_reported: Option<&str>,
        status: &str,
    ) -> Result<()> {
        self.require_writer()?;
        self.conn.execute(
            "UPDATE native_connection SET thread_id=COALESCE(?1,thread_id), \
             cli_version=COALESCE(?2,cli_version), home_reported=COALESCE(?3,home_reported), \
             status=?4, ended_at_ms=CASE WHEN ?4 IN ('exited','failed','unknown') THEN ?5 ELSE ended_at_ms END \
             WHERE id=?6",
            params![thread_id, cli_version, home_reported, status, now_ms(), id],
        )?;
        Ok(())
    }

    pub fn insert_binding(&mut self, binding: &NativeBinding) -> Result<()> {
        self.require_writer()?;
        self.conn.execute(
            "INSERT INTO binding(id,work_id,rev,adapter,adapter_version,connection_id,thread_id,\
             model_reported,effort_reported,cwd,created_at_ms) \
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![
                binding.id,
                binding.work_id,
                binding.revision as i64,
                binding.adapter,
                binding.adapter_version,
                binding.connection_id,
                binding.thread_id,
                binding.model_reported,
                binding.effort_reported,
                binding.cwd,
                binding.created_at_ms
            ],
        )?;
        let refs = json!({
            "work_id": binding.work_id,
            "revision": binding.revision,
            "binding_id": binding.id,
            "native_connection": binding.connection_id,
            "native_thread": binding.thread_id,
        });
        self.insert_event(EventDraft::host(
            &binding.work_id,
            "native.binding",
            "control/codex",
            &binding.adapter_version,
            refs,
            json!({
                "adapter": binding.adapter,
                "model_reported": binding.model_reported,
                "effort_reported": binding.effort_reported,
                "immutable": true
            }),
        ))?;
        Ok(())
    }

    /// Accept a dynamic-tool proposal under current authority.  All checks and
    /// the assignment + presend attempt marker commit in one immediate
    /// transaction.  The model cannot widen destination, task or grant.
    pub fn accept_assignment(
        &mut self,
        call: &ToolCall,
        binding: &NativeBinding,
        epoch: i64,
        route: &Value,
        adapter_version: &str,
    ) -> Result<AcceptOutcome> {
        self.require_writer()?;
        let stored = self.load_binding(&binding.id)?.ok_or_else(|| ControlError::Authority("unknown native binding".into()))?;
        if stored.work_id != binding.work_id || stored.revision != binding.revision
            || stored.connection_id != binding.connection_id || stored.thread_id != binding.thread_id
            || stored.cwd != binding.cwd || stored.adapter != binding.adapter
        { return Err(ControlError::Authority("immutable native binding mismatch".into())); }
        if call.tool != "fractal_delegate" {
            return Ok(AcceptOutcome::Rejected {
                code: "unknown_tool".into(),
                message: "only fractal_delegate is accepted".into(),
                expected_task: None,
            });
        }
        if call.payload.as_object().map(|o| o.len() != 1 || !o.contains_key("task")).unwrap_or(true)
            || call.payload.get("task").and_then(Value::as_str) != Some(call.task.as_str())
            || canonical_hash(&call.payload) != call.payload_hash {
            return Err(ControlError::Authority("native proposal payload integrity failed".into()));
        }
        if call.thread_id != binding.thread_id || call.connection_id != binding.connection_id {
            return Ok(AcceptOutcome::Rejected {
                code: "foreign_native_binding".into(),
                message: "tool call does not belong to the host-owned native thread".into(),
                expected_task: None,
            });
        }
        let recomputed = BoundTask {
            task: call.task.clone(),
        }
        .hash();
        if recomputed != call.payload_hash {
            return Ok(AcceptOutcome::Rejected {
                code: "payload_hash_mismatch".into(),
                message: "tool payload hash does not match the canonical task".into(),
                expected_task: None,
            });
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let work = load_work_tx(&tx, &binding.work_id)?
            .ok_or_else(|| ControlError::NotFound("binding work no longer exists".into()))?;
        let current: Revision = tx
            .query_row(
                "SELECT work_id,rev,created_at_ms,authority,state FROM revision \
                 WHERE work_id=?1 AND rev=?2",
                params![binding.work_id, binding.revision as i64],
                map_revision,
            )
            .optional()?
            .ok_or_else(|| ControlError::NotFound("binding revision no longer exists".into()))?;
        let grant: Grant = tx
            .query_row(
                "SELECT id,work_id,rev,destination,scope,allowed_task,allowed_task_hash,\
                 max_assignments,used_assignments,continuation,created_at_ms,revoked_at_ms,authority,execution_policy \
                 FROM grant WHERE work_id=?1 AND rev=?2 ORDER BY created_at_ms DESC LIMIT 1",
                params![binding.work_id, binding.revision as i64],
                map_grant,
            )
            .optional()?
            .ok_or_else(|| ControlError::NotFound("grant no longer exists".into()))?;
        let latest_rev: i64 = tx.query_row(
            "SELECT COALESCE(MAX(rev),0) FROM revision WHERE work_id=?1",
            params![binding.work_id],
            |r| r.get(0),
        )?;
        if work.revoked_at_ms.is_some() {
            return Ok(AcceptOutcome::Rejected {
                code: "revoked".into(),
                message: "work is revoked; no new assignment is permitted".into(),
                expected_task: None,
            });
        }
        if current.state != revision_state::OPEN || latest_rev != binding.revision as i64 {
            return Ok(AcceptOutcome::Rejected {
                code: "stale_revision".into(),
                message: "revision is no longer current/open".into(),
                expected_task: None,
            });
        }
        if grant.revoked_at_ms.is_some() {
            return Ok(AcceptOutcome::Rejected {
                code: "grant_revoked".into(),
                message: "grant is revoked".into(),
                expected_task: None,
            });
        }
        // Same native call ID is checked before task scope so a replay with a
        // different payload is a Conflict, not a misleading scope rejection.
        let prior_call = tx
            .query_row(
                "SELECT a.id,a.work_id,a.rev,a.grant_id,a.binding_id,a.origin_connection,\
                 a.origin_thread,a.origin_turn,a.origin_call,a.payload_hash,a.payload_json,\
                 a.state,a.ack_json,a.created_at_ms \
                 FROM assignment a JOIN call_alias c ON c.assignment_id=a.id \
                 WHERE c.connection_id=?1 AND c.call_id=?2",
                params![call.connection_id, call.call_id],
                map_assignment,
            )
            .optional()?;
        if let Some(existing) = prior_call {
            if existing.payload_hash != call.payload_hash {
                insert_event(
                    &tx,
                    &EventDraft::host(
                        &binding.work_id,
                        "assignment.conflict",
                        "control/owner",
                        env!("CARGO_PKG_VERSION"),
                        json!({"assignment_id": existing.id, "native_call": call.call_id}),
                        json!({"stored_hash": existing.payload_hash, "received_hash": call.payload_hash}),
                    )
                    .into_event(),
                )?;
                tx.commit()?;
                return Ok(AcceptOutcome::Conflict {
                    message: "same native call ID was reused with a different canonical payload"
                        .into(),
                });
            }
            tx.commit()?;
            return Ok(AcceptOutcome::Existing {
                ack: existing.ack_json.clone(),
                assignment: existing,
                reused_call: true,
            });
        }
        if call.task != grant.allowed_task {
            insert_event(
                &tx,
                &EventDraft::host(
                    &binding.work_id,
                    "assignment.rejected_task_scope",
                    "control/owner",
                    env!("CARGO_PKG_VERSION"),
                    json!({
                        "work_id": binding.work_id,
                        "revision": binding.revision,
                        "native_thread": call.thread_id,
                        "native_turn": call.turn_id,
                        "native_call": call.call_id,
                    }),
                    json!({
                        "offered_task_hash": call.payload_hash,
                        "allowed_task_hash": grant.allowed_task_hash,
                        "reason": "model-supplied task differs from the bounded grant"
                    }),
                )
                .into_event(),
            )?;
            tx.commit()?;
            return Ok(AcceptOutcome::Rejected {
                code: "task_out_of_scope".into(),
                message: "the task text is outside the exact bounded grant; copy expected_task verbatim"
                    .into(),
                expected_task: Some(grant.allowed_task.clone()),
            });
        }
        let same_intent = tx
            .query_row(
                "SELECT id,work_id,rev,grant_id,binding_id,origin_connection,origin_thread,\
                 origin_turn,origin_call,payload_hash,payload_json,state,ack_json,created_at_ms \
                 FROM assignment WHERE work_id=?1 AND rev=?2 AND payload_hash=?3 \
                 ORDER BY created_at_ms LIMIT 1",
                params![binding.work_id, binding.revision as i64, call.payload_hash],
                map_assignment,
            )
            .optional()?;
        if let Some(existing) = same_intent {
            tx.execute(
                "INSERT INTO call_alias(connection_id,call_id,assignment_id,payload_hash,created_at_ms) \
                 VALUES(?1,?2,?3,?4,?5)",
                params![
                    call.connection_id,
                    call.call_id,
                    existing.id,
                    call.payload_hash,
                    now_ms()
                ],
            )?;
            insert_event(
                &tx,
                &EventDraft::host(
                    &binding.work_id,
                    "assignment.reused_intent",
                    "control/owner",
                    env!("CARGO_PKG_VERSION"),
                    json!({"assignment_id": existing.id, "native_call": call.call_id}),
                    json!({"new_call_id": true, "new_effect": false}),
                )
                .into_event(),
            )?;
            tx.commit()?;
            return Ok(AcceptOutcome::Existing {
                ack: existing.ack_json.clone(),
                assignment: existing,
                reused_call: false,
            });
        }
        if grant.used_assignments >= grant.max_assignments {
            insert_event(
                &tx,
                &EventDraft::host(
                    &binding.work_id,
                    "assignment.grant_exhausted",
                    "control/owner",
                    env!("CARGO_PKG_VERSION"),
                    json!({"grant_id": grant.id, "native_call": call.call_id}),
                    json!({"used": grant.used_assignments, "max": grant.max_assignments}),
                )
                .into_event(),
            )?;
            tx.commit()?;
            return Ok(AcceptOutcome::Rejected {
                code: "grant_exhausted".into(),
                message: "this grant already spent its assignment authority".into(),
                expected_task: Some(grant.allowed_task.clone()),
            });
        }
        let now = now_ms();
        let assignment_id = new_id("asg");
        let attempt_id = new_id("att");
        let ack = json!({
            "status": "accepted",
            "assignment_id": assignment_id,
            "work_id": binding.work_id,
            "revision": binding.revision,
            "delivery": "pending",
            "note": "delegation accepted; the result will arrive later as fractal_result in this same native thread"
        })
        .to_string();
        let payload_json = BoundTask {
            task: call.task.clone(),
        }
        .value()
        .to_string();
        tx.execute(
            "UPDATE grant SET used_assignments=used_assignments+1 WHERE id=?1",
            params![grant.id],
        )?;
        tx.execute(
            "INSERT INTO assignment(id,work_id,rev,grant_id,binding_id,origin_connection,\
             origin_thread,origin_turn,origin_call,payload_hash,payload_json,state,ack_json,created_at_ms) \
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
            params![
                assignment_id,
                binding.work_id,
                binding.revision as i64,
                grant.id,
                binding.id,
                call.connection_id,
                call.thread_id,
                call.turn_id,
                call.call_id,
                call.payload_hash,
                payload_json,
                assignment_state::ACCEPTED,
                ack,
                now
            ],
        )?;
        tx.execute(
            "INSERT INTO call_alias(connection_id,call_id,assignment_id,payload_hash,created_at_ms) \
             VALUES(?1,?2,?3,?4,?5)",
            params![call.connection_id, call.call_id, assignment_id, call.payload_hash, now],
        )?;
        tx.execute(
            "INSERT INTO attempt(id,assignment_id,work_id,rev,binding_id,destination,\
             adapter_version,route_json,state,presend_at_ms,owner_epoch) \
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![
                attempt_id,
                assignment_id,
                binding.work_id,
                binding.revision as i64,
                binding.id,
                grant.destination,
                adapter_version,
                crate::ids::canonical_json(route),
                attempt_state::PRESEND,
                now,
                epoch
            ],
        )?;
        let refs = json!({
            "work_id": binding.work_id,
            "revision": binding.revision,
            "grant_id": grant.id,
            "binding_id": binding.id,
            "assignment_id": assignment_id,
            "attempt_id": attempt_id,
            "native_connection": call.connection_id,
            "native_thread": call.thread_id,
            "native_turn": call.turn_id,
            "native_call": call.call_id,
        });
        insert_event(
            &tx,
            &EventDraft::host(
                &binding.work_id,
                "assignment.accepted",
                "control/owner",
                env!("CARGO_PKG_VERSION"),
                refs.clone(),
                json!({
                    "task_hash": call.payload_hash,
                    "destination": grant.destination,
                    "used_assignments": grant.used_assignments + 1,
                    "max_assignments": grant.max_assignments,
                }),
            )
            .into_event(),
        )?;
        insert_event(
            &tx,
            &EventDraft::host(
                &binding.work_id,
                "attempt.presend",
                "control/owner",
                env!("CARGO_PKG_VERSION"),
                refs,
                json!({
                    "destination": grant.destination,
                    "possibly_sent": true,
                    "automatic_retry": false
                }),
            )
            .into_event(),
        )?;
        let assignment: Assignment = tx.query_row(
            "SELECT id,work_id,rev,grant_id,binding_id,origin_connection,origin_thread,\
             origin_turn,origin_call,payload_hash,payload_json,state,ack_json,created_at_ms \
             FROM assignment WHERE id=?1",
            params![assignment_id],
            map_assignment,
        )?;
        let attempt: Attempt = tx.query_row(
            "SELECT id,assignment_id,work_id,rev,binding_id,destination,adapter_version,\
             route_json,state,presend_at_ms,started_at_ms,ended_at_ms,pid,native_session,\
             exit_code,diagnostic,native_cancel_requested_at_ms,native_terminal \
             FROM attempt WHERE id=?1",
            params![attempt_id],
            map_attempt,
        )?;
        tx.commit()?;
        Ok(AcceptOutcome::Accepted {
            ack,
            assignment,
            attempt,
        })
    }

    pub fn record_attempt_started(
        &mut self,
        attempt_id: &str,
        pid: u32,
        native_session: Option<&str>,
    ) -> Result<()> {
        self.require_writer()?;
        self.conn.execute(
            "UPDATE attempt SET state=?1, started_at_ms=?2, pid=?3, native_session=?4 \
             WHERE id=?5 AND state=?6",
            params![
                attempt_state::RUNNING,
                now_ms(),
                pid as i64,
                native_session,
                attempt_id,
                attempt_state::PRESEND
            ],
        )?;
        let attempt = self.load_attempt(attempt_id)?.ok_or_else(|| {
            ControlError::NotFound(format!("unknown attempt {attempt_id}"))
        })?;
        self.insert_event(EventDraft::host(
            &attempt.work_id,
            "attempt.started",
            "control/owner",
            &attempt.adapter_version,
            json!({
                "work_id": attempt.work_id,
                "revision": attempt.revision,
                "assignment_id": attempt.assignment_id,
                "attempt_id": attempt.id,
                "pid": pid,
            }),
            json!({"native_session": native_session}),
        ))?;
        Ok(())
    }

    pub fn finish_attempt(
        &mut self,
        attempt_id: &str,
        state: &str,
        exit_code: Option<i32>,
        diagnostic: Option<&str>,
    ) -> Result<()> {
        self.require_writer()?;
        self.conn.execute(
            "UPDATE attempt SET state=?1, ended_at_ms=?2, exit_code=?3, diagnostic=?4 WHERE id=?5",
            params![state, now_ms(), exit_code, diagnostic, attempt_id],
        )?;
        if let Some(attempt) = self.load_attempt(attempt_id)? {
            self.insert_event(EventDraft::host(
                &attempt.work_id,
                "attempt.terminal",
                "control/owner",
                &attempt.adapter_version,
                json!({
                    "work_id": attempt.work_id,
                    "revision": attempt.revision,
                    "assignment_id": attempt.assignment_id,
                    "attempt_id": attempt.id,
                    "pid": attempt.pid,
                }),
                json!({
                    "state": state,
                    "exit_code": exit_code,
                    "diagnostic": diagnostic,
                }),
            ))?;
        }
        Ok(())
    }

    pub fn mark_attempt_cancel_requested(&mut self, attempt_id: &str, detail: &str) -> Result<()> {
        self.require_writer()?;
        self.conn.execute(
            "UPDATE attempt SET native_cancel_requested_at_ms=?1, diagnostic=COALESCE(diagnostic,?2) WHERE id=?3",
            params![now_ms(), detail, attempt_id],
        )?;
        if let Some(attempt) = self.load_attempt(attempt_id)? {
            self.insert_event(EventDraft::host(
                &attempt.work_id,
                "attempt.native_cancel_requested",
                "control/owner",
                &attempt.adapter_version,
                json!({"work_id": attempt.work_id, "assignment_id": attempt.assignment_id, "attempt_id": attempt.id}),
                json!({"policy_revoked": true, "native_terminal_claimed": false, "detail": detail}),
            ))?;
        }
        Ok(())
    }

    pub fn mark_attempt_native_terminal(&mut self, attempt_id: &str, terminal: &str) -> Result<()> {
        self.require_writer()?;
        self.conn.execute(
            "UPDATE attempt SET native_terminal=?1 WHERE id=?2",
            params![terminal, attempt_id],
        )?;
        Ok(())
    }

    pub fn set_attempt_session(&mut self, attempt_id: &str, session_id: &str) -> Result<()> {
        self.require_writer()?;
        self.conn.execute(
            "UPDATE attempt SET native_session=?1 WHERE id=?2",
            params![truncate_utf8(session_id, 256), attempt_id],
        )?;
        Ok(())
    }

    /// Atomic result + durable pending notification.  If the work was revoked or
    /// the revision superseded in the meantime, the artifact is preserved as
    /// stale and the notification is blocked; it cannot reopen old work.
    pub fn record_result_and_notification(
        &mut self,
        result: ResultArtifact,
        notification: Notification,
        epoch: i64,
    ) -> Result<(ResultArtifact, Notification)> {
        let (result, notification, _) =
            self.record_result_with_recipients(result, Some(notification), Vec::new(), epoch)?;
        Ok((
            result,
            notification.expect("notification was committed in the same transaction"),
        ))
    }

    /// Store one immutable result once and commit one independent durable
    /// delivery row per explicitly frozen recipient.  The legacy parent
    /// notification (when supplied) remains a distinct return leg; an addressed
    /// recipient that has no continuation right gets visibility/read evidence
    /// only and never a synthesized model turn.
    pub fn record_result_with_recipients(
        &mut self,
        mut result: ResultArtifact,
        mut notification: Option<Notification>,
        recipients: Vec<AddressedRecipient>,
        epoch: i64,
    ) -> Result<(ResultArtifact, Option<Notification>, Vec<AddressedDelivery>)> {
        self.require_writer()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let assignment: Assignment = tx
            .query_row(
                "SELECT id,work_id,rev,grant_id,binding_id,origin_connection,origin_thread,\
                 origin_turn,origin_call,payload_hash,payload_json,state,ack_json,created_at_ms \
                 FROM assignment WHERE id=?1",
                params![result.assignment_id],
                map_assignment,
            )
            .optional()?
            .ok_or_else(|| ControlError::NotFound("result assignment not found".into()))?;
        if assignment.work_id != result.work_id || assignment.revision != result.revision {
            return Err(ControlError::Conflict(
                "result does not match assignment work/revision".into(),
            ));
        }
        if let Some(notification) = notification.as_ref() {
            if notification.assignment_id != assignment.id
                || notification.work_id != assignment.work_id
                || notification.revision != assignment.revision
                || notification.target_connection != assignment.origin_connection
                || notification.target_thread != assignment.origin_thread
            {
                return Err(ControlError::Conflict(
                    "result notification does not match immutable assignment target".into(),
                ));
            }
        }
        let existing_result: Option<String> = tx
            .query_row(
                "SELECT id FROM result WHERE assignment_id=?1",
                params![result.assignment_id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(existing_id) = existing_result {
            return Err(ControlError::Conflict(format!(
                "assignment {} already has result {existing_id}; a duplicate return is not a new experience",
                result.assignment_id
            )));
        }
        let mut seen = std::collections::BTreeSet::new();
        for recipient in &recipients {
            if !seen.insert(recipient.recipient_id.as_str()) {
                return Err(ControlError::Conflict(format!(
                    "recipient {} appears more than once for one result",
                    recipient.recipient_id
                )));
            }
            validate_addressed_recipient(&tx, recipient)?;
        }
        let work = load_work_tx(&tx, &result.work_id)?
            .ok_or_else(|| ControlError::NotFound("result work not found".into()))?;
        let latest_rev: i64 = tx.query_row(
            "SELECT COALESCE(MAX(rev),0) FROM revision WHERE work_id=?1",
            params![result.work_id],
            |r| r.get(0),
        )?;
        let grant: Grant = tx
            .query_row(
                "SELECT id,work_id,rev,destination,scope,allowed_task,allowed_task_hash,\
                 max_assignments,used_assignments,continuation,created_at_ms,revoked_at_ms,authority,execution_policy \
                 FROM grant WHERE id=?1",
                params![assignment.grant_id],
                map_grant,
            )
            .optional()?
            .ok_or_else(|| ControlError::NotFound("result grant not found".into()))?;
        let stale_revoked = work.revoked_at_ms.is_some();
        let stale_revision = latest_rev != result.revision as i64;
        if stale_revoked {
            result.status = result_state::STALE_REVOKED.to_string();
        } else if stale_revision {
            result.status = result_state::STALE_REVISION.to_string();
        }
        if let Some(notification) = notification.as_mut() {
            if notification.state.is_empty() {
                notification.state = notification_state::PENDING.to_string();
            }
            if stale_revoked {
                notification.state = notification_state::BLOCKED.to_string();
                notification.last_error = Some(
                    "work revoked before the result return; artifact is inspect-only".into(),
                );
            } else if stale_revision {
                notification.state = notification_state::SUPERSEDED.to_string();
                notification.last_error = Some(
                    "revision superseded before the result return; artifact is inspect-only"
                        .into(),
                );
            } else if !grant.continuation
                && notification.state == notification_state::PENDING
            {
                notification.state = notification_state::BLOCKED.to_string();
                notification.last_error = Some("grant has no continuation right".into());
            }
            notification.result_id = result.id.clone();
            notification.created_at_ms = if notification.created_at_ms == 0 {
                now_ms()
            } else {
                notification.created_at_ms
            };
        }
        let bounded = bound_result(&result.text);
        if bounded.truncated && result.status == result_state::USEFUL {
            result.status = result_state::PARTIAL.into();
        }
        result.text = bounded.text;
        result.bytes = result.text.len();
        result.sha256 = sha256_hex(result.text.as_bytes());
        let assignment_state = if result.status == result_state::USEFUL {
            assignment_state::RESULT_READY
        } else {
            assignment_state::WORKER_FAILED
        };
        tx.execute(
            "UPDATE assignment SET state=?1 WHERE id=?2",
            params![assignment_state, assignment.id],
        )?;
        tx.execute(
            "INSERT INTO result(id,assignment_id,work_id,rev,status,text,bytes,sha256,reason,produced_at_ms) \
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                result.id,
                result.assignment_id,
                result.work_id,
                result.revision as i64,
                result.status,
                result.text,
                result.bytes as i64,
                result.sha256,
                result.reason,
                result.produced_at_ms
            ],
        )?;
        if let Some(notification) = notification.as_ref() {
            tx.execute(
                "INSERT INTO notification(id,assignment_id,work_id,rev,result_id,target_connection,\
                 target_thread,payload_text,delivery_id,state,created_at_ms,sending_at_ms,\
                 accepted_at_ms,observed_at_ms,continued_at_ms,last_error,owner_epoch) \
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,NULL,NULL,NULL,NULL,?12,?13)",
                params![
                    notification.id,
                    notification.assignment_id,
                    notification.work_id,
                    notification.revision as i64,
                    notification.result_id,
                    notification.target_connection,
                    notification.target_thread,
                    notification.payload_text,
                    notification.delivery_id,
                    notification.state,
                    notification.created_at_ms,
                    notification.last_error,
                    epoch
                ],
            )?;
        }
        let attempt_id = attempt_id_tx(&tx, &result.assignment_id)?;
        let base_refs = json!({
            "work_id": result.work_id,
            "revision": result.revision,
            "assignment_id": result.assignment_id,
            "attempt_id": attempt_id.clone(),
            "result_id": result.id,
            "origin_connection": assignment.origin_connection,
            "origin_thread": assignment.origin_thread,
            "notification_id": notification.as_ref().map(|n| n.id.clone()),
            "native_connection": notification.as_ref().map(|n| n.target_connection.clone()),
            "native_thread": notification.as_ref().map(|n| n.target_thread.clone()),
        });
        insert_event(
            &tx,
            &EventDraft::host(
                &result.work_id,
                "result.recorded",
                "control/owner",
                env!("CARGO_PKG_VERSION"),
                base_refs.clone(),
                json!({
                    "status": result.status,
                    "bytes": result.bytes,
                    "sha256": result.sha256,
                    "reason": result.reason,
                    "bounded": bounded_bytes(&result.text) <= crate::evidence::MAX_RESULT_BYTES,
                }),
            )
            .into_event(),
        )?;
        if let Some(notification) = notification.as_ref() {
            insert_event(
                &tx,
                &EventDraft::host(
                    &result.work_id,
                    "notification.committed",
                    "control/owner",
                    env!("CARGO_PKG_VERSION"),
                    base_refs,
                    json!({
                        "state": notification.state,
                        "delivery_id": notification.delivery_id,
                        "atomic_with_result": true,
                    }),
                )
                .into_event(),
            )?;
        }
        let delivery_state = if stale_revoked {
            delivery_state::BLOCKED
        } else if stale_revision {
            delivery_state::SUPERSEDED
        } else {
            delivery_state::PENDING
        };
        let delivery_error = if stale_revoked {
            Some("work revoked before the addressed result; artifact is inspect-only")
        } else if stale_revision {
            Some("revision superseded before the addressed result; artifact is inspect-only")
        } else {
            None
        };
        let mut committed = Vec::with_capacity(recipients.len());
        for recipient in &recipients {
            let delivery_id = new_id("adl");
            let created_at = now_ms();
            tx.execute(
                "INSERT INTO addressed_delivery(id,result_id,work_id,rev,assignment_id,attempt_id,\
                 recipient_id,logical_session_id,target_connection,target_thread,recipient_work_id,\
                 recipient_rev,grant_id,continuation,visibility,state,created_at_ms,sending_at_ms,\
                 accepted_at_ms,observed_at_ms,read_at_ms,received_at_ms,receipt_id,last_error,owner_epoch) \
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,NULL,NULL,NULL,NULL,NULL,NULL,?18,?19)",
                params![
                    delivery_id,
                    result.id,
                    result.work_id,
                    result.revision as i64,
                    result.assignment_id,
                    attempt_id,
                    recipient.recipient_id,
                    recipient.logical_session_id,
                    recipient.target_connection,
                    recipient.target_thread,
                    recipient.recipient_work_id,
                    recipient.recipient_revision as i64,
                    recipient.grant_id,
                    if recipient.continuation { 1 } else { 0 },
                    recipient.visibility,
                    delivery_state,
                    created_at,
                    delivery_error,
                    epoch
                ],
            )?;
            insert_event(
                &tx,
                &EventDraft::host(
                    &result.work_id,
                    "addressed_delivery.committed",
                    "control/owner",
                    env!("CARGO_PKG_VERSION"),
                    json!({
                        "work_id": result.work_id,
                        "revision": result.revision,
                        "assignment_id": result.assignment_id,
                        "attempt_id": attempt_id.clone(),
                        "result_id": result.id,
                        "delivery_id": delivery_id,
                        "recipient_id": recipient.recipient_id,
                        "recipient_work_id": recipient.recipient_work_id,
                        "recipient_revision": recipient.recipient_revision,
                        "logical_session_id": recipient.logical_session_id,
                        "target_connection": recipient.target_connection,
                        "target_thread": recipient.target_thread,
                        "grant_id": recipient.grant_id,
                    }),
                    json!({
                        "state": delivery_state,
                        "visibility": recipient.visibility,
                        "continuation": recipient.continuation,
                        "result_sha256": result.sha256,
                        "atomic_with_result": true,
                    }),
                )
                .into_event(),
            )?;
            committed.push(tx.query_row(
                "SELECT id,result_id,work_id,rev,assignment_id,attempt_id,recipient_id,\
                 logical_session_id,target_connection,target_thread,recipient_work_id,recipient_rev,\
                 grant_id,continuation,visibility,state,created_at_ms,sending_at_ms,accepted_at_ms,\
                 observed_at_ms,read_at_ms,received_at_ms,receipt_id,last_error \
                 FROM addressed_delivery WHERE id=?1",
                params![delivery_id],
                map_addressed_delivery,
            )?);
        }
        let stored_result = tx.query_row(
            "SELECT id,assignment_id,work_id,rev,status,text,bytes,sha256,reason,produced_at_ms \
             FROM result WHERE id=?1",
            params![result.id],
            map_result,
        )?;
        let stored_notification = match notification.as_ref() {
            Some(notification) => Some(tx.query_row(
                "SELECT id,assignment_id,work_id,rev,result_id,target_connection,target_thread,\
                 payload_text,delivery_id,state,created_at_ms,sending_at_ms,accepted_at_ms,\
                 observed_at_ms,continued_at_ms,last_error FROM notification WHERE id=?1",
                params![notification.id],
                map_notification,
            )?),
            None => None,
        };
        tx.commit()?;
        Ok((stored_result, stored_notification, committed))
    }

    /// Commit the possibly-sent marker before writing the return to the native
    /// pipe.  Returns the updated row; the caller must not retry if it later
    /// sees `sending`/Unknown.
    pub fn mark_notification_sending(
        &mut self,
        notification_id: &str,
        payload_text: &str,
    ) -> Result<Notification> {
        self.mark_notification_sending_to(notification_id, payload_text, "", "", "", 0)
    }

    /// Commit the possibly-sent marker for one actual recipient. The
    /// notification's frozen origin thread is not rewritten. `recipient_thread`
    /// and `recipient_provider` are the binding the prompt is handed to.
    pub fn mark_notification_sending_to(
        &mut self,
        notification_id: &str,
        payload_text: &str,
        recipient_provider: &str,
        recipient_thread: &str,
        attempt_id: &str,
        connection_epoch: u64,
    ) -> Result<Notification> {
        self.require_writer()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current: Notification = tx
            .query_row(
                "SELECT id,assignment_id,work_id,rev,result_id,target_connection,target_thread,\
                 payload_text,delivery_id,state,created_at_ms,sending_at_ms,accepted_at_ms,\
                 observed_at_ms,continued_at_ms,last_error FROM notification WHERE id=?1",
                params![notification_id],
                map_notification,
            )
            .optional()?
            .ok_or_else(|| ControlError::NotFound("notification not found".into()))?;
        if current.state != notification_state::PENDING {
            tx.commit()?;
            return Err(ControlError::Conflict(format!(
                "notification {} is {}, not pending; no automatic resend",
                current.id, current.state
            )));
        }
        let work = load_work_tx(&tx, &current.work_id)?
            .ok_or_else(|| ControlError::NotFound("notification work not found".into()))?;
        let latest_rev: i64 = tx.query_row(
            "SELECT COALESCE(MAX(rev),0) FROM revision WHERE work_id=?1",
            params![current.work_id],
            |r| r.get(0),
        )?;
        let grant: Grant = tx
            .query_row(
                "SELECT id,work_id,rev,destination,scope,allowed_task,allowed_task_hash,\
                 max_assignments,used_assignments,continuation,created_at_ms,revoked_at_ms,authority,execution_policy \
                 FROM grant WHERE work_id=?1 AND rev=?2 ORDER BY created_at_ms DESC LIMIT 1",
                params![current.work_id, current.revision as i64],
                map_grant,
            )
            .optional()?
            .ok_or_else(|| ControlError::NotFound("notification grant not found".into()))?;
        if work.revoked_at_ms.is_some() {
            tx.execute(
                "UPDATE notification SET state=?1,last_error=?2 WHERE id=?3",
                params![
                    notification_state::BLOCKED,
                    "work revoked; return not sent",
                    current.id
                ],
            )?;
            tx.commit()?;
            return Err(ControlError::Authority("work is revoked".into()));
        }
        if latest_rev != current.revision as i64 {
            tx.execute(
                "UPDATE notification SET state=?1,last_error=?2 WHERE id=?3",
                params![
                    notification_state::SUPERSEDED,
                    "revision is no longer current; return not sent",
                    current.id
                ],
            )?;
            tx.commit()?;
            return Err(ControlError::Authority(
                "revision is no longer current".into(),
            ));
        }
        if !grant.continuation || grant.revoked_at_ms.is_some() {
            tx.execute(
                "UPDATE notification SET state=?1,last_error=?2 WHERE id=?3",
                params![
                    notification_state::BLOCKED,
                    "no current continuation right",
                    current.id
                ],
            )?;
            tx.commit()?;
            return Err(ControlError::Authority(
                "no current continuation right".into(),
            ));
        }
        // A selected dsh with no reported id is unbound until its own stdout
        // session event. The Codex origin string is not filled in for it.
        let recipient_pending = recipient_provider == "dsh" && recipient_thread.is_empty();
        let frozen_thread = if recipient_pending {
            String::new()
        } else if recipient_thread.is_empty() {
            current.target_thread.clone()
        } else {
            recipient_thread.to_string()
        };
        let sending_at = now_ms();
        tx.execute(
            "UPDATE notification SET state=?1,sending_at_ms=?2,payload_text=?3,last_error=NULL \
             WHERE id=?4",
            params![
                notification_state::SENDING,
                sending_at,
                payload_text,
                current.id
            ],
        )?;
        insert_event(
            &tx,
            &EventDraft::host(
                &current.work_id,
                "notification.sending",
                "control/owner",
                env!("CARGO_PKG_VERSION"),
                json!({
                    "work_id": current.work_id,
                    "revision": current.revision,
                    "assignment_id": current.assignment_id,
                    "result_id": current.result_id,
                    "notification_id": current.id,
                    "native_thread": frozen_thread,
                    "origin_thread": current.target_thread,
                    "recipient_thread": frozen_thread,
                    "recipient_provider": recipient_provider,
                    "recipient_pending": recipient_pending,
                    "attempt_id": attempt_id,
                    "connection_epoch": connection_epoch,
                }),
                json!({
                    "possibly_sent": true,
                    "delivery_id": current.delivery_id,
                    "payload_sha256": sha256_hex(payload_text.as_bytes()),
                    "automatic_retry": false,
                    "recipient_thread": frozen_thread,
                    "recipient_provider": recipient_provider,
                    "recipient_pending": recipient_pending,
                    "attempt_id": attempt_id,
                    "connection_epoch": connection_epoch,
                }),
            )
            .into_event(),
        )?;
        let updated: Notification = tx.query_row(
            "SELECT id,assignment_id,work_id,rev,result_id,target_connection,target_thread,\
             payload_text,delivery_id,state,created_at_ms,sending_at_ms,accepted_at_ms,\
             observed_at_ms,continued_at_ms,last_error FROM notification WHERE id=?1",
            params![current.id],
            map_notification,
        )?;
        tx.commit()?;
        Ok(updated)
    }

    /// Record that one free replacement dsh may receive the pending child
    /// result of this logical parent. The assignment origin, notification
    /// target, grant and revision are not rewritten. A second identical
    /// confirmation is a no-op; a different thread is refused.
    pub fn confirm_addressed_replacement(
        &mut self,
        confirmation: &ConfirmedAddressedReplacement,
    ) -> Result<()> {
        self.require_writer()?;
        self.validate_replacement_confirmation(confirmation)?;
        if let Some(existing) = self.latest_replacement(&confirmation.work_id)? {
            if &existing == confirmation {
                return Ok(());
            }
            return Err(ControlError::Conflict(
                "a different replacement is already confirmed; arbitrary retarget was refused".into(),
            ));
        }
        let inflight: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM notification WHERE work_id=?1 AND state IN \
             ('sending','unknown','accepted','observed','continued')",
            params![confirmation.work_id],
            |row| row.get(0),
        )?;
        if inflight != 0 {
            return Err(ControlError::Conflict(
                "return already left pending; confirmation cannot retarget it".into(),
            ));
        }
        self.insert_event(EventDraft::host(
            &confirmation.work_id,
            KIND_REPLACEMENT_CONFIRMED,
            "control/owner",
            env!("CARGO_PKG_VERSION"),
            json!({
                "work_id": confirmation.work_id,
                "grant_id": confirmation.grant_id,
                "revision": confirmation.revision,
                "origin_thread": confirmation.origin_thread_id,
                "logical_session_id": confirmation.logical_session_id,
            }),
            serde_json::to_value(confirmation).map_err(|error| ControlError::Protocol(error.to_string()))?,
        ))?;
        Ok(())
    }

    /// The latest confirmation, or `None` when it is absent or no longer
    /// matches the current grant, revision and frozen origin.
    pub fn confirmed_replacement(
        &self,
        work_id: &str,
    ) -> Result<Option<ConfirmedAddressedReplacement>> {
        let Some(confirmation) = self.latest_replacement(work_id)? else {
            return Ok(None);
        };
        match self.validate_replacement_confirmation(&confirmation) {
            Ok(()) => Ok(Some(confirmation)),
            Err(ControlError::Authority(_)) | Err(ControlError::Conflict(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Explicit right to read one previously stored result on a new native
    /// binding. The frozen delivery target is unchanged, and this call does
    /// not copy the result body into a second row.
    pub fn authorize_prior_result_read(
        &mut self,
        delivery_id: &str,
        recipient_id: &str,
        live_thread: &str,
    ) -> Result<ResultRef> {
        self.authorize_prior_result_read_for(delivery_id, recipient_id, live_thread, "")
    }

    /// Same as [`Self::authorize_prior_result_read`], and the grant names the
    /// live provider. A later read on another provider, including one whose
    /// native id string matches, is a different request.
    pub fn authorize_prior_result_read_for(
        &mut self,
        delivery_id: &str,
        recipient_id: &str,
        live_thread: &str,
        live_provider: &str,
    ) -> Result<ResultRef> {
        self.require_writer()?;
        let current = self
            .load_addressed_delivery(delivery_id)?
            .ok_or_else(|| ControlError::NotFound("addressed delivery not found".into()))?;
        if current.recipient_id != recipient_id {
            return Err(ControlError::Authority("not_recipient".into()));
        }
        if live_thread.trim().is_empty() || live_thread.len() > 500 {
            return Err(ControlError::Authority("prior_result_unauthorized".into()));
        }
        let result = self.load_result_row(&current.result_id)?;
        let reference = result.result_ref(current.attempt_id.clone());
        if live_thread == current.target_thread && (live_provider.is_empty() || live_provider == "codex") {
            return Ok(reference);
        }
        self.revalidate_prior_grant(&current)?;
        if self.prior_result_read_authorized_for(delivery_id, live_thread, live_provider)? {
            return Ok(reference);
        }
        self.insert_event(EventDraft::host(
            &current.work_id,
            KIND_PRIOR_RESULT_READ,
            "control/owner",
            env!("CARGO_PKG_VERSION"),
            json!({
                "work_id": current.work_id,
                "delivery_id": current.id,
                "result_id": current.result_id,
                "grant_id": current.grant_id,
                "recipient_revision": current.recipient_revision,
            }),
            json!({
                "delivery_id": current.id,
                "recipient_id": current.recipient_id,
                "target_connection": current.target_connection,
                "thread": live_thread,
                "provider": live_provider,
                "grant_id": current.grant_id,
                "revision": current.recipient_revision,
                "result_id": current.result_id,
            }),
        ))?;
        Ok(reference)
    }

    /// Whether `live_thread` is the latest explicit read grant for this
    /// delivery and that grant is still current. The frozen target does not
    /// need this grant.
    pub fn prior_result_read_authorized(&self, delivery_id: &str, live_thread: &str) -> Result<bool> {
        self.prior_result_read_authorized_for(delivery_id, live_thread, "")
    }

    pub fn prior_result_read_authorized_for(
        &self,
        delivery_id: &str,
        live_thread: &str,
        live_provider: &str,
    ) -> Result<bool> {
        let Some(delivery) = self.load_addressed_delivery(delivery_id)? else {
            return Ok(false);
        };
        let Some((thread, provider)) = self.latest_prior_read(&delivery.work_id, delivery_id)? else {
            return Ok(false);
        };
        if thread != live_thread {
            return Ok(false);
        }
        if live_provider != provider {
            return Ok(false);
        }
        match self.revalidate_prior_grant(&delivery) {
            Ok(()) => Ok(true),
            Err(ControlError::Authority(_)) => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn validate_replacement_confirmation(&self, confirmation: &ConfirmedAddressedReplacement) -> Result<()> {
        let origin = confirmation.origin_thread_id.trim();
        let replacement = confirmation.replacement_thread_id.trim();
        let session = confirmation.logical_session_id.trim();
        if confirmation.work_id.trim().is_empty()
            || session.is_empty()
            || session.len() > 200
            || origin.is_empty()
            || origin.len() > 500
            || replacement.is_empty()
            || replacement.len() > 500
            || replacement == origin
            || confirmation.replacement_provider != "dsh"
            || confirmation.grant_id.trim().is_empty()
        {
            return Err(ControlError::Authority(
                "replacement confirmation is incomplete or names the frozen origin".into(),
            ));
        }
        let work = self
            .load_work(&confirmation.work_id)?
            .ok_or_else(|| ControlError::NotFound("replacement work not found".into()))?;
        if work.revoked_at_ms.is_some() {
            return Err(ControlError::Authority("work is revoked; replacement was not confirmed".into()));
        }
        let current = self
            .load_current_revision(&confirmation.work_id)?
            .ok_or_else(|| ControlError::NotFound("replacement revision not found".into()))?;
        if current.revision != confirmation.revision || current.state != revision_state::OPEN {
            return Err(ControlError::Authority("revision is no longer current".into()));
        }
        let grant = self
            .load_grant(&confirmation.grant_id)?
            .ok_or_else(|| ControlError::NotFound("replacement grant not found".into()))?;
        if grant.work_id != confirmation.work_id
            || grant.revision != confirmation.revision
            || grant.revoked_at_ms.is_some()
            || !grant.continuation
        {
            return Err(ControlError::Authority(
                "grant/revision is not the current continuation right".into(),
            ));
        }
        let connection = format!("logical:{session}");
        let origin_bindings: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM binding WHERE work_id=?1 AND rev=?2 AND connection_id=?3 AND thread_id=?4",
            params![confirmation.work_id, confirmation.revision as i64, connection, origin],
            |row| row.get(0),
        )?;
        if origin_bindings == 0 {
            return Err(ControlError::Authority(
                "origin binding does not match the frozen primary".into(),
            ));
        }
        let foreign_origin: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM assignment WHERE work_id=?1 AND origin_thread<>?2",
            params![confirmation.work_id, origin],
            |row| row.get(0),
        )?;
        if foreign_origin != 0 {
            return Err(ControlError::Authority("assignment origin thread is immutable".into()));
        }
        let foreign_target: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM notification WHERE work_id=?1 AND target_thread<>?2",
            params![confirmation.work_id, origin],
            |row| row.get(0),
        )?;
        if foreign_target != 0 {
            return Err(ControlError::Authority("notification origin thread is immutable".into()));
        }
        Ok(())
    }

    fn latest_replacement(&self, work_id: &str) -> Result<Option<ConfirmedAddressedReplacement>> {
        let mut stmt = self.conn.prepare(
            "SELECT payload_json FROM event WHERE work_id=?1 AND kind=?2 ORDER BY rowid DESC LIMIT 1",
        )?;
        let raw: Option<String> = stmt
            .query_row(params![work_id, KIND_REPLACEMENT_CONFIRMED], |row| row.get(0))
            .optional()?;
        let Some(raw) = raw else {
            return Ok(None);
        };
        serde_json::from_str(&raw).map(Some).map_err(|error| ControlError::Protocol(error.to_string()))
    }

    fn latest_prior_read(&self, work_id: &str, delivery_id: &str) -> Result<Option<(String, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT payload_json FROM event WHERE work_id=?1 AND kind=?2 ORDER BY rowid DESC",
        )?;
        let rows = stmt.query_map(params![work_id, KIND_PRIOR_RESULT_READ], |row| row.get::<_, String>(0))?;
        for raw in rows {
            let value: serde_json::Value = serde_json::from_str(&raw?).unwrap_or(serde_json::Value::Null);
            if value.get("delivery_id").and_then(|item| item.as_str()) == Some(delivery_id) {
                let thread = value.get("thread").and_then(|item| item.as_str()).unwrap_or("").to_string();
                let provider = value.get("provider").and_then(|item| item.as_str()).unwrap_or("").to_string();
                return Ok(Some((thread, provider)));
            }
        }
        Ok(None)
    }

    fn revalidate_prior_grant(&self, delivery: &AddressedDelivery) -> Result<()> {
        if delivery.grant_id.trim().is_empty() {
            return Err(ControlError::Authority("prior_result_unauthorized".into()));
        }
        let grant = self.load_grant(&delivery.grant_id)?.ok_or_else(|| {
            ControlError::Authority("prior_result_unauthorized".into())
        })?;
        if grant.revoked_at_ms.is_some()
            || grant.work_id != delivery.recipient_work_id
            || grant.revision != delivery.recipient_revision
        {
            return Err(ControlError::Authority("prior_result_unauthorized".into()));
        }
        let revision = self.load_current_revision(&delivery.recipient_work_id)?.ok_or_else(|| {
            ControlError::Authority("prior_result_unauthorized".into())
        })?;
        if revision.revision != delivery.recipient_revision || revision.state != revision_state::OPEN {
            return Err(ControlError::Authority("prior_result_unauthorized".into()));
        }
        let work = self.load_work(&delivery.recipient_work_id)?.ok_or_else(|| {
            ControlError::Authority("prior_result_unauthorized".into())
        })?;
        if work.revoked_at_ms.is_some() {
            return Err(ControlError::Authority("prior_result_unauthorized".into()));
        }
        Ok(())
    }

    fn load_result_row(&self, result_id: &str) -> Result<ResultArtifact> {
        self.conn
            .query_row(
                "SELECT id,assignment_id,work_id,rev,status,text,bytes,sha256,reason,produced_at_ms \
                 FROM result WHERE id=?1",
                params![result_id],
                map_result,
            )
            .optional()?
            .ok_or_else(|| ControlError::NotFound("addressed result not found".into()))
    }

    pub fn mark_notification_accepted(&mut self, id: &str) -> Result<bool> {
        self.require_writer()?;
        let changed = self.conn.execute(
            "UPDATE notification SET state=?1,accepted_at_ms=?2 WHERE id=?3 AND state=?4",
            params![
                notification_state::ACCEPTED,
                now_ms(),
                id,
                notification_state::SENDING
            ],
        )?;
        if let Some(n) = self.load_notification(id)? {
            if changed == 0 {
                self.insert_event(EventDraft::native(
                    &n.work_id,
                    "notification.late_observation",
                    "control/codex",
                    env!("CARGO_PKG_VERSION"),
                    json!({"notification_id": n.id, "delivery_id": n.delivery_id}),
                    json!({
                        "attempted_transition": "accepted",
                        "claimed": false,
                        "current_state": n.state,
                        "reason": "the notification was no longer sending; late native receipt is inspect-only"
                    }),
                ))?;
                return Ok(false);
            }
            self.insert_event(EventDraft::native(
                &n.work_id,
                "notification.native_accepted",
                "control/codex",
                env!("CARGO_PKG_VERSION"),
                json!({
                    "work_id": n.work_id,
                    "revision": n.revision,
                    "assignment_id": n.assignment_id,
                    "result_id": n.result_id,
                    "notification_id": n.id,
                    "native_thread": n.target_thread,
                }),
                json!({"state": notification_state::ACCEPTED, "delivery_id": n.delivery_id}),
            ))?;
        }
        Ok(changed > 0)
    }

    pub fn mark_notification_observed(&mut self, id: &str) -> Result<bool> {
        self.require_writer()?;
        let changed = self.conn.execute(
            "UPDATE notification SET state=?1,observed_at_ms=?2 WHERE id=?3 AND state IN (?4,?5)",
            params![
                notification_state::OBSERVED,
                now_ms(),
                id,
                notification_state::SENDING,
                notification_state::ACCEPTED
            ],
        )?;
        if let Some(n) = self.load_notification(id)? {
            if changed == 0 {
                self.insert_event(EventDraft::native(
                    &n.work_id,
                    "notification.late_observation",
                    "control/codex",
                    env!("CARGO_PKG_VERSION"),
                    json!({"notification_id": n.id, "delivery_id": n.delivery_id}),
                    json!({
                        "attempted_transition": "observed",
                        "claimed": false,
                        "current_state": n.state,
                        "reason": "the notification was no longer sending/accepted; late output is inspect-only"
                    }),
                ))?;
                return Ok(false);
            }
            self.insert_event(EventDraft::native(
                &n.work_id,
                "notification.observed",
                "control/codex",
                env!("CARGO_PKG_VERSION"),
                json!({
                    "work_id": n.work_id,
                    "revision": n.revision,
                    "assignment_id": n.assignment_id,
                    "result_id": n.result_id,
                    "notification_id": n.id,
                    "native_thread": n.target_thread,
                }),
                json!({"state": notification_state::OBSERVED, "delivery_id": n.delivery_id}),
            ))?;
        }
        Ok(changed > 0)
    }

    pub fn mark_notification_unknown(&mut self, id: &str, error: &str) -> Result<bool> {
        self.require_writer()?;
        let changed = self.conn.execute(
            "UPDATE notification SET state=?1,last_error=?2 WHERE id=?3 AND state=?4",
            params![
                notification_state::UNKNOWN,
                error,
                id,
                notification_state::SENDING
            ],
        )?;
        if let Some(n) = self.load_notification(id)? {
            if changed > 0 {
                self.insert_event(EventDraft::host(
                    &n.work_id,
                    "notification.unknown",
                    "control/owner",
                    env!("CARGO_PKG_VERSION"),
                    json!({
                        "work_id": n.work_id,
                        "revision": n.revision,
                        "assignment_id": n.assignment_id,
                        "result_id": n.result_id,
                        "notification_id": n.id,
                    }),
                    json!({"state": notification_state::UNKNOWN, "reason": error, "automatic_retry": false}),
                ))?;
            }
        }
        Ok(changed > 0)
    }

    fn has_addressed_delivery_table(&self) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='addressed_delivery')",
            [],
            |r| r.get(0),
        )?)
    }

    pub fn load_addressed_delivery(&self, id: &str) -> Result<Option<AddressedDelivery>> {
        if !self.has_addressed_delivery_table()? {
            return Ok(None);
        }
        Ok(self.conn.query_row(
            "SELECT id,result_id,work_id,rev,assignment_id,attempt_id,recipient_id,\
             logical_session_id,target_connection,target_thread,recipient_work_id,recipient_rev,\
             grant_id,continuation,visibility,state,created_at_ms,sending_at_ms,accepted_at_ms,\
             observed_at_ms,read_at_ms,received_at_ms,receipt_id,last_error \
             FROM addressed_delivery WHERE id=?1",
            params![id],
            map_addressed_delivery,
        ).optional()?)
    }

    pub fn addressed_deliveries_for_work(&self, work_id: &str) -> Result<Vec<AddressedDelivery>> {
        if !self.has_addressed_delivery_table()? {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare(
            "SELECT id,result_id,work_id,rev,assignment_id,attempt_id,recipient_id,\
             logical_session_id,target_connection,target_thread,recipient_work_id,recipient_rev,\
             grant_id,continuation,visibility,state,created_at_ms,sending_at_ms,accepted_at_ms,\
             observed_at_ms,read_at_ms,received_at_ms,receipt_id,last_error \
             FROM addressed_delivery WHERE work_id=?1 ORDER BY created_at_ms,id",
        )?;
        let rows = stmt.query_map(params![work_id], map_addressed_delivery)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Inbox for an explicitly registered recipient.  It returns durable
    /// visibility rows only; it never creates a model turn, and blocked/stale
    /// rows stay inspectable.
    pub fn inbox_for_recipient(
        &self,
        recipient_id: &str,
        limit: usize,
    ) -> Result<Vec<AddressedDelivery>> {
        if recipient_id.trim().is_empty() {
            return Err(ControlError::Authority("inbox needs an explicit recipient identity".into()));
        }
        if !self.has_addressed_delivery_table()? {
            return Ok(Vec::new());
        }
        let bounded = limit.clamp(1, 500) as i64;
        let mut stmt = self.conn.prepare(
            "SELECT id,result_id,work_id,rev,assignment_id,attempt_id,recipient_id,\
             logical_session_id,target_connection,target_thread,recipient_work_id,recipient_rev,\
             grant_id,continuation,visibility,state,created_at_ms,sending_at_ms,accepted_at_ms,\
             observed_at_ms,read_at_ms,received_at_ms,receipt_id,last_error \
             FROM addressed_delivery WHERE recipient_id=?1 ORDER BY created_at_ms DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![recipient_id, bounded], map_addressed_delivery)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Read the fragment this recipient is allowed to see and durably record
    /// the read.  Reading is not a delivery effect: it neither sends a turn nor
    /// resurrects a blocked/unknown row.
    pub fn read_addressed_delivery(
        &mut self,
        delivery_id: &str,
        recipient_id: &str,
        target_connection: &str,
        target_thread: &str,
    ) -> Result<AddressedRead> {
        self.read_addressed_delivery_for(delivery_id, recipient_id, target_connection, target_thread, "")
    }

    /// Read one stored result for this recipient. An empty provider is the
    /// original Codex binding. `dsh` needs its own prior-read grant, including
    /// when the native id string matches the frozen thread.
    pub fn read_addressed_delivery_for(
        &mut self,
        delivery_id: &str,
        recipient_id: &str,
        target_connection: &str,
        target_thread: &str,
        live_provider: &str,
    ) -> Result<AddressedRead> {
        self.require_writer()?;
        let current = self
            .load_addressed_delivery(delivery_id)?
            .ok_or_else(|| ControlError::NotFound("addressed delivery not found".into()))?;
        let origin_binding = current.target_thread == target_thread
            && (live_provider.is_empty() || live_provider == "codex");
        let same_binding = current.recipient_id == recipient_id
            && current.target_connection == target_connection
            && origin_binding;
        if !same_binding {
            if current.recipient_id != recipient_id || current.target_connection != target_connection {
                return Err(ControlError::Authority(
                    "reader/native binding does not match the frozen addressed recipient".into(),
                ));
            }
            if !self.prior_result_read_authorized_for(delivery_id, target_thread, live_provider)? {
                return Err(ControlError::Authority("prior_result_unauthorized".into()));
            }
        }
        let result = self.load_result_row(&current.result_id)?;
        let text = if current.visibility == delivery_visibility::RESULT {
            Some(result.text.clone())
        } else {
            None
        };
        if current.read_at_ms.is_none() {
            let read_at = now_ms();
            self.conn.execute(
                "UPDATE addressed_delivery SET read_at_ms=?1 WHERE id=?2 AND read_at_ms IS NULL",
                params![read_at, current.id],
            )?;
            self.insert_event(EventDraft::host(
                &current.work_id,
                "addressed_delivery.read",
                "control/owner",
                env!("CARGO_PKG_VERSION"),
                addressed_refs(&current),
                json!({
                    "delivery_id": current.id,
                    "recipient_id": current.recipient_id,
                    "visibility": current.visibility,
                    "result_sha256": result.sha256,
                    "authority_effect": false,
                    "model_turn": false,
                }),
            ))?;
        }
        let delivery = self
            .load_addressed_delivery(delivery_id)?
            .ok_or_else(|| ControlError::NotFound("addressed delivery disappeared".into()))?;
        let result_ref = result.result_ref(delivery.attempt_id.clone());
        Ok(AddressedRead { delivery, result: result_ref, text })
    }

    /// Record a recipient's durable received ACK.  The same receipt id is
    /// idempotent; a different receipt after the first one is late evidence,
    /// not a second effect, and an unknown/blocked row stays unchanged.
    pub fn mark_addressed_received(
        &mut self,
        delivery_id: &str,
        recipient_id: &str,
        target_connection: &str,
        target_thread: &str,
        receipt_id: &str,
    ) -> Result<bool> {
        self.require_writer()?;
        let receipt_id = receipt_id.trim();
        if receipt_id.is_empty() || receipt_id.len() > 200 {
            return Err(ControlError::Authority(
                "received ACK needs a bounded non-empty receipt id".into(),
            ));
        }
        let current = self
            .load_addressed_delivery(delivery_id)?
            .ok_or_else(|| ControlError::NotFound("addressed delivery not found".into()))?;
        ensure_addressed_identity(&current, recipient_id, target_connection, target_thread)?;
        if current.read_at_ms.is_none() {
            return Err(ControlError::Conflict(
                "received ACK requires a matching durable read first".into(),
            ));
        }
        if let Some(existing) = current.receipt_id.as_deref() {
            if existing == receipt_id {
                return Ok(true);
            }
            self.insert_event(EventDraft::host(
                &current.work_id,
                "addressed_delivery.late_ack",
                "control/owner",
                env!("CARGO_PKG_VERSION"),
                addressed_refs(&current),
                json!({
                    "claimed_receipt": receipt_id,
                    "stored_receipt": existing,
                    "claimed": false,
                    "reason": "a later ACK for the same delivery is inspect-only",
                }),
            ))?;
            return Ok(false);
        }
        let received_at = now_ms();
        let changed = self.conn.execute(
            "UPDATE addressed_delivery SET received_at_ms=?1,receipt_id=?2 \
             WHERE id=?3 AND received_at_ms IS NULL",
            params![received_at, receipt_id, current.id],
        )?;
        if changed == 0 {
            return Ok(false);
        }
        self.insert_event(EventDraft::host(
            &current.work_id,
            "addressed_delivery.received",
            "control/owner",
            env!("CARGO_PKG_VERSION"),
            addressed_refs(&current),
            json!({
                "delivery_id": current.id,
                "recipient_id": current.recipient_id,
                "receipt_id": receipt_id,
                "state_unchanged": current.state,
                "authority_effect": false,
            }),
        ))?;
        Ok(true)
    }

    /// Commit the possibly-sent marker for a recipient model effect.  The
    /// recipient's own current work/revision/grant and the frozen native
    /// binding are rechecked before the marker; read-only rows refuse here.
    pub fn mark_addressed_sending(
        &mut self,
        delivery_id: &str,
        recipient_id: &str,
        target_connection: &str,
        target_thread: &str,
        epoch: i64,
    ) -> Result<AddressedDelivery> {
        self.require_writer()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = load_addressed_tx(&tx, delivery_id)?
            .ok_or_else(|| ControlError::NotFound("addressed delivery not found".into()))?;
        ensure_addressed_identity(&current, recipient_id, target_connection, target_thread)?;
        if current.state != delivery_state::PENDING {
            return Err(ControlError::Conflict(format!(
                "addressed delivery {} is {}, not pending; no automatic resend",
                current.id, current.state
            )));
        }
        if !current.continuation || current.grant_id.trim().is_empty() {
            return Err(ControlError::Authority(
                "recipient has no model continuation right; only read/inbox is permitted".into(),
            ));
        }
        let block = |tx: &rusqlite::Transaction<'_>, state: &str, error: &str| -> Result<()> {
            tx.execute(
                "UPDATE addressed_delivery SET state=?1,last_error=?2 WHERE id=?3",
                params![state, error, current.id],
            )?;
            Ok(())
        };
        let work = load_work_tx(&tx, &current.work_id)?
            .ok_or_else(|| ControlError::NotFound("addressed source work not found".into()))?;
        let latest_rev: i64 = tx.query_row(
            "SELECT COALESCE(MAX(rev),0) FROM revision WHERE work_id=?1",
            params![current.work_id],
            |r| r.get(0),
        )?;
        let source_revision: Revision = tx
            .query_row(
                "SELECT work_id,rev,created_at_ms,authority,state FROM revision \
                 WHERE work_id=?1 AND rev=?2",
                params![current.work_id, current.revision as i64],
                map_revision,
            )
            .optional()?
            .ok_or_else(|| ControlError::NotFound("addressed source revision not found".into()))?;
        if work.revoked_at_ms.is_some() {
            block(&tx, delivery_state::BLOCKED, "source work revoked; addressed turn not sent")?;
            tx.commit()?;
            return Err(ControlError::Authority("source work is revoked".into()));
        }
        if source_revision.state != revision_state::OPEN
            || latest_rev != current.revision as i64
        {
            block(&tx, delivery_state::SUPERSEDED, "source revision is no longer current/open")?;
            tx.commit()?;
            return Err(ControlError::Authority(
                "source revision is no longer current/open".into(),
            ));
        }
        let recipient_work = load_work_tx(&tx, &current.recipient_work_id)?
            .ok_or_else(|| ControlError::NotFound("recipient work not found".into()))?;
        let recipient_latest: i64 = tx.query_row(
            "SELECT COALESCE(MAX(rev),0) FROM revision WHERE work_id=?1",
            params![current.recipient_work_id],
            |r| r.get(0),
        )?;
        let recipient_revision: Revision = tx
            .query_row(
                "SELECT work_id,rev,created_at_ms,authority,state FROM revision \
                 WHERE work_id=?1 AND rev=?2",
                params![current.recipient_work_id, current.recipient_revision as i64],
                map_revision,
            )
            .optional()?
            .ok_or_else(|| ControlError::NotFound("recipient revision not found".into()))?;
        if recipient_work.revoked_at_ms.is_some() {
            block(&tx, delivery_state::BLOCKED, "recipient work revoked; addressed turn not sent")?;
            tx.commit()?;
            return Err(ControlError::Authority("recipient work is revoked".into()));
        }
        if recipient_revision.state != revision_state::OPEN
            || recipient_latest != current.recipient_revision as i64
        {
            block(&tx, delivery_state::SUPERSEDED, "recipient revision is no longer current/open")?;
            tx.commit()?;
            return Err(ControlError::Authority(
                "recipient revision is no longer current/open".into(),
            ));
        }
        let grant: Grant = tx
            .query_row(
                "SELECT id,work_id,rev,destination,scope,allowed_task,allowed_task_hash,\
                 max_assignments,used_assignments,continuation,created_at_ms,revoked_at_ms,authority,execution_policy \
                 FROM grant WHERE id=?1",
                params![current.grant_id],
                map_grant,
            )
            .optional()?
            .ok_or_else(|| ControlError::NotFound("recipient grant not found".into()))?;
        if grant.work_id != current.recipient_work_id
            || grant.revision != current.recipient_revision
            || grant.revoked_at_ms.is_some()
            || !grant.continuation
        {
            block(&tx, delivery_state::BLOCKED, "recipient grant is no longer current or lacks continuation")?;
            tx.commit()?;
            return Err(ControlError::Authority(
                "recipient grant is no longer current or lacks continuation".into(),
            ));
        }
        let sending_at = now_ms();
        tx.execute(
            "UPDATE addressed_delivery SET state=?1,sending_at_ms=?2,last_error=NULL,owner_epoch=?3 \
             WHERE id=?4 AND state=?5",
            params![
                delivery_state::SENDING,
                sending_at,
                epoch,
                current.id,
                delivery_state::PENDING
            ],
        )?;
        insert_event(
            &tx,
            &EventDraft::host(
                &current.work_id,
                "addressed_delivery.sending",
                "control/owner",
                env!("CARGO_PKG_VERSION"),
                addressed_refs(&current),
                json!({
                    "state": delivery_state::SENDING,
                    "recipient_id": current.recipient_id,
                    "native_thread": current.target_thread,
                    "possibly_sent": true,
                    "automatic_retry": false,
                }),
            )
            .into_event(),
        )?;
        let updated = load_addressed_tx(&tx, &current.id)?
            .ok_or_else(|| ControlError::NotFound("addressed delivery disappeared".into()))?;
        tx.commit()?;
        Ok(updated)
    }

    pub fn mark_addressed_accepted(
        &mut self,
        delivery_id: &str,
        recipient_id: &str,
        target_connection: &str,
        target_thread: &str,
    ) -> Result<bool> {
        self.require_writer()?;
        self.transition_addressed(
            delivery_id,
            recipient_id,
            target_connection,
            target_thread,
            delivery_state::ACCEPTED,
            &[delivery_state::SENDING],
        )
    }

    pub fn mark_addressed_observed(
        &mut self,
        delivery_id: &str,
        recipient_id: &str,
        target_connection: &str,
        target_thread: &str,
    ) -> Result<bool> {
        self.require_writer()?;
        self.transition_addressed(
            delivery_id,
            recipient_id,
            target_connection,
            target_thread,
            delivery_state::OBSERVED,
            &[delivery_state::SENDING, delivery_state::ACCEPTED],
        )
    }

    pub fn mark_addressed_unknown(
        &mut self,
        delivery_id: &str,
        recipient_id: &str,
        target_connection: &str,
        target_thread: &str,
        error: &str,
    ) -> Result<bool> {
        self.require_writer()?;
        let current = self
            .load_addressed_delivery(delivery_id)?
            .ok_or_else(|| ControlError::NotFound("addressed delivery not found".into()))?;
        ensure_addressed_identity(&current, recipient_id, target_connection, target_thread)?;
        let changed = self.conn.execute(
            "UPDATE addressed_delivery SET state=?1,last_error=?2 WHERE id=?3 AND state=?4",
            params![
                delivery_state::UNKNOWN,
                truncate_utf8(error, 1024),
                current.id,
                delivery_state::SENDING
            ],
        )?;
        if changed == 0 {
            self.insert_event(EventDraft::host(
                &current.work_id,
                "addressed_delivery.late_ack",
                "control/owner",
                env!("CARGO_PKG_VERSION"),
                addressed_refs(&current),
                json!({
                    "attempted_transition": delivery_state::UNKNOWN,
                    "claimed": false,
                    "current_state": current.state,
                    "reason": "the addressed delivery was not sending; late outcome is inspect-only",
                }),
            ))?;
            return Ok(false);
        }
        self.insert_event(EventDraft::host(
            &current.work_id,
            "addressed_delivery.unknown",
            "control/owner",
            env!("CARGO_PKG_VERSION"),
            addressed_refs(&current),
            json!({
                "state": delivery_state::UNKNOWN,
                "reason": error,
                "automatic_retry": false,
            }),
        ))?;
        Ok(true)
    }

    fn transition_addressed(
        &mut self,
        delivery_id: &str,
        recipient_id: &str,
        target_connection: &str,
        target_thread: &str,
        to: &str,
        from: &[&str],
    ) -> Result<bool> {
        let current = self
            .load_addressed_delivery(delivery_id)?
            .ok_or_else(|| ControlError::NotFound("addressed delivery not found".into()))?;
        ensure_addressed_identity(&current, recipient_id, target_connection, target_thread)?;
        let now = now_ms();
        let changed = match to {
            delivery_state::ACCEPTED => self.conn.execute(
                "UPDATE addressed_delivery SET state=?1,accepted_at_ms=?2 \
                 WHERE id=?3 AND state IN (?4,?5)",
                params![to, now, current.id, from[0], from.get(1).copied().unwrap_or(from[0])],
            )?,
            delivery_state::OBSERVED => self.conn.execute(
                "UPDATE addressed_delivery SET state=?1,observed_at_ms=?2 \
                 WHERE id=?3 AND state IN (?4,?5)",
                params![to, now, current.id, from[0], from.get(1).copied().unwrap_or(from[0])],
            )?,
            _ => return Err(ControlError::Conflict("unsupported addressed transition".into())),
        };
        if changed == 0 {
            self.insert_event(EventDraft::host(
                &current.work_id,
                "addressed_delivery.late_ack",
                "control/owner",
                env!("CARGO_PKG_VERSION"),
                addressed_refs(&current),
                json!({
                    "attempted_transition": to,
                    "claimed": false,
                    "current_state": current.state,
                    "reason": "late addressed native receipt is inspect-only",
                }),
            ))?;
            return Ok(false);
        }
        self.insert_event(EventDraft::host(
            &current.work_id,
            "addressed_delivery.native_accepted",
            "control/owner",
            env!("CARGO_PKG_VERSION"),
            addressed_refs(&current),
            json!({
                "state": to,
                "recipient_id": current.recipient_id,
                "native_thread": current.target_thread,
            }),
        ))?;
        Ok(true)
    }

    pub fn continuation_for_notification(&self, notification_id: &str) -> Result<Option<Continuation>> {
        Ok(self.conn.query_row(
            "SELECT id,notification_id,work_id,rev,native_thread,turn_id,parent_turn,root_turn,started_at_ms,completed_at_ms,state,final_text FROM continuation WHERE notification_id=?1",
            params![notification_id], map_continuation,
        ).optional()?)
    }

    pub fn block_pending_notification(&mut self, id: &str, reason: &str) -> Result<bool> {
        self.require_writer()?;
        Ok(self.conn.execute("UPDATE notification SET state=?1,last_error=?2 WHERE id=?3 AND state=?4",
            params![notification_state::BLOCKED, truncate_utf8(reason, 1024), id, notification_state::PENDING])? > 0)
    }

    /// Receipt remains accepted when processing outcome is unknown. This is
    /// not a native terminal and must not mark a notification continued.
    pub fn mark_continuation_unknown(&mut self, id: &str) -> Result<bool> {
        self.require_writer()?;
        Ok(self.conn.execute("UPDATE continuation SET state='unknown' WHERE id=?1 AND state='started'", params![id])? > 0)
    }

    fn confirmed_receipt_thread(&self, notification: &Notification, thread_id: &str) -> Result<bool> {
        let Some(confirmed) = self.confirmed_replacement(&notification.work_id)? else {
            return Ok(false);
        };
        Ok(confirmed.replacement_thread_id == thread_id
            && confirmed.origin_thread_id == notification.target_thread
            && notification.target_connection == format!("logical:{}", confirmed.logical_session_id))
    }
}

/// Recipient frozen at send. `Unbound` is a dsh first input whose native id
/// has not been reported yet. It is not the Codex origin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecipientFreeze {
    Unbound,
    Bound { thread: String, provider: String },
}

impl Store {
    pub fn frozen_send_recipient(&self, work_id: &str, notification_id: &str) -> Result<Option<RecipientFreeze>> {
        let Some((refs, payload)) = self.latest_send_event(work_id, notification_id)? else {
            return Ok(None);
        };
        let thread = payload.get("recipient_thread").and_then(|item| item.as_str())
            .or_else(|| refs.get("recipient_thread").and_then(|item| item.as_str()))
            .unwrap_or("");
        let provider = payload.get("recipient_provider").and_then(|item| item.as_str())
            .or_else(|| refs.get("recipient_provider").and_then(|item| item.as_str()))
            .unwrap_or("")
            .to_string();
        let pending = payload.get("recipient_pending").and_then(|item| item.as_bool()).unwrap_or(false)
            || refs.get("recipient_pending").and_then(|item| item.as_bool()).unwrap_or(false);
        if thread.is_empty() {
            return Ok(pending.then_some(RecipientFreeze::Unbound));
        }
        Ok(Some(RecipientFreeze::Bound { thread: thread.to_string(), provider }))
    }

    fn frozen_send_stamp(&self, work_id: &str, notification_id: &str) -> Result<Option<(String, u64)>> {
        let Some((refs, payload)) = self.latest_send_event(work_id, notification_id)? else {
            return Ok(None);
        };
        let attempt = payload.get("attempt_id").and_then(|item| item.as_str())
            .or_else(|| refs.get("attempt_id").and_then(|item| item.as_str()))
            .unwrap_or("");
        let epoch = payload.get("connection_epoch").and_then(|item| item.as_u64())
            .or_else(|| refs.get("connection_epoch").and_then(|item| item.as_u64()))
            .unwrap_or(0);
        if attempt.is_empty() && epoch == 0 {
            return Ok(None);
        }
        Ok(Some((attempt.to_string(), epoch)))
    }

    fn latest_send_event(&self, work_id: &str, notification_id: &str) -> Result<Option<(serde_json::Value, serde_json::Value)>> {
        let mut stmt = self.conn.prepare(
            "SELECT refs_json, payload_json FROM event WHERE work_id=?1 AND kind IN ('notification.sending','notification.recipient') ORDER BY rowid DESC",
        )?;
        let rows = stmt.query_map(params![work_id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
        for row in rows {
            let (refs_raw, payload_raw) = row?;
            let refs: serde_json::Value = serde_json::from_str(&refs_raw).unwrap_or(serde_json::Value::Null);
            if refs.get("notification_id").and_then(|item| item.as_str()) != Some(notification_id) {
                continue;
            }
            let payload: serde_json::Value = serde_json::from_str(&payload_raw).unwrap_or(serde_json::Value::Null);
            return Ok(Some((refs, payload)));
        }
        Ok(None)
    }

    /// The stdout session id of a dsh whose first input was already committed.
    /// The id must be the one the process reported. The Codex origin string
    /// and any other generation or attempt are refused.
    pub fn attach_pending_recipient(
        &mut self,
        notification_id: &str,
        thread_id: &str,
        provider: &str,
        attempt_id: &str,
        connection_epoch: u64,
    ) -> Result<()> {
        self.require_writer()?;
        if thread_id.is_empty() || provider != "dsh" || attempt_id.is_empty() || connection_epoch == 0 {
            return Err(ControlError::Authority("dsh session attach needs the reported id, provider, attempt and generation".into()));
        }
        let notification = self.load_notification(notification_id)?
            .ok_or_else(|| ControlError::NotFound("notification not found".into()))?;
        if notification.state != notification_state::SENDING {
            return Err(ControlError::Conflict("only a sending return can attach its dsh session".into()));
        }
        if thread_id == notification.target_thread {
            return Err(ControlError::Authority("a dsh id that repeats the Codex origin is not this session".into()));
        }
        let Some((refs, payload)) = self.latest_send_event(&notification.work_id, notification_id)? else {
            return Err(ControlError::Conflict("sending return has no recipient record".into()));
        };
        let pending = payload.get("recipient_pending").and_then(|item| item.as_bool()).unwrap_or(false);
        if !pending {
            return Err(ControlError::Conflict("dsh session is already attached".into()));
        }
        let frozen_attempt = payload.get("attempt_id").and_then(|item| item.as_str()).unwrap_or("");
        let frozen_epoch = payload.get("connection_epoch").and_then(|item| item.as_u64()).unwrap_or(0);
        if frozen_attempt != attempt_id || frozen_epoch != connection_epoch {
            return Err(ControlError::Authority("dsh session event does not match the committed attempt and generation".into()));
        }
        let _ = refs;
        insert_event(
            &self.conn,
            &EventDraft::host(
                &notification.work_id,
                "notification.recipient",
                "control/owner",
                env!("CARGO_PKG_VERSION"),
                json!({
                    "notification_id": notification.id,
                    "origin_thread": notification.target_thread,
                    "recipient_thread": thread_id,
                    "recipient_provider": provider,
                    "recipient_pending": false,
                    "attempt_id": attempt_id,
                    "connection_epoch": connection_epoch,
                }),
                json!({
                    "recipient_thread": thread_id,
                    "recipient_provider": provider,
                    "recipient_pending": false,
                    "attempt_id": attempt_id,
                    "connection_epoch": connection_epoch,
                    "source": "stdout_session",
                }),
            )
            .into_event(),
        )?;
        Ok(())
    }

    fn continuation_recipient_ok(
        &self,
        notification: &Notification,
        thread_id: &str,
        turn_id: &str,
        provider: &str,
        attempt_id: &str,
    ) -> Result<()> {
        match self.frozen_send_recipient(&notification.work_id, &notification.id)? {
            Some(RecipientFreeze::Unbound) => {
                return Err(ControlError::Authority("dsh session is not attached; the origin cannot acknowledge this send".into()));
            }
            Some(RecipientFreeze::Bound { thread: frozen_thread, provider: frozen_provider }) => {
                if thread_id != frozen_thread {
                    return Err(ControlError::Authority("original thread cannot acknowledge a replacement send".into()));
                }
                let coincident = frozen_thread == notification.target_thread && frozen_provider == "dsh";
                if coincident && provider != "dsh" {
                    return Err(ControlError::Authority("a different provider with the same native id is not the dsh recipient".into()));
                }
                if !frozen_provider.is_empty() && !provider.is_empty() && provider != frozen_provider {
                    return Err(ControlError::Authority("return receipt provider does not match the frozen recipient".into()));
                }
                if let Some((frozen_attempt, _)) = self.frozen_send_stamp(&notification.work_id, &notification.id)? {
                    if !attempt_id.is_empty() && frozen_attempt != attempt_id {
                        return Err(ControlError::Authority("return receipt is for another addressed attempt".into()));
                    }
                }
                if turn_id.is_empty() {
                    if frozen_provider == "dsh" && provider == "dsh" && !attempt_id.is_empty() {
                        return Ok(());
                    }
                    return Err(ControlError::Authority("native continuation requires a real turn id".into()));
                }
                return Ok(());
            }
            None => {}
        }
        if turn_id.is_empty() {
            return Err(ControlError::Authority("native continuation requires a real turn id".into()));
        }
        let same_target = notification.target_thread == thread_id;
        let confirmed_replacement = if same_target {
            false
        } else {
            self.confirmed_receipt_thread(notification, thread_id)?
        };
        if !same_target && !confirmed_replacement {
            return Err(ControlError::Authority("continuation has no matching native receipt and target".into()));
        }
        Ok(())
    }

    /// Accept one native receipt and record its continuation in the same
    /// transaction. A dsh terminal may omit the native turn id; the attempt,
    /// epoch and dsh recipient are the proof, and no turn id is invented. The
    /// origin thread cannot acknowledge a send that was frozen for dsh.
    pub fn record_native_receipt(
        &mut self,
        notification_id: &str,
        phase: &str,
        thread_id: &str,
        turn_id: &str,
        provider: &str,
        attempt_id: &str,
        connection_epoch: u64,
        detail: &str,
    ) -> Result<String> {
        self.require_writer()?;
        if !matches!(phase, "accepted" | "completed" | "failed" | "cancelled" | "interrupted") {
            return Err(ControlError::Protocol("return receipt phase is not a native terminal".into()));
        }
        let notification = self.load_notification(notification_id)?
            .ok_or_else(|| ControlError::NotFound("notification not found".into()))?;
        self.continuation_recipient_ok(&notification, thread_id, turn_id, provider, attempt_id)?;
        if let Some((_, frozen_epoch)) = self.frozen_send_stamp(&notification.work_id, &notification.id)? {
            if frozen_epoch != 0 && connection_epoch != frozen_epoch {
                return Err(ControlError::Authority("return receipt is for another backend generation".into()));
            }
        }
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current: Notification = tx.query_row(
            "SELECT id,assignment_id,work_id,rev,result_id,target_connection,target_thread,\
             payload_text,delivery_id,state,created_at_ms,sending_at_ms,accepted_at_ms,\
             observed_at_ms,continued_at_ms,last_error FROM notification WHERE id=?1",
            params![notification_id],
            map_notification,
        ).optional()?.ok_or_else(|| ControlError::NotFound("notification not found".into()))?;
        if !matches!(current.state.as_str(), notification_state::SENDING | notification_state::ACCEPTED | notification_state::OBSERVED | notification_state::CONTINUED) {
            return Err(ControlError::Authority("late receipt is inspect-only for this notification state".into()));
        }
        if current.state == notification_state::SENDING {
            tx.execute(
                "UPDATE notification SET state=?1,accepted_at_ms=?2,last_error=NULL WHERE id=?3 AND state=?4",
                params![notification_state::ACCEPTED, now_ms(), notification_id, notification_state::SENDING],
            )?;
        }
        let existing = tx.query_row(
            "SELECT id,notification_id,work_id,rev,native_thread,turn_id,parent_turn,root_turn,\
             started_at_ms,completed_at_ms,state,final_text FROM continuation WHERE notification_id=?1",
            params![notification_id],
            map_continuation,
        ).optional()?;
        let continuation = if let Some(existing) = existing {
            if existing.native_thread != thread_id || existing.turn_id != turn_id {
                return Err(ControlError::Conflict("continuation native identity does not match its receipt".into()));
            }
            existing
        } else {
            let continuation = Continuation {
                id: new_id("cont"),
                notification_id: current.id.clone(),
                work_id: current.work_id.clone(),
                revision: current.revision,
                native_thread: thread_id.to_string(),
                turn_id: turn_id.to_string(),
                parent_turn: None,
                root_turn: None,
                started_at_ms: now_ms(),
                completed_at_ms: None,
                state: "started".to_string(),
                final_text: None,
            };
            tx.execute(
                "INSERT INTO continuation(id,notification_id,work_id,rev,native_thread,turn_id,\
                 parent_turn,root_turn,started_at_ms,completed_at_ms,state,final_text) \
                 VALUES(?1,?2,?3,?4,?5,?6,NULL,NULL,?7,NULL,?8,NULL)",
                params![
                    continuation.id, continuation.notification_id, continuation.work_id,
                    continuation.revision as i64, continuation.native_thread, continuation.turn_id,
                    continuation.started_at_ms, continuation.state
                ],
            )?;
            insert_event(&tx, &EventDraft::host(
                &continuation.work_id,
                "continuation.started",
                "control/owner",
                env!("CARGO_PKG_VERSION"),
                json!({
                    "work_id": continuation.work_id,
                    "revision": continuation.revision,
                    "notification_id": continuation.notification_id,
                    "continuation_id": continuation.id,
                    "native_thread": continuation.native_thread,
                    "native_turn": continuation.turn_id,
                    "recipient_provider": provider,
                }),
                json!({
                    "attempt_id": attempt_id,
                    "connection_epoch": connection_epoch,
                    "provider": provider,
                    "native_turn_absent": turn_id.is_empty(),
                }),
            ).into_event())?;
            continuation
        };
        let terminal = matches!(phase, "completed" | "failed" | "cancelled" | "interrupted");
        if terminal && continuation.state == "started" {
            let bounded = truncate_utf8(detail, 16 * 1024);
            tx.execute(
                "UPDATE continuation SET state=?1,completed_at_ms=?2,final_text=?3 WHERE id=?4",
                params![phase, now_ms(), bounded, continuation.id],
            )?;
            tx.execute(
                "UPDATE notification SET state=?1,continued_at_ms=?2 WHERE id=?3 AND state IN (?4,?5)",
                params![notification_state::CONTINUED, now_ms(), notification_id, notification_state::ACCEPTED, notification_state::OBSERVED],
            )?;
        }
        let id = continuation.id;
        tx.commit()?;
        Ok(id)
    }

    pub fn create_continuation(
        &mut self,
        notification_id: &str,
        thread_id: &str,
        turn_id: &str,
        parent_turn: Option<&str>,
        root_turn: Option<&str>,
    ) -> Result<Continuation> {
        self.require_writer()?;
        let notification = self
            .load_notification(notification_id)?
            .ok_or_else(|| ControlError::NotFound("notification not found".into()))?;
        self.continuation_recipient_ok(&notification, thread_id, turn_id, "", "")?;
        if !matches!(notification.state.as_str(), notification_state::ACCEPTED|notification_state::OBSERVED|notification_state::CONTINUED)
        {
            return Err(ControlError::Authority("continuation has no matching native receipt and target".into()));
        }
        if let Some(existing) = self.conn.query_row(
            "SELECT id,notification_id,work_id,rev,native_thread,turn_id,parent_turn,root_turn,\
             started_at_ms,completed_at_ms,state,final_text FROM continuation WHERE notification_id=?1",
            params![notification_id],
            map_continuation,
        ).optional()? {
            if existing.native_thread != thread_id || existing.turn_id != turn_id {
                return Err(ControlError::Conflict("continuation native identity does not match its receipt".into()));
            }
            return Ok(existing);
        }
        let continuation = Continuation {
            id: new_id("cont"),
            notification_id: notification.id.clone(),
            work_id: notification.work_id.clone(),
            revision: notification.revision,
            native_thread: thread_id.to_string(),
            turn_id: turn_id.to_string(),
            parent_turn: parent_turn.map(str::to_string),
            root_turn: root_turn.map(str::to_string),
            started_at_ms: now_ms(),
            completed_at_ms: None,
            state: "started".to_string(),
            final_text: None,
        };
        self.conn.execute(
            "INSERT INTO continuation(id,notification_id,work_id,rev,native_thread,turn_id,\
             parent_turn,root_turn,started_at_ms,completed_at_ms,state,final_text) \
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,NULL,?10,NULL)",
            params![
                continuation.id,
                continuation.notification_id,
                continuation.work_id,
                continuation.revision as i64,
                continuation.native_thread,
                continuation.turn_id,
                continuation.parent_turn,
                continuation.root_turn,
                continuation.started_at_ms,
                continuation.state
            ],
        )?;
        self.insert_event(EventDraft::host(
            &continuation.work_id,
            "continuation.started",
            "control/owner",
            env!("CARGO_PKG_VERSION"),
            json!({
                "work_id": continuation.work_id,
                "revision": continuation.revision,
                "notification_id": continuation.notification_id,
                "continuation_id": continuation.id,
                "native_thread": continuation.native_thread,
                "native_turn": continuation.turn_id,
            }),
            json!({"parent_turn": continuation.parent_turn, "root_turn": continuation.root_turn}),
        ))?;
        Ok(continuation)
    }

    pub fn finish_continuation(
        &mut self,
        id: &str,
        state: &str,
        final_text: Option<&str>,
    ) -> Result<()> {
        self.require_writer()?;
        let bounded = final_text.map(|t| truncate_utf8(t, 16 * 1024));
        self.conn.execute(
            "UPDATE continuation SET state=?1,completed_at_ms=?2,final_text=?3 WHERE id=?4",
            params![state, now_ms(), bounded, id],
        )?;
        if let Some(c) = self.load_continuation(id)? {
            self.conn.execute(
                "UPDATE notification SET state=?1,continued_at_ms=?2 WHERE id=?3 AND state IN (?4,?5)",
                params![
                    notification_state::CONTINUED,
                    now_ms(),
                    c.notification_id,
                    notification_state::ACCEPTED,
                    notification_state::OBSERVED
                ],
            )?;
            self.insert_event(EventDraft::model(
                &c.work_id,
                "continuation.terminal",
                "control/owner",
                env!("CARGO_PKG_VERSION"),
                json!({
                    "work_id": c.work_id,
                    "revision": c.revision,
                    "notification_id": c.notification_id,
                    "continuation_id": c.id,
                    "native_thread": c.native_thread,
                    "native_turn": c.turn_id,
                }),
                json!({
                    "state": state,
                    "final_text_bytes": final_text.map(str::len).unwrap_or(0),
                    "final_text_present": final_text.is_some(),
                }),
            ))?;
        }
        Ok(())
    }

    pub fn record_continuation_text(&mut self, id: &str, text: &str) -> Result<()> {
        self.require_writer()?;
        let bounded = truncate_utf8(text, 16 * 1024);
        self.conn.execute(
            "UPDATE continuation SET final_text=?1 WHERE id=?2",
            params![bounded, id],
        )?;
        Ok(())
    }

    pub fn insert_event(&mut self, draft: EventDraft) -> Result<()> {
        self.require_writer()?;
        insert_event(&self.conn, &draft.into_event())
    }

    pub fn insert_event_in_tx(&self, tx: &rusqlite::Transaction<'_>, draft: EventDraft) -> Result<()> {
        insert_event(tx, &draft.into_event())
    }

    pub fn events_for_work(&self, work_id: &str, limit: usize) -> Result<Vec<Event>> {
        let mut stmt = self.conn.prepare(
            "SELECT id,work_id,kind,producer,adapter_version,epistemic,observed,refs_json,\
             payload_json,created_at_ms FROM event WHERE work_id=?1 \
             ORDER BY created_at_ms,rowid LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![work_id, limit as i64], |r| {
            Ok(Event {
                id: r.get(0)?,
                work_id: r.get(1)?,
                kind: r.get(2)?,
                producer: r.get(3)?,
                adapter_version: r.get(4)?,
                epistemic: r.get(5)?,
                observed: r.get::<_, i64>(6)? != 0,
                refs_json: r.get(7)?,
                payload_json: r.get(8)?,
                created_at_ms: r.get(9)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Newest stored event for this work. Not the oldest `events_for_work` page.
    pub fn latest_event_for_work(&self, work_id: &str) -> Result<Option<RecordedEvent>> {
        latest_event(&self.conn, work_id)
    }

    pub fn list_works(&self, limit: usize) -> Result<Vec<Work>> {
        let mut stmt = self.conn.prepare(
            "SELECT id,project,scope,created_at_ms,revoked_at_ms,revoke_reason FROM work \
             ORDER BY created_at_ms DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], map_work)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn inspect(&self, work_id: &str) -> Result<InspectView> {
        let work = self
            .load_work(work_id)?
            .ok_or_else(|| ControlError::NotFound(format!("unknown work {work_id}")))?;
        let revisions = {
            let mut stmt = self.conn.prepare(
                "SELECT work_id,rev,created_at_ms,authority,state FROM revision WHERE work_id=?1 ORDER BY rev",
            )?;
            let rows = stmt.query_map(params![work_id], map_revision)?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };
        let grants = {
            let mut stmt = self.conn.prepare(
                "SELECT id,work_id,rev,destination,scope,allowed_task,allowed_task_hash,\
                 max_assignments,used_assignments,continuation,created_at_ms,revoked_at_ms,authority,execution_policy \
                 FROM grant WHERE work_id=?1 ORDER BY rev",
            )?;
            let rows = stmt.query_map(params![work_id], map_grant)?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };
        let bindings = {
            let mut stmt = self.conn.prepare(
                "SELECT id,work_id,rev,adapter,adapter_version,connection_id,thread_id,\
                 model_reported,effort_reported,cwd,created_at_ms FROM binding WHERE work_id=?1 ORDER BY created_at_ms",
            )?;
            let rows = stmt.query_map(params![work_id], map_binding)?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };
        let assignments = {
            let mut stmt = self.conn.prepare(
                "SELECT id,work_id,rev,grant_id,binding_id,origin_connection,origin_thread,\
                 origin_turn,origin_call,payload_hash,payload_json,state,ack_json,created_at_ms \
                 FROM assignment WHERE work_id=?1 ORDER BY created_at_ms",
            )?;
            let rows = stmt.query_map(params![work_id], map_assignment)?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };
        let attempts = {
            let mut stmt = self.conn.prepare(
                "SELECT id,assignment_id,work_id,rev,binding_id,destination,adapter_version,\
                 route_json,state,presend_at_ms,started_at_ms,ended_at_ms,pid,native_session,\
                 exit_code,diagnostic,native_cancel_requested_at_ms,native_terminal \
                 FROM attempt WHERE work_id=?1 ORDER BY presend_at_ms",
            )?;
            let rows = stmt.query_map(params![work_id], map_attempt)?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };
        let results = {
            let mut stmt = self.conn.prepare(
                "SELECT id,assignment_id,work_id,rev,status,text,bytes,sha256,reason,produced_at_ms \
                 FROM result WHERE work_id=?1 ORDER BY produced_at_ms",
            )?;
            let rows = stmt.query_map(params![work_id], map_result)?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };
        let notifications = self.notifications_for_work(work_id)?;
        let addressed_deliveries = self.addressed_deliveries_for_work(work_id)?;
        let continuations = {
            let mut stmt = self.conn.prepare(
                "SELECT id,notification_id,work_id,rev,native_thread,turn_id,parent_turn,root_turn,\
                 started_at_ms,completed_at_ms,state,final_text FROM continuation WHERE work_id=?1 \
                 ORDER BY started_at_ms",
            )?;
            let rows = stmt.query_map(params![work_id], map_continuation)?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };
        let events = self.events_for_work(work_id, 500)?;
        let latest_event = self.latest_event_for_work(work_id)?;
        Ok(InspectView {
            work,
            revisions,
            grants,
            bindings,
            assignments,
            attempts,
            results,
            notifications,
            addressed_deliveries,
            continuations,
            events,
            latest_event,
        })
    }
}

fn validate_start(req: &StartRequest) -> Result<()> {
    if req.project.trim().is_empty() {
        return Err(ControlError::Authority("project is required".into()));
    }
    if req.scope.trim().is_empty() {
        return Err(ControlError::Authority("scope is required".into()));
    }
    if req.allowed_task.trim().is_empty() {
        return Err(ControlError::Authority("allowed task is required".into()));
    }
    if req.allowed_task.len() > 16 * 1024 {
        return Err(ControlError::Authority(
            "allowed task exceeds 16 KiB".into(),
        ));
    }
    if req.max_assignments == 0 {
        return Err(ControlError::Authority(
            "max assignments must be at least one".into(),
        ));
    }
    if req.destination != "dsh" {
        return Err(ControlError::Authority(format!(
            "unsupported destination {:?}; this candidate implements only native dsh",
            req.destination
        )));
    }
    if req.primary != "codex" {
        return Err(ControlError::Authority(format!(
            "unsupported primary {:?}; this candidate implements only Codex app-server",
            req.primary
        )));
    }
    Ok(())
}

fn bounded_bytes(s: &str) -> usize {
    s.len()
}

fn attempt_id_tx(tx: &rusqlite::Transaction<'_>, assignment_id: &str) -> Result<Option<String>> {
    Ok(tx
        .query_row(
            "SELECT id FROM attempt WHERE assignment_id=?1 ORDER BY presend_at_ms DESC LIMIT 1",
            params![assignment_id],
            |r| r.get(0),
        )
        .optional()?)
}

fn validate_addressed_recipient(conn: &Connection, recipient: &AddressedRecipient) -> Result<()> {
    if recipient.recipient_id.trim().is_empty() || recipient.recipient_id.len() > 200 {
        return Err(ControlError::Authority(
            "addressed recipient needs a bounded explicit identity".into(),
        ));
    }
    if recipient.logical_session_id.trim().is_empty() || recipient.logical_session_id.len() > 200 {
        return Err(ControlError::Authority(
            "addressed recipient needs a frozen logical session".into(),
        ));
    }
    if recipient.target_connection.trim().is_empty() || recipient.target_connection.len() > 500 {
        return Err(ControlError::Authority(
            "addressed recipient needs a frozen native connection".into(),
        ));
    }
    if recipient.target_thread.trim().is_empty() || recipient.target_thread.len() > 500 {
        return Err(ControlError::Authority(
            "addressed recipient needs a frozen native thread".into(),
        ));
    }
    if recipient.recipient_work_id.trim().is_empty()
        || recipient.recipient_work_id.len() > 200
        || recipient.recipient_revision == 0
    {
        return Err(ControlError::Authority(
            "addressed recipient needs its own work/revision".into(),
        ));
    }
    if recipient.visibility != delivery_visibility::RESULT
        && recipient.visibility != delivery_visibility::METADATA
    {
        return Err(ControlError::Authority(
            "addressed recipient visibility must be result or metadata".into(),
        ));
    }
    let work = load_work_tx(conn, &recipient.recipient_work_id)?
        .ok_or_else(|| ControlError::NotFound("recipient work not found".into()))?;
    if work.revoked_at_ms.is_some() {
        return Err(ControlError::Authority("recipient work is revoked".into()));
    }
    let latest_rev: i64 = conn.query_row(
        "SELECT COALESCE(MAX(rev),0) FROM revision WHERE work_id=?1",
        params![recipient.recipient_work_id],
        |r| r.get(0),
    )?;
    let revision: Revision = conn
        .query_row(
            "SELECT work_id,rev,created_at_ms,authority,state FROM revision \
             WHERE work_id=?1 AND rev=?2",
            params![recipient.recipient_work_id, recipient.recipient_revision as i64],
            map_revision,
        )
        .optional()?
        .ok_or_else(|| ControlError::NotFound("recipient revision not found".into()))?;
    if revision.state != revision_state::OPEN || latest_rev != recipient.recipient_revision as i64 {
        return Err(ControlError::Authority(
            "recipient revision is not current/open".into(),
        ));
    }
    if recipient.grant_id.trim().is_empty() {
        if recipient.continuation {
            return Err(ControlError::Authority(
                "a continuation recipient needs its own current grant".into(),
            ));
        }
        return Ok(());
    }
    let grant: Grant = conn
        .query_row(
            "SELECT id,work_id,rev,destination,scope,allowed_task,allowed_task_hash,\
             max_assignments,used_assignments,continuation,created_at_ms,revoked_at_ms,authority,execution_policy \
             FROM grant WHERE id=?1",
            params![recipient.grant_id],
            map_grant,
        )
        .optional()?
        .ok_or_else(|| ControlError::NotFound("recipient grant not found".into()))?;
    if grant.work_id != recipient.recipient_work_id
        || grant.revision != recipient.recipient_revision
        || grant.revoked_at_ms.is_some()
    {
        return Err(ControlError::Authority(
            "recipient grant is not current for its work/revision".into(),
        ));
    }
    if recipient.continuation && !grant.continuation {
        return Err(ControlError::Authority(
            "recipient grant has no continuation right".into(),
        ));
    }
    Ok(())
}

fn load_addressed_tx(
    conn: &Connection,
    id: &str,
) -> Result<Option<AddressedDelivery>> {
    Ok(conn.query_row(
        "SELECT id,result_id,work_id,rev,assignment_id,attempt_id,recipient_id,\
         logical_session_id,target_connection,target_thread,recipient_work_id,recipient_rev,\
         grant_id,continuation,visibility,state,created_at_ms,sending_at_ms,accepted_at_ms,\
         observed_at_ms,read_at_ms,received_at_ms,receipt_id,last_error \
         FROM addressed_delivery WHERE id=?1",
        params![id],
        map_addressed_delivery,
    ).optional()?)
}

fn ensure_addressed_identity(
    delivery: &AddressedDelivery,
    recipient_id: &str,
    target_connection: &str,
    target_thread: &str,
) -> Result<()> {
    if delivery.recipient_id != recipient_id
        || delivery.target_connection != target_connection
        || delivery.target_thread != target_thread
    {
        return Err(ControlError::Authority(
            "reader/native binding does not match the frozen addressed recipient".into(),
        ));
    }
    Ok(())
}

fn addressed_refs(delivery: &AddressedDelivery) -> Value {
    json!({
        "work_id": delivery.work_id,
        "revision": delivery.revision,
        "assignment_id": delivery.assignment_id,
        "attempt_id": delivery.attempt_id,
        "result_id": delivery.result_id,
        "delivery_id": delivery.id,
        "recipient_id": delivery.recipient_id,
        "recipient_work_id": delivery.recipient_work_id,
        "recipient_revision": delivery.recipient_revision,
        "logical_session_id": delivery.logical_session_id,
        "target_connection": delivery.target_connection,
        "target_thread": delivery.target_thread,
        "grant_id": delivery.grant_id,
    })
}

fn insert_event(conn: &Connection, event: &Event) -> Result<()> {
    conn.execute(
        "INSERT INTO event(id,work_id,kind,producer,adapter_version,epistemic,observed,\
         refs_json,payload_json,created_at_ms) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
        params![
            event.id,
            event.work_id,
            event.kind,
            event.producer,
            event.adapter_version,
            event.epistemic,
            if event.observed { 1 } else { 0 },
            event.refs_json,
            event.payload_json,
            event.created_at_ms
        ],
    )?;
    Ok(())
}

fn load_work_tx(conn: &Connection, work_id: &str) -> Result<Option<Work>> {
    let mut stmt = conn.prepare(
        "SELECT id,project,scope,created_at_ms,revoked_at_ms,revoke_reason FROM work WHERE id=?1",
    )?;
    Ok(stmt.query_row(params![work_id], map_work).optional()?)
}

fn map_work(r: &rusqlite::Row<'_>) -> rusqlite::Result<Work> {
    Ok(Work {
        id: r.get(0)?,
        project: r.get(1)?,
        scope: r.get(2)?,
        created_at_ms: r.get(3)?,
        revoked_at_ms: r.get(4)?,
        revoke_reason: r.get(5)?,
    })
}

fn map_revision(r: &rusqlite::Row<'_>) -> rusqlite::Result<Revision> {
    Ok(Revision {
        work_id: r.get(0)?,
        revision: r.get::<_, i64>(1)? as u64,
        created_at_ms: r.get(2)?,
        authority: r.get(3)?,
        state: r.get(4)?,
    })
}

fn map_grant(r: &rusqlite::Row<'_>) -> rusqlite::Result<Grant> {
    Ok(Grant {
        id: r.get(0)?,
        work_id: r.get(1)?,
        revision: r.get::<_, i64>(2)? as u64,
        destination: r.get(3)?,
        scope: r.get(4)?,
        allowed_task: r.get(5)?,
        allowed_task_hash: r.get(6)?,
        max_assignments: r.get::<_, i64>(7)? as u32,
        used_assignments: r.get::<_, i64>(8)? as u32,
        continuation: r.get::<_, i64>(9)? != 0,
        created_at_ms: r.get(10)?,
        revoked_at_ms: r.get(11)?,
        authority: r.get(12)?,
        execution_policy: serde_json::from_str(&r.get::<_, String>(13)?).map_err(|_| rusqlite::Error::InvalidQuery)?,
    })
}

fn map_binding(r: &rusqlite::Row<'_>) -> rusqlite::Result<NativeBinding> {
    Ok(NativeBinding {
        id: r.get(0)?,
        work_id: r.get(1)?,
        revision: r.get::<_, i64>(2)? as u64,
        adapter: r.get(3)?,
        adapter_version: r.get(4)?,
        connection_id: r.get(5)?,
        thread_id: r.get(6)?,
        model_reported: r.get(7)?,
        effort_reported: r.get(8)?,
        cwd: r.get(9)?,
        created_at_ms: r.get(10)?,
    })
}

fn map_assignment(r: &rusqlite::Row<'_>) -> rusqlite::Result<Assignment> {
    Ok(Assignment {
        id: r.get(0)?,
        work_id: r.get(1)?,
        revision: r.get::<_, i64>(2)? as u64,
        grant_id: r.get(3)?,
        binding_id: r.get(4)?,
        origin_connection: r.get(5)?,
        origin_thread: r.get(6)?,
        origin_turn: r.get(7)?,
        origin_call: r.get(8)?,
        payload_hash: r.get(9)?,
        payload_json: r.get(10)?,
        state: r.get(11)?,
        ack_json: r.get(12)?,
        created_at_ms: r.get(13)?,
    })
}

fn map_attempt(r: &rusqlite::Row<'_>) -> rusqlite::Result<Attempt> {
    Ok(Attempt {
        id: r.get(0)?,
        assignment_id: r.get(1)?,
        work_id: r.get(2)?,
        revision: r.get::<_, i64>(3)? as u64,
        binding_id: r.get(4)?,
        destination: r.get(5)?,
        adapter_version: r.get(6)?,
        route_json: r.get(7)?,
        state: r.get(8)?,
        presend_at_ms: r.get(9)?,
        started_at_ms: r.get(10)?,
        ended_at_ms: r.get(11)?,
        pid: r.get::<_, Option<i64>>(12)?.map(|p| p as u32),
        native_session: r.get(13)?,
        exit_code: r.get(14)?,
        diagnostic: r.get(15)?,
        native_cancel_requested_at_ms: r.get(16)?,
        native_terminal: r.get(17)?,
    })
}

fn map_result(r: &rusqlite::Row<'_>) -> rusqlite::Result<ResultArtifact> {
    Ok(ResultArtifact {
        id: r.get(0)?,
        assignment_id: r.get(1)?,
        work_id: r.get(2)?,
        revision: r.get::<_, i64>(3)? as u64,
        status: r.get(4)?,
        text: r.get(5)?,
        bytes: r.get::<_, i64>(6)? as usize,
        sha256: r.get(7)?,
        reason: r.get(8)?,
        produced_at_ms: r.get(9)?,
    })
}

fn map_notification(r: &rusqlite::Row<'_>) -> rusqlite::Result<Notification> {
    Ok(Notification {
        id: r.get(0)?,
        assignment_id: r.get(1)?,
        work_id: r.get(2)?,
        revision: r.get::<_, i64>(3)? as u64,
        result_id: r.get(4)?,
        target_connection: r.get(5)?,
        target_thread: r.get(6)?,
        payload_text: r.get(7)?,
        delivery_id: r.get(8)?,
        state: r.get(9)?,
        created_at_ms: r.get(10)?,
        sending_at_ms: r.get(11)?,
        accepted_at_ms: r.get(12)?,
        observed_at_ms: r.get(13)?,
        continued_at_ms: r.get(14)?,
        last_error: r.get(15)?,
    })
}

fn map_addressed_delivery(r: &rusqlite::Row<'_>) -> rusqlite::Result<AddressedDelivery> {
    Ok(AddressedDelivery {
        id: r.get(0)?,
        result_id: r.get(1)?,
        work_id: r.get(2)?,
        revision: r.get::<_, i64>(3)? as u64,
        assignment_id: r.get(4)?,
        attempt_id: r.get(5)?,
        recipient_id: r.get(6)?,
        logical_session_id: r.get(7)?,
        target_connection: r.get(8)?,
        target_thread: r.get(9)?,
        recipient_work_id: r.get(10)?,
        recipient_revision: r.get::<_, i64>(11)? as u64,
        grant_id: r.get(12)?,
        continuation: r.get::<_, i64>(13)? != 0,
        visibility: r.get(14)?,
        state: r.get(15)?,
        created_at_ms: r.get(16)?,
        sending_at_ms: r.get(17)?,
        accepted_at_ms: r.get(18)?,
        observed_at_ms: r.get(19)?,
        read_at_ms: r.get(20)?,
        received_at_ms: r.get(21)?,
        receipt_id: r.get(22)?,
        last_error: r.get(23)?,
    })
}

fn map_continuation(r: &rusqlite::Row<'_>) -> rusqlite::Result<Continuation> {
    Ok(Continuation {
        id: r.get(0)?,
        notification_id: r.get(1)?,
        work_id: r.get(2)?,
        revision: r.get::<_, i64>(3)? as u64,
        native_thread: r.get(4)?,
        turn_id: r.get(5)?,
        parent_turn: r.get(6)?,
        root_turn: r.get(7)?,
        started_at_ms: r.get(8)?,
        completed_at_ms: r.get(9)?,
        state: r.get(10)?,
        final_text: r.get(11)?,
    })
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct InspectView {
    pub work: Work,
    pub revisions: Vec<Revision>,
    pub grants: Vec<Grant>,
    pub bindings: Vec<NativeBinding>,
    pub assignments: Vec<Assignment>,
    pub attempts: Vec<Attempt>,
    pub results: Vec<ResultArtifact>,
    pub notifications: Vec<Notification>,
    pub addressed_deliveries: Vec<AddressedDelivery>,
    pub continuations: Vec<Continuation>,
    pub events: Vec<Event>,
    /// Newest stored event. Independent of the oldest-first `events` page.
    pub latest_event: Option<RecordedEvent>,
}

/// One already-recorded event. Payload and raw refs are not copied.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct RecordedEvent {
    pub id: String,
    pub kind: String,
    pub producer: String,
    pub created_at_ms: i64,
    pub attempt_id: String,
}

fn attempt_from_refs(refs_json: &str) -> String {
    serde_json::from_str::<serde_json::Value>(refs_json)
        .ok()
        .and_then(|refs| refs.get("attempt_id").and_then(|value| value.as_str()).map(str::trim).filter(|id| !id.is_empty()).map(str::to_string))
        .unwrap_or_default()
}

fn latest_event(conn: &Connection, work_id: &str) -> Result<Option<RecordedEvent>> {
    let mut stmt = conn.prepare(
        "SELECT id,kind,producer,created_at_ms,refs_json FROM event WHERE work_id=?1 \
         ORDER BY created_at_ms DESC, rowid DESC LIMIT 1",
    )?;
    let mut rows = stmt.query(params![work_id])?;
    let Some(row) = rows.next()? else { return Ok(None); };
    let refs_json: String = row.get(4)?;
    Ok(Some(RecordedEvent {
        id: row.get(0)?,
        kind: row.get(1)?,
        producer: row.get(2)?,
        created_at_ms: row.get(3)?,
        attempt_id: attempt_from_refs(&refs_json),
    }))
}

fn policy_for(req: &StartRequest) -> Result<ExecutionPolicy> {
    let root = std::fs::canonicalize(&req.cwd)
        .map_err(|_| ControlError::Authority("project cwd is unavailable".into()))?;
    Ok(ExecutionPolicy { project_root: root.to_string_lossy().into_owned(), filesystem: req.worker_filesystem.clone() })
}

fn schema_declarations(conn: &Connection) -> Result<std::collections::BTreeMap<String, String>> {
    let mut statement = conn.prepare("SELECT type,name,sql FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%' ORDER BY name")?;
    let rows = statement.query_map([], |row| Ok((row.get::<_,String>(0)?, row.get::<_,String>(1)?, row.get::<_,Option<String>>(2)?)))?;
    let mut declarations = std::collections::BTreeMap::new();
    for row in rows {
        let (kind, name, sql) = row?;
        let normalized = sql.unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ").to_ascii_lowercase();
        declarations.insert(format!("{kind}/{name}"), normalized);
    }
    Ok(declarations)
}

fn schema_marker(conn: &Connection) -> Result<u32> {
    let marker = conn.query_row("SELECT value FROM meta WHERE key='schema'", [], |r| r.get::<_, String>(0))
        .map_err(|_| ControlError::Schema("foreign or unmarked control database".into()))?;
    marker
        .parse::<u32>()
        .map_err(|_| ControlError::Schema("unsupported control schema; database left unchanged".into()))
}

fn verify_schema(conn: &Connection) -> Result<()> {
    if schema_marker(conn)? != SCHEMA {
        return Err(ControlError::Schema("unsupported control schema; database left unchanged".into()));
    }
    // The marker alone does not identify this authority. Validate the complete
    // declared table/index layout on the private copy before any writer PRAGMA.
    let reference = Connection::open_in_memory()?;
    init_schema(&reference)?;
    if schema_declarations(conn)? != schema_declarations(&reference)? {
        return Err(ControlError::Schema("foreign/incomplete control schema; source bytes unchanged".into()));
    }
    Ok(())
}

/// Preflight accepts the exact current layout, or the accepted schema 2 body
/// with only the additive addressed-delivery objects absent.  Anything extra or
/// different is foreign; it is never silently altered.
fn verify_schema_compatible(conn: &Connection) -> Result<()> {
    match schema_marker(conn)? {
        SCHEMA => verify_schema(conn),
        MIGRATABLE_SCHEMA => {
            let reference = Connection::open_in_memory()?;
            init_schema(&reference)?;
            let mut expected = schema_declarations(&reference)?;
            for name in ADDITIVE_SCHEMA_OBJECTS {
                expected.remove(name);
            }
            if schema_declarations(conn)? != expected {
                return Err(ControlError::Schema(
                    "foreign/incomplete control schema; source bytes unchanged".into(),
                ));
            }
            Ok(())
        }
        _ => Err(ControlError::Schema(
            "unsupported control schema; database left unchanged".into(),
        )),
    }
}

#[cfg(test)]
mod schema_tests {
    use super::*;

    #[test]
    fn schema2_layout_migrates_additively_without_losing_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DB_FILE);
        {
            let conn = Connection::open(&path).unwrap();
            init_schema(&conn).unwrap();
            conn.execute(
                "INSERT INTO work(id,project,scope,created_at_ms,revoked_at_ms,revoke_reason) \
                 VALUES('work-legacy','legacy','legacy',1,NULL,NULL)",
                [],
            )
            .unwrap();
            conn.execute_batch(
                "DROP TABLE addressed_delivery; \
                 UPDATE meta SET value='2' WHERE key='schema';",
            )
            .unwrap();
        }
        {
            let conn = Connection::open(&path).unwrap();
            verify_schema_compatible(&conn).unwrap();
            assert_eq!(schema_marker(&conn).unwrap(), MIGRATABLE_SCHEMA);
            init_schema(&conn).unwrap();
            verify_schema(&conn).unwrap();
            assert_eq!(schema_marker(&conn).unwrap(), SCHEMA);
            let preserved: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM work WHERE id='work-legacy'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(preserved, 1);
            let addressed: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_schema \
                     WHERE type='table' AND name='addressed_delivery'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(addressed, 1);
        }
    }

    #[test]
    fn latest_event_is_the_newest_row_not_the_oldest_page() {
        let conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        {
            let insert = |id: &str, at: i64, kind: &str, refs: &str, payload: &str| {
                conn.execute(
                    "INSERT INTO event(id,work_id,kind,producer,adapter_version,epistemic,observed,refs_json,payload_json,created_at_ms) \
                     VALUES(?1,'work-many',?2,'control/owner','test','host_observed',1,?3,?4,?5)",
                    params![id, kind, refs, payload, at],
                ).unwrap();
            };
            for n in 1..=500 {
                insert(&format!("evt-{n:04}"), n, "attempt.started", r#"{"attempt_id":"att-old"}"#, "SECRET-OLD");
            }
            insert("evt-tie-old", 9000, "attempt.started", r#"{"attempt_id":"att-a","native_turn":"parent-SECRET"}"#, "SECRET-A");
            insert("evt-tie-new", 9000, "attempt.presend", r#"{"native_turn":"parent-SECRET","assignment_id":"asg-b"}"#, "SECRET-B");
        }
        let oldest: Vec<String> = {
            let mut stmt = conn.prepare(
                "SELECT id FROM event WHERE work_id=?1 ORDER BY created_at_ms,rowid LIMIT 500",
            ).unwrap();
            let rows = stmt.query_map(params!["work-many"], |row| row.get(0)).unwrap();
            rows.collect::<std::result::Result<Vec<_>, _>>().unwrap()
        };
        assert_eq!(oldest.len(), 500);
        assert_eq!(oldest[0], "evt-0001");
        assert!(!oldest.iter().any(|id| id == "evt-tie-new"));
        let latest = latest_event(&conn, "work-many").unwrap().unwrap();
        assert_eq!(latest.id, "evt-tie-new");
        assert_eq!(latest.kind, "attempt.presend");
        assert_eq!(latest.producer, "control/owner");
        assert_eq!(latest.created_at_ms, 9000);
        assert!(latest.attempt_id.is_empty());
        assert!(!format!("{latest:?}").contains("SECRET"));
        assert!(!format!("{latest:?}").contains("parent-SECRET"));
    }

    #[test]
    fn schema_compatibility_rejects_a_foreign_extra_table() {
        let conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        conn.execute_batch("CREATE TABLE foreign_data(value TEXT);")
            .unwrap();
        assert!(verify_schema_compatible(&conn).is_err());
    }
}
