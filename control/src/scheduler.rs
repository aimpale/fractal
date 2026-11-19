//! The event reflex decision.  This is deliberately tiny: one durable pending
//! notification becomes eligible only when authority is current and the primary
//! native thread is confirmed idle with no pending permission.  It never steers
//! a busy turn and never polls a model.

use crate::model::{
    DeliveryDecision, DeliverySnapshot, delivery_state, notification_state,
};

/// Per-recipient snapshot for an addressed result.  Viewer/title/cwd are not
/// fields: the frozen target and the live target must match exactly.
#[derive(Clone, Debug)]
pub struct AddressedSnapshot {
    pub delivery_state: String,
    pub recipient_id: String,
    pub target_connection: String,
    pub live_connection: String,
    pub target_thread: String,
    pub live_thread: String,
    pub binding_attached: bool,
    pub continuation_right: bool,
    pub work_revoked: bool,
    pub revision_open: bool,
    pub delivery_revision: u64,
    pub current_revision: u64,
    pub primary_idle: bool,
    pub primary_busy_reason: Option<String>,
    pub pending_permission: bool,
}

/// Decide one recipient's *model-effect* delivery only.  A blocked recipient
/// does not block another row, and the read/inbox API is deliberately separate
/// so missing continuation authority holds only the model turn.
pub fn decide_addressed(s: &AddressedSnapshot) -> DeliveryDecision {
    if s.delivery_state == delivery_state::SENDING
        || s.delivery_state == delivery_state::UNKNOWN
    {
        return DeliveryDecision::NoRetry(
            "possibly-sent or unknown addressed delivery is not retried".into(),
        );
    }
    if s.delivery_state != delivery_state::PENDING {
        return DeliveryDecision::NoRetry(format!(
            "addressed delivery state {} is not pending",
            s.delivery_state
        ));
    }
    if s.recipient_id.trim().is_empty() {
        return DeliveryDecision::Blocked("addressed delivery has no recipient identity".into());
    }
    if s.work_revoked {
        return DeliveryDecision::Blocked("work is revoked".into());
    }
    if !s.revision_open || s.delivery_revision != s.current_revision {
        return DeliveryDecision::Blocked(
            "addressed delivery revision is no longer current/open".into(),
        );
    }
    if s.target_connection.trim().is_empty()
        || s.target_thread.trim().is_empty()
        || s.live_connection != s.target_connection
        || s.live_thread != s.target_thread
    {
        return DeliveryDecision::Blocked(
            "live native connection/thread does not match the frozen recipient binding"
                .into(),
        );
    }
    if !s.continuation_right {
        return DeliveryDecision::Blocked(
            "recipient has no current continuation right; read/inbox remains available".into(),
        );
    }
    if s.pending_permission {
        return DeliveryDecision::Deferred(
            "recipient has a pending permission/user-input request; no second turn".into(),
        );
    }
    if !s.binding_attached {
        return DeliveryDecision::Deferred(
            "recipient binding is not attached; the delivery stays queued".into(),
        );
    }
    if !s.primary_idle {
        return DeliveryDecision::Deferred(format!(
            "recipient is not confirmed idle: {}",
            s.primary_busy_reason
                .clone()
                .unwrap_or_else(|| "active turn".into())
        ));
    }
    DeliveryDecision::Eligible
}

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

    fn addressed() -> AddressedSnapshot {
        AddressedSnapshot {
            delivery_state: delivery_state::PENDING.into(),
            recipient_id: "recipient-y".into(),
            target_connection: "session-y".into(),
            live_connection: "session-y".into(),
            target_thread: "thread-y".into(),
            live_thread: "thread-y".into(),
            binding_attached: true,
            continuation_right: true,
            work_revoked: false,
            revision_open: true,
            delivery_revision: 4,
            current_revision: 4,
            primary_idle: true,
            primary_busy_reason: None,
            pending_permission: false,
        }
    }

    #[test]
    fn one_busy_recipient_does_not_hold_an_independent_recipient() {
        let busy = AddressedSnapshot {
            primary_idle: false,
            primary_busy_reason: Some("turn still running".into()),
            ..addressed()
        };
        assert!(matches!(decide_addressed(&busy), DeliveryDecision::Deferred(_)));
        assert!(matches!(decide_addressed(&addressed()), DeliveryDecision::Eligible));
    }

    #[test]
    fn missing_continuation_and_revoked_or_stale_authority_hold_only_that_row() {
        let no_right = AddressedSnapshot {
            continuation_right: false,
            ..addressed()
        };
        assert!(matches!(decide_addressed(&no_right), DeliveryDecision::Blocked(_)));
        let revoked = AddressedSnapshot {
            work_revoked: true,
            ..addressed()
        };
        assert!(matches!(decide_addressed(&revoked), DeliveryDecision::Blocked(_)));
        let stale = AddressedSnapshot {
            current_revision: 5,
            ..addressed()
        };
        assert!(matches!(decide_addressed(&stale), DeliveryDecision::Blocked(_)));
    }

    #[test]
    fn wrong_native_binding_and_late_states_never_start_a_turn() {
        let moved = AddressedSnapshot {
            live_thread: "thread-other".into(),
            ..addressed()
        };
        assert!(matches!(decide_addressed(&moved), DeliveryDecision::Blocked(_)));
        let sending = AddressedSnapshot {
            delivery_state: delivery_state::SENDING.into(),
            ..addressed()
        };
        assert!(matches!(decide_addressed(&sending), DeliveryDecision::NoRetry(_)));
        let unknown = AddressedSnapshot {
            delivery_state: delivery_state::UNKNOWN.into(),
            ..addressed()
        };
        assert!(matches!(decide_addressed(&unknown), DeliveryDecision::NoRetry(_)));
    }
}
