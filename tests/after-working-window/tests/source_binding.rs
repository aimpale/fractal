#[path = "common/mod.rs"]
mod common;

use fractal_after_window_qa::bind::{bind_main, bind_r4, bind_slint, divergences};
use std::fs;

#[test]
fn current_window_source_is_classified_without_being_patched() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let r4 = fs::read_to_string(root.join("window/src/r4.rs")).expect("r4.rs");
    let main = fs::read_to_string(root.join("window/src/main.rs")).expect("main.rs");
    let slint = fs::read_to_string(root.join("window/r4/ui/app.slint")).expect("app.slint");
    assert!(r4.contains("fn build_feed"), "r4.rs was not the feed projection");
    assert!(main.contains("fn open_terminal_with_input"));
    assert!(slint.contains("Вернуть управление"));
    let r4_binding = bind_r4(&r4);
    let main_binding = bind_main(&main);
    let slint_binding = bind_slint(&slint);
    assert!(main_binding.foreign_session_input_rejected, "foreign-session input rejection protects A and must remain");
    // Formerly a pin observation of 53e679c; the D4 integration is supposed to
    // have removed these five divergences, so the required shape is asserted
    // now. A regression fails here and is reported as a D4/window item.
    assert!(!r4_binding.unknown_context_becomes_zero, "unknown context must stay unknown, not become 0.0");
    assert!(!r4_binding.head_meta_from_composer_labels, "head meta must come from the answer receipt");
    assert!(!r4_binding.terminal_status_names_slash_and_clear, "terminal status must not be reduced to slash//clear");
    assert!(!r4_binding.journal_busy_without_addressed_question, "journal needs an addressed user question");
    assert!(!slint_binding.menu_describes_slash_and_clear, "session menu must not be slash//clear only");
    assert!(!main_binding.open_terminal_returns_while_one_terminal_exists, "opening B must not return while one terminal exists");
    let found = divergences(&r4_binding, &main_binding, &slint_binding);
    let dir = common::evidence_dir();
    fs::create_dir_all(&dir).unwrap();
    let body = serde_json::json!({
        "source_commit": "44fb710138e5cafd2bf9bbb5ea7feef2885a19f3",
        "source_kind": "working tree after D4 integration",
        "foreign_session_input_rejected": main_binding.foreign_session_input_rejected,
        "open_terminal_returns_while_one_terminal_exists": main_binding.open_terminal_returns_while_one_terminal_exists,
        "unknown_context_becomes_zero": r4_binding.unknown_context_becomes_zero,
        "head_meta_from_composer_labels": r4_binding.head_meta_from_composer_labels,
        "terminal_status_names_slash_and_clear": r4_binding.terminal_status_names_slash_and_clear,
        "journal_busy_without_addressed_question": r4_binding.journal_busy_without_addressed_question,
        "menu_describes_slash_and_clear": slint_binding.menu_describes_slash_and_clear,
        "divergences": found.iter().map(|item| serde_json::json!({
            "owner": item.owner,
            "item": item.item,
            "path": item.path,
            "production": item.production,
            "required": item.required
        })).collect::<Vec<_>>(),
        "meaning": "classification of the current window source. A remaining divergence is a request to that owner, not a QA patch."
    });
    fs::write(dir.join("source-binding.json"), serde_json::to_string_pretty(&body).unwrap()).unwrap();
    assert!(found.is_empty(), "the current source still differs from the required projections; the report lists them");
}
