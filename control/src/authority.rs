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
use std::sync::Arc;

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
    lease: Arc<OwnerLease>,
    epoch: i64,
    revoke_reports: Vec<String>,
}

impl Owner {
    pub fn open(home: &Path) -> Result<Self> {
        Store::preflight(home)?;
        std::fs::create_dir_all(home)
            .map_err(|e| AuthorityError::Io(format!("cannot create control home: {e}")))?;
        let lease = Arc::new(OwnerLease::acquire(home)?);
        let mut store = Store::open_owner(home, lease.clone())?;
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
            + recovery.unknown_deliveries
            > 0
        {
            owner.revoke_reports.push(format!(
                "previous-owner recovery: {} unknown attempts, {} unknown notifications, {} unknown assignments, {} stale connections, {} unknown addressed deliveries",
                recovery.unknown_attempts,
                recovery.unknown_notifications,
                recovery.unknown_assignments,
                recovery.stale_connections,
                recovery.unknown_deliveries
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
        crate::scope::separate_home(&self.home, &req.cwd).map_err(AuthorityError::Io)?;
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
                "logical_session_id": req.logical_session_id,
                "native_thread_id": req.native_thread_id,
                "producer": req.producer,
                "zones": req.zones,
                "session_trust": req.session_trust,
                "explicit_authorization": req.explicit_authorization,
            }),
        ))?;
        Ok(view)
    }

    pub fn add_revision(&mut self, work_id: &str, req: &StartRequest) -> Result<StartView> {
        crate::scope::separate_home(&self.home, &req.cwd).map_err(AuthorityError::Io)?;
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
        use std::io::Read;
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
                Err(_) => return Err(AuthorityError::Io("revoke_entry_unavailable".into())),
            };
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let mut raw = String::new();
            std::fs::File::open(&path).map_err(|_| AuthorityError::Io("revoke_marker_unavailable".into()))?
                .take(8193).read_to_string(&mut raw).map_err(|_| AuthorityError::Io("revoke_marker_unreadable".into()))?;
            if raw.len() > 8192 { return Err(AuthorityError::Io("revoke_marker_too_large".into())); }
            let value: serde_json::Value = match serde_json::from_str(&raw) {
                Ok(value) => value,
                Err(_) => {
                    return Err(AuthorityError::Io("revoke_marker_invalid".into()));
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
                return Err(AuthorityError::Io("revoke_marker_without_target".into()));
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
                    return Err(e.into());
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
        use std::io::Write;
        if work_id.len() > 128 || reason.len() > 1024 || requester.len() > 256 {
            return Err(AuthorityError::Io("revoke_request_too_large".into()));
        }
        let dir = home.join("revoke");
        std::fs::create_dir_all(&dir)
            .map_err(|e| AuthorityError::Io(format!("cannot create revoke dir: {e}")))?;
        let name = format!("{}.json", new_id("rq"));
        let tmp = dir.join(format!(".{name}.tmp"));
        let final_path = dir.join(&name);
        let payload = json!({
            "work_id": work_id,
            "reason": reason,
            "requester": requester,
            "requested_at_ms": now_ms(),
        });
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)
            .map_err(|_| AuthorityError::Io("revoke_request_create_failed".into()))?;
        file.write_all(&serde_json::to_vec(&payload).map_err(|_| AuthorityError::Io("revoke_request_encode_failed".into()))?)
            .and_then(|_| file.sync_all()).map_err(|_| AuthorityError::Io("revoke_request_write_failed".into()))?;
        drop(file);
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
                let lease = Arc::new(lease);
                let mut store = Store::open_owner(home, lease.clone())?;
                let epoch = store.begin_owner_epoch(std::process::id())?;
                store.recover_after_crash(epoch)?;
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
