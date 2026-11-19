#[path = "../src/native_display.rs"]
mod native_display;

use native_display::{parse_display, DisplayPolicy, Mode};
use serde_json::{json, Value};

fn policy(item: &Value) -> DisplayPolicy {
    let before = item.clone();
    let parsed = parse_display(item);
    assert_eq!(item, &before);
    parsed
}

#[test]
fn absent_and_null_display_stay_show() {
    for item in [
        json!({"type": "agentMessage", "text": "SYNTHETIC-ORIGINAL"}),
        json!({"moderation": {"moderated": true}}),
        json!({"moderation": {"moderated": true, "display": null}}),
        json!({"moderation": null}),
    ] {
        let parsed = policy(&item);
        assert_eq!(parsed.mode, Mode::Show);
        assert_eq!(parsed.raw, None);
        assert!(parsed.allows_text());
    }
}

#[test]
fn legacy_show_hide_block_keep_nullable_extras() {
    let show = json!({"action": "show", "blockType": null, "checkTrustedContacts": null, "cyberTrustedAccess": false});
    let hide = json!({"action": "hide", "blockType": null});
    let block = json!({"action": "block", "blockType": "synthetic-row", "checkTrustedContacts": true, "cyberTrustedAccess": null});
    let item = json!({"type": "agentMessage", "text": "SYNTHETIC-ORIGINAL", "moderation": {"moderated": true, "display": show}});
    let parsed = policy(&item);
    assert_eq!(parsed.mode, Mode::Show);
    assert!(parsed.allows_text());
    assert_eq!(parsed.raw.as_ref(), Some(&show));

    let hide_item = json!({"moderation": {"moderated": false, "display": hide}});
    let hide_policy = policy(&hide_item);
    assert_eq!(hide_policy.mode, Mode::Hide);
    assert!(!hide_policy.allows_text());
    assert_eq!(hide_policy.raw.as_ref(), Some(&hide));

    let block_item = json!({"moderation": {"moderated": true, "display": block}});
    let block_policy = policy(&block_item);
    assert_eq!(block_policy.mode, Mode::Block);
    assert!(!block_policy.allows_text());
    assert_eq!(block_policy.raw.as_ref(), Some(&block));
}

#[test]
fn v1_modes_keep_helper_tags_without_inventing_actions() {
    let plain = json!({"version": 1, "mode": "show", "trustedContacts": "skip", "annotation": null});
    let annotated = json!({
        "version": 1,
        "mode": "show",
        "trustedContacts": "check",
        "annotation": {"kind": "wellbeingHelpline", "subject": "prompt"}
    });
    let hide = json!({"version": 1, "mode": "hide", "replacement": {"kind": "wellbeingPromptHelpline"}});
    let protection = json!({"version": 1, "mode": "block", "reason": {"kind": "protection", "protectionType": "synthetic-row"}});
    let cyber = json!({"version": 1, "mode": "block", "reason": {"kind": "cyber", "trustedAccess": false}});
    let cyber_null = json!({"version": 1, "mode": "block", "reason": {"kind": "cyber", "trustedAccess": null}});

    let plain_policy = policy(&json!({"moderation": {"moderated": true, "display": plain}}));
    assert_eq!(plain_policy.mode, Mode::Show);
    assert!(plain_policy.allows_text());
    assert_eq!(plain_policy.raw.as_ref(), Some(&plain));

    let annotated_policy = policy(&json!({"text": "SYNTHETIC-ORIGINAL", "moderation": {"moderated": true, "display": annotated}}));
    assert_eq!(annotated_policy.mode, Mode::Show);
    assert!(annotated_policy.allows_text());
    assert_eq!(annotated_policy.raw.as_ref(), Some(&annotated));
    assert_eq!(
        annotated_policy.raw.as_ref().and_then(|raw| raw.pointer("/annotation/kind")),
        Some(&json!("wellbeingHelpline"))
    );

    for (display, mode) in [
        (hide, Mode::Hide),
        (protection, Mode::Block),
        (cyber, Mode::Block),
        (cyber_null, Mode::Block),
    ] {
        let parsed = policy(&json!({"moderation": {"moderated": true, "display": display.clone()}}));
        assert_eq!(parsed.mode, mode);
        assert!(!parsed.allows_text());
        assert_eq!(parsed.raw.as_ref(), Some(&display));
    }
}

#[test]
fn unknown_or_damaged_policy_is_not_show() {
    let cases = [
        json!({"action": "synthetic-unknown"}),
        json!({"action": "show", "blockType": 1}),
        json!({"version": 2, "mode": "show", "trustedContacts": "skip"}),
        json!({"version": 1, "mode": "reveal", "trustedContacts": "skip"}),
        json!({"version": 1, "mode": "show"}),
        json!({"version": 1, "mode": "hide", "replacement": {"kind": "other"}}),
        json!({"version": 1, "mode": "block", "reason": {"kind": "protection"}}),
        json!({"version": "1", "mode": "show", "trustedContacts": "skip"}),
        json!({}),
        json!("hide"),
    ];
    for display in cases {
        let item = json!({"text": "SYNTHETIC-ORIGINAL", "moderation": {"moderated": true, "display": display}});
        let parsed = policy(&item);
        assert_eq!(parsed.mode, Mode::Unknown, "{display}");
        assert!(!parsed.allows_text());
        assert_eq!(parsed.raw.as_ref(), Some(&display));
    }
}
