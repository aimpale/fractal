//! Guard for the behavioural A/B terminal regression.
//!
//! The proof is the window crate's behavioural test
//! `ab_tab_terminal_tests::ab_tab_terminal_is_owned_and_routed_per_session`
//! (production `Ui` handlers over `Viewer::over_transport` with a recording
//! transport). A binary crate cannot be imported by this test, so this file
//! guards the regression from being deleted or weakened and binds the guarded
//! source hash; it does not claim to have executed the GUI.
//!
//! The former `contains()` divergence oracle in `qa::bind` is retired here: a
//! text classifier can false-positive a correct same-owner reuse and cannot
//! prove routing.

use std::fs;
use std::path::Path;

fn function_body<'a>(source: &'a str, marker: &str) -> Option<&'a str> {
    let start = source.find(marker)?;
    let rest = &source[start..];
    let end = rest.find("\n    }\n").map(|at| at + 1).unwrap_or(rest.len());
    Some(&rest[..end])
}

#[test]
fn window_ab_terminal_regression_is_present_and_distinguishes_the_tabs() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let main_path = root.join("window/src/main.rs");
    let main_raw = fs::read_to_string(&main_path).expect("window/src/main.rs");
    let sha = fractal_control::ids::sha256_hex(main_raw.as_bytes());
    // Normalised for extraction only; the recorded hash is over the real bytes.
    let main = main_raw.replace("\r\n", "\n");

    assert!(
        main.contains("mod ab_tab_terminal_tests"),
        "the behavioural A/B module was removed"
    );
    let body = function_body(&main, "fn ab_tab_terminal_is_owned_and_routed_per_session")
        .expect("the frozen A/B test was removed or renamed");

    // B must get its own terminal attach/open; A's header inspect is not an
    // open. (The final test strengthens the earlier session.inspect check to
    // the actual attach/open fact.)
    assert!(
        body.contains("attach_count(fake, \"B\")")
            && body.contains("B did not get its own hosted terminal"),
        "B's own terminal attach/open assertion is gone"
    );
    assert!(body.contains("term-B") && body.contains("tok-B"), "B's exact terminal/renderer identity is not asserted");
    // A keeps its exact PTY and token on return and is not reopened.
    assert!(body.contains("term-A") && body.contains("tok-A"), "A's exact terminal/renderer identity is not asserted");
    assert!(body.contains("draft-A"), "A's draft preservation is not asserted");
    // A tab switch must never close/background/terminate another tab's terminal.
    for op in ["OP_TERMINAL_CLOSE", "OP_TERMINAL_BACKGROUND", "OP_TERMINAL_TERMINATE"] {
        assert!(body.contains(op), "the no-{op}-on-switch assertion is gone");
    }
    // Boundary that must accompany the routing fix.
    assert!(
        body.contains("late-a"),
        "the late-A reply boundary is not exercised (A reply while B is active)"
    );
    assert!(
        body.contains("A's addressed question was dropped when B opened"),
        "A's pending question survival is not asserted"
    );
    assert!(
        body.contains("A's question must not be projected onto B"),
        "A's question isolation from B is not asserted"
    );
    assert!(
        body.contains("msg-a1") && body.contains("msg-b1"),
        "A/B history heads are not distinguished"
    );

    let dir = root.join("evidence/coordination");
    fs::create_dir_all(&dir).unwrap();
    let record = serde_json::json!({
        "guarded_file": "window/src/main.rs",
        "guarded_sha256": sha,
        "test": "ab_tab_terminal_tests::ab_tab_terminal_is_owned_and_routed_per_session",
        "behavioural_proof": "window crate test run (red before fix, green after), receipt under evidence/window/",
        "this_file": "deletion/weakening guard only; it does not execute the GUI",
        "handoff": {
            "command": "cargo test --locked --offline --manifest-path window/Cargo.toml -j2 ab_tab_terminal",
            "red": "src/main.rs:8145 panic: B did not become writable; trace ends session.prepare B with no terminal.attach/open for B",
            "green": "test result: ok. 1 passed; 0 failed; 146 filtered out",
            "evidence": "evidence/window/r9-green-attempt.log, evidence/window/R9-AB-HANDOFF.md"
        },
    });
    fs::write(dir.join("ab-regression-guard.json"), serde_json::to_string_pretty(&record).unwrap()).unwrap();
}

