//! The event reflex decision.  This is deliberately tiny: one durable pending
//! notification becomes eligible only when authority is current and the primary
//! native thread is confirmed idle with no pending permission.  It never steers
//! a busy turn and never polls a model.

use crate::model::{DeliveryDecision, DeliverySnapshot, notification_state};

pub fn decide(s: &DeliverySnapshot) -> DeliveryDecision {
    if s.notification_state == notification_state::SENDING {
        return DeliveryDecision::NoRetry(
            "possibly-sent marker exists; absence/idle is not proof it was not delivered".into(),
        );
    }
    if s.notification_state != notification_state::PENDING {
        return DeliveryDecision::NoRetry(format!(
            "notification state {} is not pending",
            s.notification_state
        ));
    }
    if s.work_revoked {
        return DeliveryDecision::Blocked("work is revoked".into());
    }
    if !s.revision_open || s.notification_revision != s.current_revision {
        return DeliveryDecision::Blocked("notification revision is no longer current/open".into());
    }
    if !s.continuation_right {
        return DeliveryDecision::Blocked("grant has no continuation right".into());
    }
    if s.pending_permission {
        return DeliveryDecision::Deferred(
            "primary has a pending permission/user-input request; no second turn or auto-approval"
                .into(),
        );
    }
    if !s.primary_idle {
        return DeliveryDecision::Deferred(format!(
            "primary is not confirmed idle: {}",
            s.primary_busy_reason
                .clone()
                .unwrap_or_else(|| "active turn".into())
        ));
    }
    DeliveryDecision::Eligible
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> DeliverySnapshot {
        DeliverySnapshot {
            notification_state: notification_state::PENDING.into(),
            notification_revision: 1,
            current_revision: 1,
            work_revoked: false,
            revision_open: true,
            continuation_right: true,
            primary_idle: true,
            primary_busy_reason: None,
            pending_permission: false,
        }
    }

    #[test]
    fn idle_current_pending_is_eligible() {
        assert!(matches!(decide(&base()), DeliveryDecision::Eligible));
    }

    #[test]
    fn busy_primary_defers_without_steering() {
        let mut s = base();
        s.primary_idle = false;
        s.primary_busy_reason = Some("active turn t1".into());
        assert!(matches!(decide(&s), DeliveryDecision::Deferred(_)));
        assert!(!matches!(decide(&s), DeliveryDecision::Eligible));
    }

    #[test]
    fn permission_defers() {
        let mut s = base();
        s.pending_permission = true;
        assert!(matches!(decide(&s), DeliveryDecision::Deferred(_)));
    }

    #[test]
    fn revoked_blocks() {
        let mut s = base();
        s.work_revoked = true;
        assert!(matches!(decide(&s), DeliveryDecision::Blocked(_)));
    }

    #[test]
    fn stale_revision_blocks() {
        let mut s = base();
        s.current_revision = 2;
        assert!(matches!(decide(&s), DeliveryDecision::Blocked(_)));
    }

    #[test]
    fn sending_never_retries() {
        let mut s = base();
        s.notification_state = notification_state::SENDING.into();
        s.primary_idle = false;
        assert!(matches!(decide(&s), DeliveryDecision::NoRetry(_)));
    }
}
