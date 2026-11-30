//! Honest route and return admission for one delegated attempt.
//!
//! The table is capability status, not a claim that every provider was
//! native-proven. Unsupported pairs refuse before a grant or a process.
//! Viewer selection is not an address.

use crate::model::{DeliveryDecision, DeliverySnapshot};
use crate::scheduler;

pub const MODE_PRIVATE: &str = "codex-dsh-private-v1";
pub const MODE_ADDRESSED: &str = "addressed-return-v1";
pub const MODE_CHAT: &str = "chat";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderRoute {
    pub primary: &'static str,
    pub worker: &'static str,
    pub status: &'static str,
    pub native_return: &'static str,
    pub detail: &'static str,
}

pub static PROVIDER_ROUTES: &[ProviderRoute] = &[
    ProviderRoute {
        primary: "codex",
        worker: "dsh",
        status: "supported",
        native_return: "existing_thread_turn_start",
        detail: "selected Codex thread issues the assignment to dsh. The result returns once to the authorized receiver of that logical session",
    },
    ProviderRoute {
        primary: "grok",
        worker: "dsh",
        status: "unsupported",
        native_return: "none",
        detail: "Grok has no proven same-logical-primary return; refused before a grant or a process",
    },
    ProviderRoute {
        primary: "dsh",
        worker: "dsh",
        status: "unsupported",
        native_return: "none",
        detail: "a new addressed assignment requires a selected Codex issuer. A switched dsh may receive an existing result",
    },
    ProviderRoute {
        primary: "codex",
        worker: "dsh",
        status: "legacy_private",
        native_return: "private_owner_thread",
        detail: "explicit codex-dsh-private-v1 with no selected ordinary session; fresh private Codex thread and fractal_result on that thread",
    },
];

