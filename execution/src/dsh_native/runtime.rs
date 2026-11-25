//! Owner-side wrapper that binds one launched native main to exact session
//! custody and computes the terminal outcome.

use super::config::SessionSelection;
use super::error::{DshNativeError, Result};
use super::event::{
    CancelDecision, CancelState, ExitObservation, LiveSession, TurnOutcome,
};
use super::plan::LaunchPlan;
use super::session::{CustodyClaim, CustodyLease, NativeBinding, NativeSessionKey, SessionCustody};
use std::sync::{Arc, Mutex};

pub struct NativeMain {
    plan: LaunchPlan,
    live: LiveSession,
    custody: Arc<Mutex<SessionCustody>>,
    lease: Option<CustodyLease>,
    binding: Option<NativeBinding>,
    exit: Option<ExitObservation>,
    outcome: Option<TurnOutcome>,
}

impl NativeMain {
    pub(crate) fn new(plan: LaunchPlan, custody: Arc<Mutex<SessionCustody>>) -> Result<Self> {
        let assigned = plan.expected_session_id.clone();
        let live = LiveSession::new(
            plan.command.cwd.clone(),
            plan.session_key.profile.clone(),
            assigned,
        );
        let mut main = Self {
            plan,
            live,
            custody,
            lease: None,
            binding: None,
            exit: None,
            outcome: None,
        };
        if matches!(main.plan.selection, SessionSelection::Resume { .. }) {
            let key = main.plan.session_key.clone();
            let claim = main.plan.claim.clone();
            main.claim(key, claim)?;
        }
        Ok(main)
    }

    fn claim(&mut self, key: NativeSessionKey, claim: CustodyClaim) -> Result<()> {
        let lease = self
            .custody
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .claim(key.clone(), claim.clone())?;
        self.binding = Some(NativeBinding::from_claim(key, &claim));
        self.lease = Some(lease);
        Ok(())
    }

    /// Parse and apply one stdout line. The opening `session` event is claimed
    /// before any later input can be admitted.
    pub fn observe_line(&mut self, line: &str) -> Result<super::event::LiveEvent> {
        let event = super::event::parse_live_line(line)?;
        let event = self.live.observe_event(event)?;
        if self.lease.is_none() {
            if let Some(session_id) = self.live.session_id() {
                let key = NativeSessionKey::new(
                    session_id,
                    &self.plan.command.cwd,
                    &self.plan.session_key.profile,
                )?;
                self.claim(key, self.plan.claim.clone())?;
            }
        }
        Ok(event)
    }

    pub fn observe_eof(&mut self) {
        self.live.observe_eof();
    }

    pub fn request_cancel(&mut self) -> CancelDecision {
        self.live.request_cancel()
    }

    pub fn finish(&mut self, exit: ExitObservation) -> TurnOutcome {
        if let Some(outcome) = &self.outcome {
            return outcome.clone();
        }
        self.exit = Some(exit);
        self.live.observe_eof();
        self.live.observe_exit(exit);
        let outcome = self.live.outcome(exit);
        self.outcome = Some(outcome.clone());
        outcome
    }

    /// Must be checked immediately before writing native input or admitting a
    /// dependent effect. A stale renderer/terminal binding is refused.
    pub fn authorize_input(&self) -> Result<()> {
        let Some(binding) = &self.binding else {
            return Err(DshNativeError::UnboundSession);
        };
        let custody = self.custody.lock().unwrap_or_else(|error| error.into_inner());
        if custody.authorize(binding) {
            Ok(())
        } else {
            Err(DshNativeError::CustodyRefused {
                session_id: binding.key.session_id.clone(),
                owner: custody
                    .owner(&binding.key)
                    .unwrap_or_else(|| binding.describe()),
            })
        }
    }

    pub fn binding(&self) -> Option<&NativeBinding> {
        self.binding.as_ref()
    }

    pub fn lease(&self) -> Option<&CustodyLease> {
        self.lease.as_ref()
    }

    pub fn live(&self) -> &LiveSession {
        &self.live
    }

    pub fn plan(&self) -> &LaunchPlan {
        &self.plan
    }

    pub fn outcome(&self) -> Option<&TurnOutcome> {
        self.outcome.as_ref()
    }

    pub fn exit(&self) -> Option<ExitObservation> {
        self.exit
    }

    pub fn cancel_state(&self) -> &CancelState {
        self.live.cancel_state()
    }
}

impl Drop for NativeMain {
    fn drop(&mut self) {
        if let Some(lease) = self.lease.take() {
            self.custody
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .release(&lease);
        }
    }
}