#[test]
fn window_fast_input_regression_is_present_and_binds_the_mechanism() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let main_path = root.join("window/src/main.rs");
    let main_raw = fs::read_to_string(&main_path).expect("window/src/main.rs");
    let sha = fractal_control::ids::sha256_hex(main_raw.as_bytes());
    let main = main_raw.replace("\r\n", "\n");

    assert!(
        main.contains("mod fast_terminal_input_tests"),
        "the fast-input behavioural module was removed"
    );
    assert!(
        main.contains("struct BlockingHost"),
        "the delayed-reply harness that fills the real control lane was removed"
    );

    // 1. A fast burst is admitted FIFO exactly once, no silent tail loss.
    let burst = function_body(
        &main,
        "fn fast_input_burst_is_admitted_fifo_and_never_silently_lost",
    )
    .expect("the burst test was removed or renamed");
    for marker in [
        "BlockingHost::new()",
        "host.hold()",
        "refused.is_empty()",
        "received == expected",
        "write_targets(&host, \"B\")",
        "tok-B",
        "\\x1b[200~",
    ] {
        assert!(burst.contains(marker), "burst test lost its check: {marker}");
    }

    // 2. Deferred input is frozen to its receipt terminal; a replaced PTY never
    //    receives the old tail and close waits for the unsent tail.
    let deferred = function_body(
        &main,
        "fn deferred_input_is_frozen_to_its_receipt_terminal",
    )
    .expect("the deferred-input test was removed or renamed");
    for marker in [
        "tail-b",
        "OP_TERMINAL_CLOSE",
        "tok-B2",
        "write_targets(&host, \"B\")",
    ] {
        assert!(deferred.contains(marker), "deferred test lost its check: {marker}");
    }

    // 3. Unknown is never retried; following bytes keep order.
    let unknown = function_body(
        &main,
        "fn unknown_write_is_not_retried_and_following_bytes_keep_order",
    )
    .expect("the unknown-input test was removed or renamed");
    for marker in [
        "unknown_next_write",
        "matches(\"unknown-bytes\").count()",
        "ends_with(\"after-unknown\")",
    ] {
        assert!(unknown.contains(marker), "unknown test lost its check: {marker}");
    }

    let dir = root.join("evidence/coordination");
    fs::create_dir_all(&dir).unwrap();
    let record = serde_json::json!({
        "guarded_file": "window/src/main.rs",
        "guarded_sha256": sha,
        "module": "fast_terminal_input_tests",
        "tests": [
            "fast_terminal_input_tests::fast_input_burst_is_admitted_fifo_and_never_silently_lost",
            "fast_terminal_input_tests::deferred_input_is_frozen_to_its_receipt_terminal",
            "fast_terminal_input_tests::unknown_write_is_not_retried_and_following_bytes_keep_order"
        ],
        "command": "cargo test --locked --offline --manifest-path window/Cargo.toml -j2 fast_terminal_input_tests",
        "handoff": {
            "red": "got 152 of 380 bytes; refused at [8..19]; status=\"Hosted terminal write не отправлен: viewer control lane full; command was not admitted\"",
            "green": "3 passed; 0 failed"
        },
        "mechanism": "TerminalInputTarget{session_id,terminal_id,renderer_token,host_epoch,binding} frozen at receipt; per-session intent queue; known-not-admitted retained and retried in order; admitted never retried; unknown surfaced without a second effect; at most one admitted write per PTY; capacity not enlarged; delayed bytes not projected as text; close/return refuses while an unsent tail is queued; a replaced PTY never gets the old tail",
        "this_file": "deletion/weakening guard only; the proof is the window behavioural run"
    });
    fs::write(
        dir.join("fast-input-guard.json"),
        serde_json::to_string_pretty(&record).unwrap(),
    )
    .unwrap();
}

#[test]
fn window_lifecycle_mixed_close_regression_is_present() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let main_path = root.join("window/src/main.rs");
    let main_raw = fs::read_to_string(&main_path).expect("window/src/main.rs");
    let sha = fractal_control::ids::sha256_hex(main_raw.as_bytes());
    let main = main_raw.replace("\r\n", "\n");

    assert!(
        main.contains("mod lifecycle_mixed_close_tests"),
        "the mixed-lifecycle module was removed"
    );
    assert!(
        main.contains("struct LifecycleHost"),
        "the lifecycle recording harness was removed"
    );
    let body = function_body(
        &main,
        "fn mixed_background_then_b_open_survives_provisional_thread_advance",
    )
    .expect("the mixed-close test was removed or renamed");
    for marker in [
        "terminal_background_action()",
        "ui.select_session(\"B\")",
        "OP_TERMINAL_ATTACH, \"B\"",
        "terminal_id, \"term-B\"",
        "th-B-new",
        "term-A",
        "background",
        "OP_TERMINAL_LEASE, \"B\"), 1",
    ] {
        assert!(body.contains(marker), "mixed-close test lost its check: {marker}");
    }

    let dir = root.join("evidence/coordination");
    fs::create_dir_all(&dir).unwrap();
    let record = serde_json::json!({
        "guarded_file": "window/src/main.rs",
        "guarded_sha256": sha,
        "module": "lifecycle_mixed_close_tests",
        "test": "lifecycle_mixed_close_tests::mixed_background_then_b_open_survives_provisional_thread_advance",
        "command": "cargo test --locked --offline --manifest-path window/Cargo.toml -j2 mixed_background_then_b_open_survives_provisional_thread_advance",
        "handoff": {
            "red": "B did not obtain its own PTY: no terminal.open; lease B x2; accepted A background lost/thread not adopted",
            "green": "1 passed; 0 failed",
            "full_suites": "1/3/1/3/2/8"
        },
        "mechanism": "safe phase: provisional thread advance only from empty/provisional; exact endpoint/lease/owner/epoch/token comparison; late cross-session receipts resolved per session; A keeps its accepted background PTY/id",
        "this_file": "deletion/weakening guard only; the proof is the window behavioural run"
    });
    fs::write(
        dir.join("lifecycle-guard.json"),
        serde_json::to_string_pretty(&record).unwrap(),
    )
    .unwrap();
}
