//! Replay the allowlisted producer fields from the owned native negative,
//! RESULT.json d2121554eef9d1f666275a4e8fe79f524fc1850c4aaa3d57b7e0895ea689ec63.
//! No native process, credentials, or model are used by these regressions.
use super::*;
use crate::diagnostics::{Diagnostic, Kind, Source, Stage};

const ATTEMPT: &str = "turn-1794694833579-7";
const NATIVE_SESSION: &str = "01a1dc25-e438-7141-a505-2980deff7781";
const NATIVE_TURN: &str = "01a1dc25-e5d7-7b90-9f47-d63293025c88";

fn fixture() -> (Fixture, String) {
    let mut f = Fixture::new();
    let id = f.session();
    let session = f.host.state.session_mut(&id).unwrap();
    session.native_session_id = Some(NATIVE_SESSION.into());
    session.in_flight = Some(ATTEMPT.into());
    let live = f.host.live.get_mut(&id).unwrap();
    live.native_epoch = 1;
    live.connection_epoch = 1;
    live.turn.attempt_id = Some(ATTEMPT.into());
    live.turn.confirmed = true;
    live.phase = "busy".into();
    live.catalog.models.push(crate::model::ModelChoice {
        id: "fixture-model".into(), label: "Fixture".into(), detail: String::new(),
        efforts: vec![], default_effort: String::new(),
    });
    live.effective_model = "fixture-model".into();
    (f, id)
}

fn event(kind: Kind, code: Option<i32>) -> Diagnostic {
    let mut diagnostic = Diagnostic::new("codex", 1);
    diagnostic.stage = Stage::Turn;
    diagnostic.source = Source::NativeEvent;
    diagnostic.attempt = Some(ATTEMPT.into());
    diagnostic.code = code;
    diagnostic.set_kind(kind);
    diagnostic
}

fn producer_auth() -> Vec<Diagnostic> {
    [(7, 1996), (9, 2790), (11, 3991), (13, 6017), (15, 10974),
        (16, 12563), (17, 13899), (18, 16000), (19, 18581)]
        .into_iter().map(|(seq, at_ms)| {
            let mut diagnostic = event(Kind::AuthError, Some(401));
            diagnostic.seq = seq;
            diagnostic.at_ms = at_ms;
            diagnostic.retrying = true;
            diagnostic
        }).collect()
}

fn producer_rpc() -> Diagnostic {
    let mut diagnostic = event(Kind::RpcError, None);
    diagnostic.seq = 20;
    diagnostic.at_ms = 22856;
    diagnostic
}

fn push(f: &mut Fixture, id: &str, events: Vec<Diagnostic>) {
    f.host.apply_diagnostics(id, DiagBatch { events, lost: 0 });
}

fn terminal(f: &mut Fixture, id: &str, status: &str) {
    assert!(f.host.apply_native(id, NativeEvent::NativeTerminal {
        attempt_id: ATTEMPT.into(), status: status.into(), native_turn_id: Some(NATIVE_TURN.into()),
    }));
}

fn assert_auth(f: &Fixture, id: &str) {
    let runtime = f.host.runtime_view(id).unwrap();
    let cause = runtime.cause.as_ref().unwrap();
    assert_eq!(cause.code, "auth_unconfirmed");
    assert_eq!(cause.message, "native CLI reported an authentication error");
    let action = cause.next_action.as_deref().unwrap();
    assert!(action.contains("selected native CLI") && action.contains("explicitly send a new request"));
    assert!(!action.contains("stimulus") && !action.contains("proof") && !action.contains("empty profile"));
    let outcome = runtime.outcome.as_ref().unwrap();
    assert_eq!(outcome.state, "failed");
    assert_eq!(outcome.source, crate::model::OutcomeSource::NativeTerminal);
    assert_eq!(outcome.attempt_id, ATTEMPT);
    assert_eq!(outcome.connection_epoch, Some(1));
    assert_eq!(outcome.native_session_id.as_deref(), Some(NATIVE_SESSION));
    assert_eq!(outcome.native_turn_id.as_deref(), Some(NATIVE_TURN));
    assert_eq!(outcome.cause.as_ref(), Some(cause));
    assert!(runtime.ready, "metadata readiness must stay separate from auth failure");
    assert!(!runtime.busy);
    assert!(runtime.attempt_id.is_none());
    let (status, label, process) = f.host.active_surfaces();
    assert!(status.contains("auth error (код 401)"), "{status}");
    assert!(!status.contains("ошибка протокола"));
    assert_eq!(label, "Система");
    assert_eq!(process, status);
    let wire = serde_json::to_value(runtime).unwrap();
    assert_eq!(wire["cause"], wire["outcome"]["cause"]);
}

