//! Clean-source guard: the committed test tree must run without dev/evidence.
//!
//! The proof is running `cargo test --lib` on a `git archive` copy with no
//! `evidence/`; this file prevents a regression to `../evidence/` reads/writes
//! and requires the fixture + explicit-report-dir protocol.

use std::fs;
use std::path::Path;

#[test]
fn host_tests_are_self_contained_for_a_clean_source() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let host_tests_path = root.join("execution/src/host_tests.rs");
    let host_tests = fs::read_to_string(&host_tests_path).expect("execution/src/host_tests.rs");

    assert_eq!(
        host_tests.matches("../evidence/").count(),
        0,
        "host_tests.rs still reads or writes dev/evidence; use execution/tests/fixtures or a tempdir"
    );
    assert!(
        host_tests.contains("tests/fixtures/"),
        "fixture inputs are not under execution/tests/fixtures"
    );
    assert!(
        host_tests.contains("FRACTAL_TEST_REPORT_DIR"),
        "diagnostic output is not behind an explicit report dir"
    );

    let fixtures = [
        "execution/tests/fixtures/g3/envelope-before.json",
        "execution/tests/fixtures/g3/envelope-after-change.json",
        "execution/tests/fixtures/g3/README.md",
    ];
    let mut hashes = Vec::new();
    for rel in fixtures {
        let path = root.join(rel);
        assert!(path.is_file(), "missing clean-source fixture: {rel}");
        let bytes = fs::read(&path).unwrap();
        hashes.push(serde_json::json!({
            "path": rel,
            "bytes": bytes.len(),
            "sha256": fractal_control::ids::sha256_hex(&bytes),
        }));
    }

    let record = serde_json::json!({
        "guarded_file": "execution/src/host_tests.rs",
        "guarded_sha256": fractal_control::ids::sha256_hex(host_tests.as_bytes()),
        "evidence_refs": 0,
        "fixture_refs": host_tests.matches("tests/fixtures/").count(),
        "explicit_report_dir": true,
        "fixtures": hashes,
        "dynamic_proof": "cargo test --lib --no-run + the two formerly fixture-dependent tests on a git archive with no evidence/ (clean-src-check.ps1)",
        "this_file": "static guard only; the dynamic clean-archive run is the proof"
    });
    let dir = root.join("evidence/coordination");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("clean-source-guard.json"),
        serde_json::to_string_pretty(&record).unwrap(),
    )
    .unwrap();
}
