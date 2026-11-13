//! Renderer/projection regressions that do not start native processes.

use super::*;

fn permission(kind: &str, id: &str) -> PermissionRequest {
    PermissionRequest {
        id: "opaque".into(),
        title: "tool".into(),
        detail: String::new(),
        options: vec![
            PermissionOption { id: "1".into(), label: "Remember".into(), kind: "allow_always".into() },
            PermissionOption { id: id.into(), label: "No".into(), kind: kind.into() },
        ],
    }
}

#[test]
fn permission_semantics_use_kind_not_caption_or_position() {
    let mut p = permission("reject_once", "2");
    assert!(pick_permission_option(&p, "allow-once").is_none());
    assert_eq!(pick_permission_option(&p, "deny").as_deref(), Some("2"));
    p.options.push(PermissionOption { id: "3".into(), label: "Yes".into(), kind: "allow_once".into() });
    assert_eq!(pick_permission_option(&p, "allow-once").as_deref(), Some("3"));
    p.options.retain(|o| o.kind == "allow_always");
    assert!(pick_permission_option(&p, "allow-once").is_none());
    assert!(pick_permission_option(&p, "deny").is_none());
    p.options[0].kind.clear();
    p.options[0].id = "approve_all_future_requests".into();
    assert!(pick_permission_option(&p, "allow-once").is_none());
}

#[test]
fn unknown_work_stage_never_renders_as_success_vocabulary() {
    assert_eq!(Ui::display_stage("issued"), "running");
    assert_eq!(Ui::display_stage("result_ready"), "result");
    assert_eq!(Ui::display_stage("unknown"), "unknown");
    assert_eq!(Ui::display_stage("future-unrecognized-stage"), "unavailable");
}

#[test]
fn long_strings_are_unicode_safe() {
    assert_eq!(short_chars("Привет", 4), "При…");
    assert_eq!(short_chars("ok", 4), "ok");
    assert!(short_path(r"C:\Users\admin\fractal\dev\window-prototype", 20).contains('…'));
}

#[test]
fn provider_mapping_is_opaque_and_stable() {
    assert_eq!(provider_index("codex"), 0);
    assert_eq!(provider_index("grok"), 1);
    assert_eq!(provider_index("dsh"), 2);
    assert_eq!(provider_index("unknown"), 0);
}