#[test]
fn actual_auth401_remains_primary_across_terminal_and_diagnostic_lane_orders() {
    // These are the three meaningful poll boundaries for the actual producer:
    // auth before terminal, all diagnostics before it, or the whole batch late.
    for order in ["terminal_then_rpc", "rpc_then_terminal", "all_diagnostics_late"] {
        let (mut f, id) = fixture();
        if order == "all_diagnostics_late" { terminal(&mut f, &id, "failed"); }
        push(&mut f, &id, producer_auth());
        if order == "terminal_then_rpc" { terminal(&mut f, &id, "failed"); }
        push(&mut f, &id, vec![producer_rpc()]);
        if order == "rpc_then_terminal" { terminal(&mut f, &id, "failed"); }
        assert!(!f.host.apply_native(&id, NativeEvent::TurnDone {
            attempt_id: ATTEMPT.into(), status: "failed".into(), detail: "ошибка хода; детали исключены".into(),
        }), "the later adapter TurnDone must not replace the native terminal");
        assert_auth(&f, &id);
        assert_eq!(f.host.diagnostics.history.iter().filter(|d| d.kind == Kind::AuthError).count(), 9);
        assert!(f.host.diagnostics.history.iter().any(|d| d.seq == 20 && d.kind == Kind::RpcError && d.code.is_none()),
            "secondary generic diagnostic was lost");
        f.no_effect();
    }
}

#[test]
fn auth401_preservation_does_not_hide_concrete_rpc_or_protocol_faults() {
    for (kind, code, source) in [
        (Kind::RpcError, Some(500), Source::NativeEvent),
        (Kind::ProtocolInvalid, None, Source::Stdout),
        (Kind::RpcError, None, Source::Rpc),
    ] {
        let (mut f, id) = fixture();
        push(&mut f, &id, producer_auth());
        terminal(&mut f, &id, "failed");
        let mut concrete = event(kind, code);
        concrete.source = source;
        push(&mut f, &id, vec![concrete]);
        assert_eq!(f.host.live[&id].diagnostic.as_ref().unwrap().kind, kind);
        assert_eq!(f.host.live[&id].diagnostic.as_ref().unwrap().source, source);
        assert_ne!(f.host.runtime_view(&id).unwrap().cause.unwrap().code, "auth_unconfirmed");
        // The observed failed attempt keeps its original cause; a later
        // independent current fault has its own visible diagnostic and history.
        assert_eq!(f.host.state.session(&id).unwrap().last_outcome.as_ref().unwrap().cause.as_ref().unwrap().code, "auth_unconfirmed");
        f.no_effect();
    }
}

#[test]
fn auth401_late_diagnostics_cannot_cross_identity_or_invent_a_terminal() {
    for mismatch in ["epoch", "provider", "attempt", "history", "unproven", "session", "connection"] {
        let (mut f, id) = fixture();
        assert!(!f.host.apply_native(&id, NativeEvent::NativeTerminal {
            attempt_id: "foreign-request-attempt".into(), status: "failed".into(), native_turn_id: Some("foreign-turn".into()),
        }));
        terminal(&mut f, &id, "failed");
        let mut auth = event(Kind::AuthError, Some(401));
        match mismatch {
            "epoch" => auth.epoch = 0,
            "provider" => auth.provider = "grok".into(),
            "attempt" => auth.attempt = Some("foreign-request-attempt".into()),
            "history" => auth.history_only = true,
            "unproven" => { auth.attempt = None; auth.history_only = true; }
            "session" => { f.host.state.session_mut(&id).unwrap().native_session_id = Some("new-native-session".into()); }
            "connection" => { f.host.live.get_mut(&id).unwrap().connection_epoch = 2; }
            _ => unreachable!(),
        }
        push(&mut f, &id, vec![auth]);
        let outcome = f.host.state.session(&id).unwrap().last_outcome.as_ref().unwrap();
        assert_eq!(outcome.state, "failed");
        assert!(outcome.cause.is_none(), "{mismatch} diagnostic enriched another outcome");
        assert!(f.host.runtime_view(&id).unwrap().cause.is_none(), "{mismatch} became current");
        f.no_effect();
    }
    for status in ["unknown", "completed"] {
        let (mut f, id) = fixture();
        terminal(&mut f, &id, status);
        push(&mut f, &id, producer_auth());
        let outcome = f.host.state.session(&id).unwrap().last_outcome.as_ref().unwrap();
        assert_eq!(outcome.state, status, "401 must not invent a failed terminal");
        assert!(outcome.cause.is_none());
        if status == "completed" { assert!(f.host.runtime_view(&id).unwrap().cause.is_none()); }
        f.no_effect();
    }
}

