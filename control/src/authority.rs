//! Trusted user-side authority commands and the single owner wrapper.
//!
//! The CLI is a same-user cooperating door, not a hostile-process
//! authentication boundary.  It can establish a bounded grant, request a
//! revision, request revocation and inspect state.  It cannot expand a model
//! call's authority.

use crate::ids::{BoundTask, new_id, now_ms};
use crate::model::*;
use crate::process::{OwnerLease, ProcessError};
use crate::store::{ControlError, InspectView, RevokeReport, Store};
use serde_json::json;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub enum AuthorityError {
    Store(ControlError),
    Process(ProcessError),
    Io(String),
    NotOwner(String),
}

impl std::fmt::Display for AuthorityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Store(e) => write!(f, "{e}"),
            Self::Process(e) => write!(f, "{e}"),
            Self::Io(e) | Self::NotOwner(e) => f.write_str(e),
        }
    }
}

impl std::error::Error for AuthorityError {}

impl From<ControlError> for AuthorityError {
    fn from(value: ControlError) -> Self {
        Self::Store(value)
    }
}

impl From<ProcessError> for AuthorityError {
    fn from(value: ProcessError) -> Self {
        Self::Process(value)
    }
}

type Result<T> = std::result::Result<T, AuthorityError>;

/// The one cooperating owner/writer.  The OS lease is held for this object's
/// lifetime; the owner epoch records which process wrote presend markers.
pub struct Owner {
    home: PathBuf,
    store: Store,
    lease: OwnerLease,
    epoch: i64,
    revoke_reports: Vec<String>,
}

