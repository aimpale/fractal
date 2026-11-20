//! D1 invariant on the real handler receipt.
//!
//! Source of the artifact: `host::tests::work_start_refusal_names_the_write_claim_and_starts_no_worker`
//! (synthetic in-process writer, real `Host::handle_command(work.start)`, no
//! model turn). This test validates the captured `CommandReceipt` and the test
//! that produced it; it does not re-run the host and does not claim a real
//! native turn.

use std::fs;
use std::path::Path;

fn read(root: &Path, rel: &str) -> String {
    fs::read_to_string(root.join(rel)).unwrap_or_else(|e| panic!("read {rel}: {e}"))
}

#[test]
fn work_start_receipt_names_the_write_claim_and_blocks_dispatch() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    // Explicit report dir wins (the clean-source path); the dev tree keeps the
    // historical evidence location as a fallback only.
    let (receipt_path, receipt_source) = match std::env::var_os("FRACTAL_TEST_REPORT_DIR") {
        Some(dir) => {
            let path = std::path::PathBuf::from(dir).join("R9-D1-RECEIPT.json");
            (path, "FRACTAL_TEST_REPORT_DIR")
        }
        None => (
            root.join("evidence/native/R9-D1-RECEIPT.json"),
            "evidence/native fallback",
        ),
    };
    let receipt_text = fs::read_to_string(&receipt_path)
        .unwrap_or_else(|e| panic!("native receipt {}: {e}", receipt_path.display()));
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
    // was produced from. Stronger than mtime and immune to later touches of an
    // unchanged file.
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

    // Auxiliary timestamp signal (not authoritative after content binding).
    let receipt_mtime = fs::metadata(&receipt_path).unwrap().modified().unwrap();
    let mut stale_sources = Vec::new();
    for source in ["execution/src/host.rs", "execution/src/host_tests.rs"] {
        let mtime = fs::metadata(root.join(source)).unwrap().modified().unwrap();
        if mtime > receipt_mtime {
            stale_sources.push(source);
        }
    }

    let record = serde_json::json!({
        "receipt": "R9-D1-RECEIPT.json",
        "receipt_source": receipt_source,
        "receipt_sha256": fractal_control::ids::sha256_hex(receipt_text.as_bytes()),
        "host_sha256": host_sha,
        "host_tests_sha256": tests_sha,
        "captured_at_ms": receipt["captured_at_ms"].as_u64(),
        "fresh": true,
        "freshness_basis": "receipt host_sha256 and host_tests_sha256 equal the current files",
        "timestamp_stale_sources": stale_sources,
        "test": "host::tests::work_start_refusal_names_the_write_claim_and_starts_no_worker",
        "kind": "protocol-level handler receipt with a synthetic in-process writer; NOT a real model turn",
        "verified": [
            "outcome rejected / busy / no result payload",
            "owner label own-writer + host-local cooperative coverage",
            "explicitly not a global process cap or OS sandbox",
            "no coordinated worker started",
            "native test asserts no work record and no BridgeCommand::Issue",
            "receipt host_sha256/host_tests_sha256 equal the current files"
        ],
        "limit": "the conflicting writer is synthetic state; a live native turn is still unproven"
    });
    let dir = root.join("evidence/coordination");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("d1-workstart-invariant.json"),
        serde_json::to_string_pretty(&record).unwrap(),
    )
    .unwrap();
}
