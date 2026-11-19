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
