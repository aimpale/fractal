//! Clean-source guard: the committed test tree must run without dev/evidence.
//!
//! The proof is running `cargo test --lib` on a `git archive` copy with no
//! `evidence/`; this file prevents a regression to `../evidence/` reads/writes
//! and requires the fixture + explicit-report-dir protocol. It is a static
//! guard: it reads the guarded source and fixtures and writes nothing.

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

    for rel in [
        "execution/tests/fixtures/g3/envelope-before.json",
        "execution/tests/fixtures/g3/envelope-after-change.json",
        "execution/tests/fixtures/g3/README.md",
    ] {
        assert!(root.join(rel).is_file(), "missing clean-source fixture: {rel}");
    }
}
