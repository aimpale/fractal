//! Session- and instance-keyed native custody.
//!
//! One project or cwd is not one native session. A claim identifies the exact
//! persisted session, launch directory, profile, owner epoch, terminal token
//! and (optionally) renderer token. A second thread/custody cannot adopt the
//! same live binding; a renderer reattach under the same session/terminal may
//! update only the renderer token.

use super::error::{DshNativeError, Result};
use super::util::{same_path, safe_profile_name, safe_session_id};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct NativeSessionKey {
    pub session_id: String,
    pub cwd: PathBuf,
    pub profile: String,
}

impl NativeSessionKey {
    pub fn new(session_id: impl Into<String>, cwd: impl Into<PathBuf>, profile: impl Into<String>) -> Result<Self> {
        let session_id = session_id.into();
        let profile = profile.into();
        let cwd = cwd.into();
        if !safe_session_id(&session_id) {
            return Err(DshNativeError::InvalidSessionId { session_id });
        }
        if !safe_profile_name(&profile) {
            return Err(DshNativeError::InvalidConfig {
                field: "profile".into(),
                reason: "must be a safe profile directory name".into(),
            });
        }
        if !cwd.is_absolute() {
            return Err(DshNativeError::InvalidConfig {
                field: "session.cwd".into(),
                reason: "must be an absolute directory".into(),
            });
        }
        Ok(Self {
            session_id,
            cwd,
            profile,
        })
    }

    pub fn same_binding(&self, other: &Self) -> bool {
        self.session_id == other.session_id
            && self.profile == other.profile
            && same_path(&self.cwd, &other.cwd)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustodyClaim {
    pub owner_epoch: u64,
    pub terminal_token: String,
    pub renderer_token: Option<String>,
    pub instance_id: String,
}

impl CustodyClaim {
    pub fn new(owner_epoch: u64, terminal_token: impl Into<String>) -> Self {
        Self {
            owner_epoch,
            terminal_token: terminal_token.into(),
            renderer_token: None,
            instance_id: Uuid::new_v4().to_string(),
        }
    }

    pub fn with_renderer(mut self, renderer_token: impl Into<String>) -> Self {
        self.renderer_token = Some(renderer_token.into());
        self
    }

    pub fn with_instance_id(mut self, instance_id: impl Into<String>) -> Self {
        self.instance_id = instance_id.into();
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeBinding {
    pub key: NativeSessionKey,
    pub owner_epoch: u64,
    pub terminal_token: String,
    pub renderer_token: Option<String>,
    pub instance_id: String,
}

impl NativeBinding {
    pub fn from_claim(key: NativeSessionKey, claim: &CustodyClaim) -> Self {
        Self {
            key,
            owner_epoch: claim.owner_epoch,
            terminal_token: claim.terminal_token.clone(),
            renderer_token: claim.renderer_token.clone(),
            instance_id: claim.instance_id.clone(),
        }
    }

    pub fn describe(&self) -> String {
        format!(
            "session={} terminal={} owner_epoch={} instance={}",
            self.key.session_id, self.terminal_token, self.owner_epoch, self.instance_id
        )
    }
}

#[derive(Clone, Debug)]
struct CustodyRecord {
    owner_epoch: u64,
    terminal_token: String,
    renderer_token: Option<String>,
    instance_id: String,
}

impl CustodyRecord {
    fn from_claim(claim: &CustodyClaim) -> Self {
        Self {
            owner_epoch: claim.owner_epoch,
            terminal_token: claim.terminal_token.clone(),
            renderer_token: claim.renderer_token.clone(),
            instance_id: claim.instance_id.clone(),
        }
    }

    fn same_session_terminal(&self, claim: &CustodyClaim) -> bool {
        self.owner_epoch == claim.owner_epoch
            && self.terminal_token == claim.terminal_token
            && self.instance_id == claim.instance_id
    }

    fn exact(&self, claim: &CustodyClaim) -> bool {
        self.same_session_terminal(claim) && self.renderer_token == claim.renderer_token
    }

    fn describe(&self) -> String {
        format!(
            "terminal={} owner_epoch={} instance={}",
            self.terminal_token, self.owner_epoch, self.instance_id
        )
    }
}

#[derive(Clone, Debug)]
pub struct CustodyLease {
    pub key: NativeSessionKey,
    pub claim: CustodyClaim,
}

#[derive(Clone, Debug, Default)]
pub struct SessionCustody {
    claims: BTreeMap<NativeSessionKey, CustodyRecord>,
}

impl SessionCustody {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn claim(&mut self, key: NativeSessionKey, claim: CustodyClaim) -> Result<CustodyLease> {
        if claim.terminal_token.trim().is_empty() || claim.terminal_token.len() > 128 {
            return Err(DshNativeError::InvalidConfig {
                field: "custody.terminal_token".into(),
                reason: "must be a non-empty bounded token".into(),
            });
        }
        if claim.instance_id.trim().is_empty() || claim.instance_id.len() > 128 {
            return Err(DshNativeError::InvalidConfig {
                field: "custody.instance_id".into(),
                reason: "must be a non-empty bounded id".into(),
            });
        }
        if let Some(renderer) = &claim.renderer_token {
            if renderer.len() > 128 {
                return Err(DshNativeError::InvalidConfig {
                    field: "custody.renderer_token".into(),
                    reason: "must be bounded".into(),
                });
            }
        }
        // Resolve a case/spelling variant of the same cwd to the existing key,
        // so a second writer cannot bypass custody with a different path case.
        let existing_key = self
            .claims
            .keys()
            .find(|existing| existing.same_binding(&key))
            .cloned();
        let key = existing_key.unwrap_or(key);
        if let Some(record) = self.claims.get_mut(&key) {
            if record.exact(&claim) {
                return Ok(CustodyLease { key, claim });
            }
            if record.same_session_terminal(&claim) {
                // The same session/terminal owner reattached a renderer. Update
                // only the renderer token; the session owner is unchanged.
                record.renderer_token = claim.renderer_token.clone();
                return Ok(CustodyLease { key, claim });
            }
            return Err(DshNativeError::CustodyRefused {
                session_id: key.session_id,
                owner: record.describe(),
            });
        }
        self.claims.insert(key.clone(), CustodyRecord::from_claim(&claim));
        Ok(CustodyLease { key, claim })
    }

    pub fn release(&mut self, lease: &CustodyLease) {
        let Some(record) = self.claims.get(&lease.key) else {
            return;
        };
        // Only the exact current binding may release. A stale lease from before
        // a renderer reattach must not evict the new owner.
        if record.exact(&lease.claim) {
            self.claims.remove(&lease.key);
        }
    }

    pub fn authorize(&self, binding: &NativeBinding) -> bool {
        self.claims
            .get(&binding.key)
            .map(|record| {
                record.owner_epoch == binding.owner_epoch
                    && record.terminal_token == binding.terminal_token
                    && record.renderer_token == binding.renderer_token
                    && record.instance_id == binding.instance_id
            })
            .unwrap_or(false)
    }

    pub fn owner(&self, key: &NativeSessionKey) -> Option<String> {
        self.claims.get(key).map(CustodyRecord::describe)
    }

    pub fn len(&self) -> usize {
        self.claims.len()
    }

    pub fn is_empty(&self) -> bool {
        self.claims.is_empty()
    }
}