impl Owner {
    pub fn open(home: &Path) -> Result<Self> {
        std::fs::create_dir_all(home)
            .map_err(|e| AuthorityError::Io(format!("cannot create control home: {e}")))?;
        let lease = OwnerLease::acquire(home)?;
        let mut store = Store::open_owner(home)?;
        let epoch = store.begin_owner_epoch(std::process::id())?;
        let recovery = store.recover_after_crash(epoch)?;
        let mut owner = Self {
            home: home.to_path_buf(),
            store,
            lease,
            epoch,
            revoke_reports: Vec::new(),
        };
        if recovery.unknown_attempts
            + recovery.unknown_notifications
            + recovery.unknown_assignments
            + recovery.stale_connections
            > 0
        {
            owner.revoke_reports.push(format!(
                "previous-owner recovery: {} unknown attempts, {} unknown notifications, {} unknown assignments, {} stale connections",
                recovery.unknown_attempts,
                recovery.unknown_notifications,
                recovery.unknown_assignments,
                recovery.stale_connections
            ));
        }
        let applied = owner.apply_revoke_markers()?;
        if !applied.is_empty() {
            owner.revoke_reports.push(format!(
                "applied {} pending revoke marker(s)",
                applied.len()
            ));
        }
        Ok(owner)
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn epoch(&self) -> i64 {
        self.epoch
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn store_mut(&mut self) -> &mut Store {
        &mut self.store
    }

    pub fn lease_name(&self) -> &str {
        &self.lease.name
    }

    pub fn diagnostics(&self) -> &[String] {
        &self.revoke_reports
    }

    pub fn issue_work(&mut self, req: &StartRequest) -> Result<StartView> {
        let view = self.store.issue_work(req, self.epoch)?;
        self.store.insert_event(crate::evidence::EventDraft::host(
            &view.work.id,
            "config.route",
            "control/cli",
            env!("CARGO_PKG_VERSION"),
            json!({
                "work_id": view.work.id,
                "revision": view.revision.revision,
                "grant_id": view.grant.id,
                "binding_id": null,
            }),
            json!({
                "primary": req.primary,
                "destination": req.destination,
                "requested_model": req.requested_model,
                "requested_effort": req.requested_effort,
                "cwd": req.cwd,
                "max_assignments": req.max_assignments,
                "continuation": req.continuation,
                "authority": req.authority,
            }),
        ))?;
        Ok(view)
    }

    pub fn add_revision(&mut self, work_id: &str, req: &StartRequest) -> Result<StartView> {
        Ok(self.store.add_revision(work_id, req, self.epoch)?)
    }

    pub fn revoke_local(&mut self, work_id: &str, reason: &str, requester: &str) -> Result<RevokeReport> {
        Ok(self.store.revoke(work_id, reason, requester)?)
    }

    pub fn inspect(&self, work_id: &str) -> Result<InspectView> {
        Ok(self.store.inspect(work_id)?)
    }

    /// Apply trusted revoke intent files before new effects.  This is the
    /// cross-process revoke door: the CLI writes a marker; the live owner
    /// (which holds the single writer lease) adopts it.  A marker racing an
    /// already-started native effect cannot undo that effect.
    pub fn apply_revoke_markers(&mut self) -> Result<Vec<String>> {
        let dir = self.home.join("revoke");
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => {
                return Err(AuthorityError::Io(format!(
                    "cannot read revoke markers: {e}"
                )));
            }
        };
        let mut applied = Vec::new();
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => continue,
            };
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let raw = match std::fs::read_to_string(&path) {
                Ok(raw) => raw,
                Err(_) => continue,
            };
            let value: serde_json::Value = match serde_json::from_str(&raw) {
                Ok(value) => value,
                Err(_) => {
                    self.revoke_reports
                        .push(format!("revoke marker unreadable: {}", path.display()));
                    continue;
                }
            };
            let work_id = value.get("work_id").and_then(|v| v.as_str()).unwrap_or("");
            let reason = value
                .get("reason")
                .and_then(|v| v.as_str())
                .unwrap_or("trusted revoke request");
            let requester = value
                .get("requester")
                .and_then(|v| v.as_str())
                .unwrap_or("control-cli");
            if work_id.is_empty() {
                self.revoke_reports
                    .push(format!("revoke marker without work_id: {}", path.display()));
                continue;
            }
            match self.store.revoke(work_id, reason, requester) {
                Ok(report) => {
                    applied.push(format!(
                        "{}:{} changed={}",
                        work_id, report.revoked_at_ms, report.changed
                    ));
                    let _ = std::fs::remove_file(&path);
                }
                Err(e) => {
                    self.revoke_reports.push(format!(
                        "revoke marker for {work_id} not applied: {e}"
                    ));
                }
            }
        }
        Ok(applied)
    }

    /// Persist a revoke intent without needing the DB writer lease.  The file
    /// is written to a unique name and atomically renamed.
    pub fn write_revoke_marker(
        home: &Path,
        work_id: &str,
        reason: &str,
        requester: &str,
    ) -> Result<PathBuf> {
        let dir = home.join("revoke");
        std::fs::create_dir_all(&dir)
            .map_err(|e| AuthorityError::Io(format!("cannot create revoke dir: {e}")))?;
        let name = format!("{}-{}.json", work_id, new_id("rq"));
        let tmp = dir.join(format!(".{name}.tmp"));
        let final_path = dir.join(&name);
        let payload = json!({
            "work_id": work_id,
            "reason": reason,
            "requester": requester,
            "requested_at_ms": now_ms(),
        });
        std::fs::write(&tmp, serde_json::to_vec_pretty(&payload).unwrap_or_default())
            .map_err(|e| AuthorityError::Io(format!("cannot write revoke marker: {e}")))?;
        std::fs::rename(&tmp, &final_path)
            .map_err(|e| AuthorityError::Io(format!("cannot publish revoke marker: {e}")))?;
        Ok(final_path)
    }

    /// A trusted CLI revoke.  If no owner is live, it may take the short lease
    /// and apply the policy directly.  If the lease is held, it records intent
    /// and reports that confirmation must come from the live owner.
    pub fn revoke_cli(
        home: &Path,
        work_id: &str,
        reason: &str,
        requester: &str,
    ) -> Result<RevokeCliOutcome> {
        let marker = Self::write_revoke_marker(home, work_id, reason, requester)?;
        match OwnerLease::acquire(home) {
            Ok(lease) => {
                let mut store = Store::open_owner(home)?;
                let report = store.revoke(work_id, reason, requester)?;
                let _ = std::fs::remove_file(&marker);
                drop(lease);
                Ok(RevokeCliOutcome {
                    confirmed: true,
                    changed: report.changed,
                    revoked_at_ms: Some(report.revoked_at_ms),
                    marker: None,
                    note: "applied directly because no live owner held the lease".into(),
                })
            }
            Err(ProcessError::Lease(_)) => Ok(RevokeCliOutcome {
                confirmed: false,
                changed: false,
                revoked_at_ms: None,
                marker: Some(marker),
                note: "revoke intent recorded; the live owner checks it before each new effect"
                    .into(),
            }),
            Err(e) => Err(e.into()),
        }
    }

    pub fn require_allowed_task(grant: &Grant, offered: &str) -> bool {
        offered == grant.allowed_task && BoundTask { task: offered.into() }.hash() == grant.allowed_task_hash
    }
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct RevokeCliOutcome {
    pub confirmed: bool,
    pub changed: bool,
    pub revoked_at_ms: Option<i64>,
    pub marker: Option<PathBuf>,
    pub note: String,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct StatusView {
    pub home: String,
    pub works: Vec<Work>,
    pub current_revision: Option<Revision>,
    pub current_grant: Option<Grant>,
}

pub fn read_status(home: &Path) -> Result<StatusView> {
    let store = Store::open_observer(home)?;
    let works = store.list_works(100)?;
    let (revision, grant) = if let Some(work) = works.first() {
        let revision = store.load_current_revision(&work.id)?;
        let grant = match &revision {
            Some(rev) => store.load_grant_for_revision(&work.id, rev.revision)?,
            None => None,
        };
        (revision, grant)
    } else {
        (None, None)
    };
    Ok(StatusView {
        home: home.display().to_string(),
        works,
        current_revision: revision,
        current_grant: grant,
    })
}