#[test]
fn auth401_clears_on_new_admitted_intent_but_survives_rejection_focus_and_config() {
    let (mut f, id) = fixture();
    push(&mut f, &id, producer_auth());
    terminal(&mut f, &id, "failed");
    let rejected = f.host.handle_command(f.command("empty-new-intent", OP_CHAT_SEND,
        serde_json::json!({"session_id": id}), send_payload("")));
    assert_eq!(rejected.receipt.outcome, "rejected");
    let focused = f.host.handle_command(f.command("focus-same-session", OP_SESSION_SELECT,
        serde_json::json!({"session_id": id}), serde_json::json!({})));
    assert_eq!(focused.receipt.outcome, "accepted", "{}", focused.receipt.message);
    let config = f.host.handle_command(f.command("inspect-config", OP_CHAT_CONFIG,
        serde_json::json!({"session_id": id}), serde_json::json!({"expected_config_revision": 0})));
    assert_eq!(config.receipt.outcome, "accepted", "{}", config.receipt.message);
    assert_auth(&f, &id);
    // An admitted request awaiting metadata is already a new intent; it must
    // not borrow the old auth cause while awaiting TurnStarted.
    f.host.live.get_mut(&id).unwrap().connected = false;
    let mut payload = send_payload("a new explicit request");
    payload["expected_config_revision"] = serde_json::json!(1);
    let accepted = f.host.handle_command(f.command("explicit-new-intent", OP_CHAT_SEND,
        serde_json::json!({"session_id": id}), payload));
    assert_eq!(accepted.receipt.outcome, "accepted", "{}", accepted.receipt.message);
    assert!(f.host.live[&id].queued.is_some());
    assert!(f.host.runtime_view(&id).unwrap().cause.is_none());
    push(&mut f, &id, producer_auth());
    assert!(f.host.runtime_view(&id).unwrap().cause.is_none(), "old attempt poisoned a newly admitted request");
    assert_eq!(f.host.state.session(&id).unwrap().last_outcome.as_ref().unwrap().attempt_id, ATTEMPT);
    f.no_effect();
}

#[test]
fn auth401_does_not_mask_a_new_connection_fault_or_rewrite_its_predecessor() {
    let (mut f, id) = fixture();
    push(&mut f, &id, producer_auth());
    terminal(&mut f, &id, "failed");
    f.host.live.get_mut(&id).unwrap().connection_epoch = 2;
    f.host.apply_native(&id, NativeEvent::ConnectionEpoch(2));
    assert!(f.host.runtime_view(&id).unwrap().cause.is_none());
    push(&mut f, &id, producer_auth());
    assert!(f.host.runtime_view(&id).unwrap().cause.is_none(), "old native epoch resurfaced");
    let mut protocol = event(Kind::ProtocolInvalid, None);
    protocol.epoch = 2;
    protocol.attempt = None;
    protocol.stage = Stage::Handshake;
    protocol.source = Source::Stdout;
    f.host.live.get_mut(&id).unwrap().connected = false;
    push(&mut f, &id, vec![protocol]);
    assert_eq!(f.host.runtime_view(&id).unwrap().cause.unwrap().code, "native_io");
    assert!(f.host.active_surfaces().0.contains("некорректный вывод native CLI"));
    let outcome = f.host.state.session(&id).unwrap().last_outcome.as_ref().unwrap();
    assert_eq!(outcome.connection_epoch, Some(1));
    assert_eq!(outcome.cause.as_ref().unwrap().code, "auth_unconfirmed");
    f.no_effect();
}