#[derive(Clone, Debug)]
pub struct RouteQuery {
    pub requested_mode: String,
    pub primary_provider: String,
    pub worker: String,
    pub logical_session_id: String,
    pub session_mode: String,
    pub native_thread_id: String,
    pub session_trust: bool,
    pub explicit_authorization: bool,
    pub fake_authority: bool,
    pub primary_in_flight: bool,
    pub recovery_state: String,
    pub binding_attached: bool,
    pub zones: Vec<String>,
    pub goal: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddressedRoute {
    pub logical_session_id: String,
    pub provider: String,
    pub worker: String,
    pub native_thread_id: String,
    pub explicit_worker: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RouteKind {
    LegacyPrivate,
    Addressed(AddressedRoute),
    Refused { code: String, message: String },
}

pub fn assess(q: &RouteQuery) -> RouteKind {
    if q.fake_authority {
        return refused(
            "fake_authority",
            "user_authority, authority text, grant id, or trust in the payload does not mint a grant",
        );
    }
    if q.goal.trim().is_empty() {
        return refused("invalid_argument", "work goal is empty");
    }
    if q.zones.len() > 8 || q.zones.iter().any(|z| z.trim().is_empty() || z.len() > 200) {
        return refused("invalid_argument", "zones must be at most 8 non-empty names of at most 200 bytes");
    }
    let mode = q.requested_mode.as_str();
    let selected = !q.logical_session_id.is_empty();
    if mode == MODE_PRIVATE && selected {
        return refused(
            "fresh_thread_refused",
            "private mode opens a new Codex thread and cannot adopt the selected ordinary conversation",
        );
    }
    if !q.worker.is_empty() && q.worker != "dsh" {
        return refused(
            "worker_unsupported",
            &format!("{} is not a supported worker; only official dsh is implemented; no grant and no process", q.worker),
        );
    }
    if !selected && q.primary_provider != "codex" {
        return refused("unsupported_primary", "the legacy private route requires Codex; the requested provider is not replaced");
    }
    if mode == MODE_PRIVATE || (mode.is_empty() && !selected) {
        return RouteKind::LegacyPrivate;
    }
    if !mode.is_empty() && mode != MODE_ADDRESSED {
        return refused("unsupported_mode", "unknown work mode; no primary switch and no policy downgrade");
    }
    if !selected {
        return refused("missing_primary", "addressed return requires the selected logical session");
    }
    match q.primary_provider.as_str() {
        "grok" => {
            return refused(
                "grok_primary_return_unsupported",
                "Grok cannot be the return primary of this gate; no grant and no process",
            );
        }
        "dsh" => {
            return refused(
                "dsh_primary_return_unsupported",
                "a new addressed assignment requires a selected Codex issuer. No grant was issued or process started",
            );
        }
        "codex" => {}
        _ => {
            return refused(
                "unknown_primary",
                "the selected provider has no return route; no grant and no process",
            );
        }
    }
    if q.session_mode != MODE_CHAT {
        return refused("unsupported", "the selected session is not an ordinary chat; no nested coordinated primary");
    }
    if !q.session_trust && !q.explicit_authorization {
        return refused(
            "explicit_authorization_required",
            "session trust is off; this delegation needs authorize=true on the trusted command. A new session does not inherit trust",
        );
    }
    if q.recovery_state == "unknown" {
        return refused(
            "primary_recovery_unknown",
            "the selected primary recovery is unknown; inspect it before a worker. No grant and no process",
        );
    }
    if q.recovery_state == "interrupted" {
        return refused(
            "primary_interrupted",
            "the selected primary was interrupted; continue or inspect it before a worker. No grant and no process",
        );
    }
    if q.primary_in_flight || q.recovery_state == "running" {
        return refused(
            "primary_busy",
            "the selected primary turn is in flight; delegation was not started and does not preempt it",
        );
    }
    if q.native_thread_id.trim().is_empty() {
        return refused(
            "continuation_requires_existing_codex_thread",
            "safe return needs the Codex thread this session already has; a fresh thread is not opened",
        );
    }
    if !q.binding_attached {
        return refused(
            "primary_not_attached",
            "the selected Codex thread is not attached to this host; no worker is started and no fresh thread is opened",
        );
    }
    RouteKind::Addressed(AddressedRoute {
        logical_session_id: q.logical_session_id.clone(),
        provider: "codex".into(),
        worker: "dsh".into(),
        native_thread_id: q.native_thread_id.clone(),
        explicit_worker: q.worker == "dsh",
    })
}

fn refused(code: &str, message: &str) -> RouteKind {
    RouteKind::Refused { code: code.into(), message: message.into() }
}

#[derive(Clone, Debug)]
pub struct ReturnQuery {
    pub notification_state: String,
    pub target_session: String,
    pub target_thread: String,
    pub live_session: String,
    pub live_thread: String,
    pub viewer_session: String,
    pub binding_attached: bool,
    pub primary_idle: bool,
    pub pending_permission: bool,
    pub work_revoked: bool,
    pub revision_open: bool,
    pub notification_revision: u64,
    pub current_revision: u64,
    pub continuation_right: bool,
    pub host_authority: bool,
    /// Empty unless the host has already confirmed this exact free dsh thread
    /// for the same logical parent. Any other live thread stays blocked.
    pub authorized_replacement_thread: String,
    /// Provider of the live binding. `dsh` is never the frozen Codex origin,
    /// even when the native id string is the same.
    pub live_provider: String,
    /// The selected dsh has no native id yet. The pending result is its first
    /// input, bound to the logical work rather than to a thread that does not
    /// exist. A non-empty live thread never uses this admission.
    pub prepared_first_input: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReturnAction {
    Deliver,
    Defer,
    Block,
    NoRetry,
}

/// Admit one return effect. `viewer_session` is ignored once `live_session`
/// is the frozen target. A mismatched thread never starts a replacement.
/// `authorized_replacement_thread` admits only that already confirmed dsh
/// binding; every other live thread is still blocked.
pub fn admit_return(q: &ReturnQuery) -> (ReturnAction, String) {
    if !q.host_authority {
        return (ReturnAction::Block, "caller text or a client authority flag cannot mint a return effect".into());
    }
    if q.live_session.is_empty() || q.live_session != q.target_session {
        return (
            ReturnAction::Block,
            format!(
                "return addressee is {}; this call named {}; viewer {} is not consulted",
                q.target_session, q.live_session, q.viewer_session
            ),
        );
    }
    if q.notification_state == "sending" || q.notification_state == "unknown" {
        return (ReturnAction::NoRetry, "possibly-sent or unknown return is not retried".into());
    }
    let replacement = q.authorized_replacement_thread.trim();
    let live_provider = q.live_provider.trim();
    let same_origin = !q.target_thread.is_empty()
        && q.live_thread == q.target_thread
        && replacement.is_empty()
        && live_provider != "dsh";
    let confirmed_replacement = !q.target_thread.is_empty()
        && !replacement.is_empty()
        && replacement != q.target_thread
        && q.live_thread == replacement
        && (live_provider.is_empty() || live_provider == "dsh");
    // First input of a selected dsh whose own id has not been reported.
    // An empty thread is not permission to open some other thread.
    let prepared_first = q.prepared_first_input
        && live_provider == "dsh"
        && q.live_thread.is_empty()
        && replacement.is_empty()
        && !q.target_thread.is_empty();
    if !same_origin && !confirmed_replacement && !prepared_first {
        return (
            ReturnAction::Block,
            "native thread does not match the frozen primary; a fresh thread is not started".into(),
        );
    }
    if !q.binding_attached {
        return (
            ReturnAction::Defer,
            "primary binding is not attached; the pending return stays with the logical session".into(),
        );
    }
    let snapshot = DeliverySnapshot {
        notification_state: q.notification_state.clone(),
        notification_revision: q.notification_revision,
        current_revision: q.current_revision,
        work_revoked: q.work_revoked,
        revision_open: q.revision_open,
        continuation_right: q.continuation_right,
        primary_idle: q.primary_idle,
        primary_busy_reason: if q.primary_idle { None } else { Some("primary turn in flight".into()) },
        pending_permission: q.pending_permission,
    };
    match scheduler::decide(&snapshot) {
        DeliveryDecision::Eligible => (ReturnAction::Deliver, "eligible".into()),
        DeliveryDecision::Deferred(message) => (ReturnAction::Defer, message),
        DeliveryDecision::Blocked(message) => (ReturnAction::Block, message),
        DeliveryDecision::NoRetry(message) => (ReturnAction::NoRetry, message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready() -> RouteQuery {
        RouteQuery {
            requested_mode: String::new(),
            primary_provider: "codex".into(),
            worker: String::new(),
            logical_session_id: "session-a".into(),
            session_mode: MODE_CHAT.into(),
            native_thread_id: "thread-a".into(),
            session_trust: true,
            explicit_authorization: false,
            fake_authority: false,
            primary_in_flight: false,
            recovery_state: "idle".into(),
            binding_attached: true,
            zones: vec!["zone-a".into()],
            goal: "bounded goal".into(),
        }
    }

    fn eligible() -> ReturnQuery {
        ReturnQuery {
            notification_state: "pending".into(),
            target_session: "session-a".into(),
            target_thread: "thread-a".into(),
            live_session: "session-a".into(),
            live_thread: "thread-a".into(),
            viewer_session: "session-other".into(),
            binding_attached: true,
            primary_idle: true,
            pending_permission: false,
            work_revoked: false,
            revision_open: true,
            notification_revision: 1,
            current_revision: 1,
            continuation_right: true,
            host_authority: true,
            authorized_replacement_thread: String::new(),
            live_provider: "codex".into(),
            prepared_first_input: false,
        }
    }

    #[test]
    fn selected_codex_with_trust_addresses_dsh_and_the_same_thread() {
        match assess(&ready()) {
            RouteKind::Addressed(route) => {
                assert_eq!(route.provider, "codex");
                assert_eq!(route.worker, "dsh");
                assert_eq!(route.logical_session_id, "session-a");
                assert_eq!(route.native_thread_id, "thread-a");
                assert!(!route.explicit_worker);
            }
            other => panic!("expected addressed route, got {other:?}"),
        }
    }

    #[test]
    fn explicit_dsh_choice_is_recorded_as_the_caller_choice() {
        let mut q = ready();
        q.worker = "dsh".into();
        match assess(&q) {
            RouteKind::Addressed(route) => assert!(route.explicit_worker),
            other => panic!("expected addressed route, got {other:?}"),
        }
    }

    #[test]
    fn legacy_does_not_silently_replace_an_explicit_provider_choice() {
        let mut query = ready();
        query.logical_session_id.clear();
        query.worker = "grok".into();
        assert!(matches!(assess(&query), RouteKind::Refused { code, .. } if code == "worker_unsupported"));
        query.worker.clear();
        query.requested_mode = MODE_PRIVATE.into();
        query.primary_provider = "grok".into();
        assert!(matches!(assess(&query), RouteKind::Refused { code, .. } if code == "unsupported_primary"));
    }

    #[test]
    fn trust_off_needs_explicit_authorization_and_a_new_session_has_none() {
        let mut q = ready();
        q.session_trust = false;
        assert!(matches!(assess(&q), RouteKind::Refused { code, .. } if code == "explicit_authorization_required"));
        q.explicit_authorization = true;
        assert!(matches!(assess(&q), RouteKind::Addressed(_)));
    }

    #[test]
    fn grok_and_dsh_primaries_and_other_workers_refuse_before_success() {
        let mut grok = ready();
        grok.primary_provider = "grok".into();
        assert!(matches!(assess(&grok), RouteKind::Refused { code, .. } if code == "grok_primary_return_unsupported"));
        let mut dsh = ready();
        dsh.primary_provider = "dsh".into();
        assert!(matches!(assess(&dsh), RouteKind::Refused { code, .. } if code == "dsh_primary_return_unsupported"));
        let mut worker = ready();
        worker.worker = "grok".into();
        assert!(matches!(assess(&worker), RouteKind::Refused { code, .. } if code == "worker_unsupported"));
        assert_eq!(PROVIDER_ROUTES.iter().filter(|r| r.status == "unsupported").count(), 2);
        assert!(PROVIDER_ROUTES.iter().any(|r| r.primary == "codex" && r.status == "supported"));
    }

    #[test]
    fn private_mode_cannot_adopt_a_selected_conversation() {
        let mut q = ready();
        q.requested_mode = MODE_PRIVATE.into();
        assert!(matches!(assess(&q), RouteKind::Refused { code, .. } if code == "fresh_thread_refused"));
        q.logical_session_id.clear();
        assert!(matches!(assess(&q), RouteKind::LegacyPrivate));
        let mut bare = ready();
        bare.logical_session_id.clear();
        bare.requested_mode.clear();
        assert!(matches!(assess(&bare), RouteKind::LegacyPrivate));
    }

    #[test]
    fn busy_unknown_interrupted_detached_and_missing_thread_refuse_before_launch() {
        let mut busy = ready();
        busy.primary_in_flight = true;
        assert!(matches!(assess(&busy), RouteKind::Refused { code, .. } if code == "primary_busy"));
        let mut unknown = ready();
        unknown.recovery_state = "unknown".into();
        assert!(matches!(assess(&unknown), RouteKind::Refused { code, .. } if code == "primary_recovery_unknown"));
        let mut interrupted = ready();
        interrupted.recovery_state = "interrupted".into();
        assert!(matches!(assess(&interrupted), RouteKind::Refused { code, .. } if code == "primary_interrupted"));
        let mut detached = ready();
        detached.binding_attached = false;
        assert!(matches!(assess(&detached), RouteKind::Refused { code, .. } if code == "primary_not_attached"));
        let mut missing = ready();
        missing.native_thread_id.clear();
        assert!(matches!(assess(&missing), RouteKind::Refused { code, .. } if code == "continuation_requires_existing_codex_thread"));
    }

    #[test]
    fn fake_authority_and_coordinated_session_do_not_route() {
        let mut fake = ready();
        fake.fake_authority = true;
        assert!(matches!(assess(&fake), RouteKind::Refused { code, .. } if code == "fake_authority"));
        let mut nested = ready();
        nested.session_mode = MODE_PRIVATE.into();
        assert!(matches!(assess(&nested), RouteKind::Refused { code, .. } if code == "unsupported"));
    }

    #[test]
    fn return_uses_the_frozen_session_not_the_viewer() {
        let (action, _) = admit_return(&eligible());
        assert_eq!(action, ReturnAction::Deliver);
        let mut wrong = eligible();
        wrong.live_session = wrong.viewer_session.clone();
        assert_eq!(admit_return(&wrong).0, ReturnAction::Block);
    }

    #[test]
    fn busy_permission_detach_revoke_stale_and_duplicate_create_no_second_effect() {
        let mut busy = eligible();
        busy.primary_idle = false;
        assert_eq!(admit_return(&busy).0, ReturnAction::Defer);
        let mut permission = eligible();
        permission.pending_permission = true;
        assert_eq!(admit_return(&permission).0, ReturnAction::Defer);
        let mut detached = eligible();
        detached.binding_attached = false;
        assert_eq!(admit_return(&detached).0, ReturnAction::Defer);
        let mut revoked = eligible();
        revoked.work_revoked = true;
        assert_eq!(admit_return(&revoked).0, ReturnAction::Block);
        let mut stale = eligible();
        stale.current_revision = 2;
        assert_eq!(admit_return(&stale).0, ReturnAction::Block);
        let mut sending = eligible();
        sending.notification_state = "sending".into();
        assert_eq!(admit_return(&sending).0, ReturnAction::NoRetry);
        let mut unknown = eligible();
        unknown.notification_state = "unknown".into();
        assert_eq!(admit_return(&unknown).0, ReturnAction::NoRetry);
        let mut moved = eligible();
        moved.live_thread = "thread-b".into();
        assert_eq!(admit_return(&moved).0, ReturnAction::Block);
        let mut replaced = eligible();
        replaced.live_thread = "thread-dsh".into();
        replaced.authorized_replacement_thread = "thread-dsh".into();
        replaced.live_provider = "dsh".into();
        assert_eq!(admit_return(&replaced).0, ReturnAction::Deliver);
        let mut coincident = eligible();
        coincident.live_provider = "dsh".into();
        coincident.authorized_replacement_thread = "thread-a".into();
        assert_eq!(admit_return(&coincident).0, ReturnAction::Block);
        let mut unexpected = replaced.clone();
        unexpected.live_thread = "thread-other".into();
        assert_eq!(admit_return(&unexpected).0, ReturnAction::Block);
        unexpected.authorized_replacement_thread = "thread-other".into();
        unexpected.live_thread = "thread-extra".into();
        assert_eq!(admit_return(&unexpected).0, ReturnAction::Block);
        let mut forged = eligible();
        forged.host_authority = false;
        assert_eq!(admit_return(&forged).0, ReturnAction::Block);
        let mut first = eligible();
        first.live_thread.clear();
        first.live_provider = "dsh".into();
        first.prepared_first_input = true;
        assert_eq!(admit_return(&first).0, ReturnAction::Deliver);
        first.live_thread = "thread-a".into();
        assert_eq!(admit_return(&first).0, ReturnAction::Block);
        first.live_thread.clear();
        first.live_provider = "codex".into();
        assert_eq!(admit_return(&first).0, ReturnAction::Block);
    }
}
