//! Repeated-error hint observation.
//!
//! The current `ToolObservation` carries command, error signature and
//! source event id. Cwd, source revision and withdrawal are required to
//! decide a hint and are not implied by delivery or application.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Episode {
    pub event_id: String,
    pub command: String,
    pub cwd: String,
    pub cause: String,
    pub source_revision: String,
    pub withdrawn: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hint {
    pub event_id: String,
    pub source_revision: String,
    pub command: String,
    pub cwd: String,
    pub cause: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HintLedger {
    pub source_revision: String,
    pub delivered: bool,
    pub applied: bool,
}

pub fn conditional_hint(registered: &Episode, candidate: &Episode) -> Option<Hint> {
    if registered.withdrawn || candidate.withdrawn { return None; }
    if registered.event_id.is_empty() || registered.source_revision.is_empty() { return None; }
    if registered.command != candidate.command || registered.cwd != candidate.cwd || registered.cause != candidate.cause {
        return None;
    }
    if registered.source_revision != candidate.source_revision { return None; }
    Some(Hint {
        event_id: registered.event_id.clone(),
        source_revision: registered.source_revision.clone(),
        command: registered.command.clone(),
        cwd: registered.cwd.clone(),
        cause: registered.cause.clone(),
    })
}

pub fn separate_ledger(hint: &Hint, delivered: bool, applied: bool) -> HintLedger {
    HintLedger { source_revision: hint.source_revision.clone(), delivered, applied }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn episode(cwd: &str, cause: &str, revision: &str, withdrawn: bool) -> Episode {
        Episode {
            event_id: "attempt-1/tool/call-1".into(),
            command: "cargo test --offline".into(),
            cwd: cwd.into(),
            cause: cause.into(),
            source_revision: revision.into(),
            withdrawn,
        }
    }

    #[test]
    fn same_command_cwd_and_cause_yields_one_provenance_hint() {
        let registered = episode("C:/synthetic/checkout-a", "type:missing-file", "rev-4", false);
        let hint = conditional_hint(&registered, &registered).unwrap();
        assert_eq!(hint.event_id, "attempt-1/tool/call-1");
        assert_eq!(hint.source_revision, "rev-4");
        assert_eq!(hint.cause, "type:missing-file");
        let ledger = separate_ledger(&hint, true, false);
        assert!(ledger.delivered);
        assert!(!ledger.applied);
        assert_eq!(ledger.source_revision, hint.source_revision);
    }

    #[test]
    fn other_cause_checkout_or_withdrawn_basis_is_not_an_active_hint() {
        let registered = episode("C:/synthetic/checkout-a", "type:missing-file", "rev-4", false);
        assert!(conditional_hint(&registered, &episode("C:/synthetic/checkout-a", "type:mismatch", "rev-4", false)).is_none());
        assert!(conditional_hint(&registered, &episode("C:/synthetic/checkout-b", "type:missing-file", "rev-4", false)).is_none());
        assert!(conditional_hint(&registered, &episode("C:/synthetic/checkout-a", "type:missing-file", "rev-5", false)).is_none());
        assert!(conditional_hint(&episode("C:/synthetic/checkout-a", "type:missing-file", "rev-4", true), &registered).is_none());
        let mut other_command = registered.clone();
        other_command.command = "cargo check".into();
        assert!(conditional_hint(&registered, &other_command).is_none());
    }
}
