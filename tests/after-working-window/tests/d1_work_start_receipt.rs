//! D1 invariant on a deliberately fresh handler receipt.
//!
//! Source of the artifact: `host::tests::work_start_refusal_names_the_write_claim_and_starts_no_worker`
//! (synthetic in-process writer, real `Host::handle_command(work.start)`, no
//! model turn). This test validates the captured `CommandReceipt` and the test
//! that produced it; it does not re-run the host and does not claim a real
//! native turn.
//!
//! The receipt is read only from the explicit `FRACTAL_TEST_REPORT_DIR`: there
//! is no dev-tree fallback and this test writes no report of its own. It is
//! opt-in because the receipt has to be produced immediately beforehand, with
//! the same directory (Git Bash, repository root):
//!
//! ```text
//! FRACTAL_TEST_REPORT_DIR=C:/Temp/r9-d1 cargo test --offline --locked \
//!   --manifest-path execution/Cargo.toml --lib \
//!   work_start_refusal_names_the_write_claim_and_starts_no_worker
//! FRACTAL_TEST_REPORT_DIR=C:/Temp/r9-d1 cargo test --offline --locked \
//!   --manifest-path tests/after-working-window/Cargo.toml \
//!   --test d1_work_start_receipt -- --ignored
//! ```
//!
//! Without the variable the consumer fails closed instead of reading a stale
//! receipt from any other location.

use std::fs;
use std::path::Path;

fn read(root: &Path, rel: &str) -> String {
    fs::read_to_string(root.join(rel)).unwrap_or_else(|e| panic!("read {rel}: {e}"))
}

#[test]
#[ignore = "opt-in: needs R9-D1-RECEIPT.json produced by the execution lib test with the same FRACTAL_TEST_REPORT_DIR (see module docs)"]
fn work_start_receipt_names_the_write_claim_and_blocks_dispatch() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let report_dir = std::env::var_os("FRACTAL_TEST_REPORT_DIR").unwrap_or_else(|| {
        panic!("FRACTAL_TEST_REPORT_DIR must name the directory holding the fresh R9-D1-RECEIPT.json")
    });
    let receipt_path = std::path::PathBuf::from(report_dir).join("R9-D1-RECEIPT.json");
    let receipt_text = fs::read_to_string(&receipt_path)
        .unwrap_or_else(|e| panic!("fresh receipt {}: {e}", receipt_path.display()));
    let receipt: serde_json::Value = serde_json::from_str(&receipt_text).expect("receipt json");

    assert_eq!(receipt["op"], "work.start", "not a work.start receipt");
    assert_eq!(receipt["outcome"], "rejected", "a refusal was not recorded");
    assert_eq!(receipt["code"], "busy", "the refusal code changed");
    assert_eq!(receipt["result"], serde_json::Value::Null, "a refusal must not carry a work result");

    let message = receipt["message"].as_str().expect("receipt message");
    // Owner identity and honest enforcement coverage, not just "busy".
    assert!(
        message.contains("own-writer"),
        "the receipt does not name the own-writer claim: {message}"
    );
    assert!(
        message.contains("host-local cooperative claim only"),
        "the receipt does not state the cooperative enforcement: {message}"
    );
    assert!(
        message.contains("not a global process cap") && message.contains("not an OS sandbox"),
        "the receipt overstates the mechanism: {message}"
    );
    assert!(
        message.contains("no coordinated worker was started"),
        "the receipt does not state that no worker started: {message}"
    );
    assert!(
        !message.contains("child:"),
        "the conflicting owner here is the host's own writer, not a child claim: {message}"
    );

    // Bind the artifact to the test that produced it and keep that test strict.
    let host_tests = read(&root, "execution/src/host_tests.rs");
    let body_start = host_tests
        .find("fn work_start_refusal_names_the_write_claim_and_starts_no_worker")
        .expect("the native handler receipt test was removed");
    let body = &host_tests[body_start..];
    for marker in [
        "OP_WORK_START",
        "synthetic-writer",
        "assert!(f.host.state.works.is_empty()",
        "f.bridge_commands.try_recv().is_err()",
        "R9-D1-RECEIPT.json",
        "FRACTAL_TEST_REPORT_DIR",
    ] {
        assert!(
            body.contains(marker),
            "the native receipt test lost its distinguishing check: {marker}"
        );
    }

    // Content binding: the receipt must name the exact host.rs/host_tests.rs it
    // was produced from. This is the freshness basis and is immune to later
    // touches of an unchanged file.
    let host_sha = fractal_control::ids::sha256_hex(&fs::read(root.join("execution/src/host.rs")).unwrap());
    let tests_sha = fractal_control::ids::sha256_hex(host_tests.as_bytes());
    let bound_host = receipt["host_sha256"]
        .as_str()
        .expect("receipt must carry host_sha256; regenerate with the native fixture test");
    let bound_tests = receipt["host_tests_sha256"]
        .as_str()
        .expect("receipt must carry host_tests_sha256; regenerate with the native fixture test");
    assert_eq!(bound_host, host_sha, "the receipt was captured from another host.rs");
    assert_eq!(bound_tests, tests_sha, "the receipt was captured from another host_tests.rs");
    assert!(
        receipt["captured_at_ms"].as_u64().is_some(),
        "the receipt lacks captured_at_ms"
    );
}
