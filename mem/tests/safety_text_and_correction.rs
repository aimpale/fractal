//! Prepared against 492fefdd; NOT RUN. Only owned temporary stores and public APIs.
use fractal_mem::*;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

fn setup() -> (TempDir, Memory, ProjectRef) {
    let dir = TempDir::new().unwrap();
    let memory = Memory::open(dir.path().join("store.db")).unwrap();
    let project = ProjectRef::with_key("owned-safety-project", dir.path().join("project"), "test");
    (dir, memory, project)
}

fn remember(memory: &mut Memory, project: &ProjectRef, body: &str) -> MemoryRecord {
    memory.remember(&RememberRequest {
        project: project.clone(), text: body.into(), ..Default::default()
    }).unwrap()
}

fn counts(memory: &Memory) -> Vec<i64> {
    ["memories", "memory_edges", "memory_bases", "basis_events", "basis_memories",
     "memory_occurrences", "events", "turns", "delivery_items"]
        .iter().map(|table| memory.connection().query_row(
            &format!("SELECT count(*) FROM {table}"), [], |row| row.get(0)).unwrap()).collect()
}

#[test]
fn identical_body_correction_keeps_a_real_active_result_and_unrelated_memory() {
    let (_dir, mut memory, project) = setup();
    let old = remember(&mut memory, &project, "Use the checked parser A for local fixtures.");
    let unrelated = remember(&mut memory, &project, "Independent reports use JSON and remain applicable.");
    let id = memory.correct(&old.id, old.revision, &old.body, "opaque-correction/same").unwrap();
    let result = load_memory(memory.connection(), &id).unwrap();
    assert_eq!(result.status, "active", "correction returned a superseded result: {result:?}");
    assert_eq!(result.body, old.body);
    assert_ne!(result.supersedes_id.as_deref(), Some(result.id.as_str()));
    if id == old.id {
        assert_eq!(result.revision, old.revision, "same-body no-op must not retire its own revision");
    } else {
        assert_eq!(load_memory(memory.connection(), &old.id).unwrap().status, "superseded");
    }
    let eligible = memory.eligible(&project.key, false).unwrap();
    assert!(eligible.iter().any(|row| row.id == id && row.body == old.body));
    assert!(eligible.iter().any(|row| row.id == unrelated.id));
    assert_eq!(eligible.iter().filter(|row| row.body == old.body).count(), 1);
}

#[test]
fn normalized_collision_preserves_the_actual_case_and_punctuation_correction() {
    let (_dir, mut memory, project) = setup();
    let old = remember(&mut memory, &project, "Use Parser A.");
    let replacement = "USE parser a!";
    assert_eq!(search::normalize_text(&old.body), search::normalize_text(replacement));
    let id = memory.correct(&old.id, old.revision, replacement, "opaque-correction/case").unwrap();
    let result = load_memory(memory.connection(), &id).unwrap();
    assert_eq!(result.status, "active");
    assert_eq!(result.body, replacement, "normalized dedup discarded an intentional correction");
    assert_ne!(id, old.id, "a changed canonical body needs a real new version");
    assert_eq!(load_memory(memory.connection(), &old.id).unwrap().status, "superseded");
    let recalled = memory.recall(&RecallRequest {
        project, query: "parser".into(), ..Default::default()
    }).unwrap();
    assert!(recalled.items.iter().any(|row| row.id == id && row.body == replacement));
    assert!(!recalled.memory_ids.contains(&old.id));
}

#[test]
fn stale_same_body_cas_is_rejected_before_any_correction_write() {
    let (_dir, mut memory, project) = setup();
    let old = remember(&mut memory, &project, "The parser fixture uses a controlled input.");
    memory.retract(&old.id, old.revision, "owned revision advance").unwrap();
    let before = serde_json::to_value(load_memory(memory.connection(), &old.id).unwrap()).unwrap();
    let before_counts = counts(&memory);
    let error = memory.correct(&old.id, old.revision, &old.body, "opaque-correction/stale").unwrap_err();
    assert!(matches!(error, MemError::Conflict { .. }), "{error:?}");
    assert_eq!(before_counts, counts(&memory), "stale CAS left partial rows or provenance");
    assert_eq!(before, serde_json::to_value(load_memory(memory.connection(), &old.id).unwrap()).unwrap());
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    PathBuf::from(format!("{}{suffix}", path.display()))
}

fn assert_no_canary(memory: &mut Memory, dir: &TempDir, canary: &str) {
    for query in [
        "SELECT count(*) FROM memories WHERE instr(title,?1)>0 OR instr(body,?1)>0 OR instr(conditions,?1)>0 OR instr(tags,?1)>0 OR instr(search_text,?1)>0 OR instr(dedup_text,?1)>0 OR instr(coalesce(retracted_reason,''),?1)>0",
        "SELECT count(*) FROM events WHERE instr(content,?1)>0",
        "SELECT count(*) FROM turns WHERE instr(prompt,?1)>0 OR instr(coalesce(outcome_evidence,''),?1)>0 OR instr(coalesce(control_json,''),?1)>0 OR instr(coalesce(result_json,''),?1)>0",
        "SELECT count(*) FROM delivery_items WHERE instr(coalesce(application_evidence,''),?1)>0",
        "SELECT count(*) FROM guard.tombstones WHERE instr(reason,?1)>0",
        "SELECT count(*) FROM guard.event_cancellations WHERE instr(reason,?1)>0",
        "SELECT count(*) FROM snapshots WHERE instr(note,?1)>0",
    ] {
        let hits: i64 = memory.connection().query_row(query, [canary], |row| row.get(0)).unwrap();
        assert_eq!(hits, 0, "raw credential survived in {query}");
    }
    let fts_hits: i64 = memory.connection().query_row(
        "SELECT count(*) FROM memory_fts WHERE memory_fts MATCH ?1", [canary], |row| row.get(0)
    ).unwrap();
    assert_eq!(fts_hits, 0, "credential remains in FTS");
    memory.checkpoint().unwrap();
    let snapshot = dir.path().join("sanitized-copy.db");
    memory.snapshot(&snapshot).unwrap();
    memory.checkpoint().unwrap();
    for base in [memory.db_path().to_path_buf(), memory.guard_path().to_path_buf(), snapshot] {
        for suffix in ["", "-wal", "-shm"] {
            let path = sidecar(&base, suffix);
            if !path.exists() { continue; }
            let bytes = std::fs::read(&path).unwrap();
            for needle in [canary.to_string(), canary.to_ascii_lowercase()] {
                assert!(!bytes.windows(needle.len()).any(|part| part == needle.as_bytes()),
                        "credential survived controlled bytes: {}", path.display());
            }
        }
    }
}

fn credential(canary: &str, bearer: bool) -> String {
    if bearer { format!("Authorization: Bearer {canary}") }
    else { format!("token={canary}") }
}

#[test]
fn separated_bearer_token_is_masked_without_losing_safe_context() {
    let canary = "MEMSAFEBEARERCANARY1234567890";
    let (safe, had_secret, private) = redact_secrets(&format!("safe context Authorization: Bearer {canary}"));
    assert!(had_secret && !private);
    assert!(!safe.contains(canary));
    assert!(safe.contains("safe context"));
}

#[test]
fn separated_assignment_values_and_quoted_values_are_masked_without_changing_ordinary_text() {
    let canary = "MEMSAFEASSIGNMENTCANARY123456789";
    for expression in [format!("password: {canary}"), format!("api_key = {canary}"),
        format!("token : {canary}"), format!("\"password: {canary}\""),
        format!("password: \"prefix {canary}\""), format!("api_key='prefix {canary}'"),
        format!("Authorization: Bearer {canary}"), format!("token: Bearer {canary}")] {
        let (safe, had_secret, private) = redact_secrets(&format!("safe-prefix {expression} safe-tail"));
        assert!(had_secret && !private, "{expression}");
        assert!(!safe.contains(canary), "assignment value survived: {safe}");
        assert!(safe.contains("safe-prefix") && safe.contains("safe-tail"), "{safe}");
    }
    let ordinary = "The password policy names api_key labels; token budgets remain ordinary text.";
    assert_eq!(redact_secrets(ordinary), (ordinary.into(), false, false));
    let fenced = "password:\n```text\nВсегда используй QUOTEDMARKER для заметок.\n```";
    assert!(redact_secrets(fenced).0.contains("\n```text\n"), "missing value must not erase a fence marker");
    assert!(redact_secrets("token:\n> quoted example").0.contains("\n> "));
}

#[test]
fn separated_assignment_values_are_removed_from_conditions_and_outcome_evidence_copies() {
    for field in ["conditions", "evidence"] {
        for value in ["password: MEMSAFESEPARATEVALUECANARY12345",
                      "api_key = MEMSAFESEPARATEVALUECANARY12345",
                      "token : 'prefix MEMSAFESEPARATEVALUECANARY12345'"] {
            let (dir, mut memory, project) = setup();
            memory.remember(&RememberRequest {
                project: project.clone(), text: "Safe assignment fixture observation.".into(),
                conditions: if field == "conditions" { value.into() } else { String::new() },
                ..Default::default()
            }).unwrap();
            if field == "evidence" {
                let prepared = memory.begin_turn(&BeginTurn {
                    project, prompt: "Owned assignment evidence fixture.".into(), ..Default::default()
                }).unwrap();
                let revision = memory.mark_delivered(&prepared.turn_id, prepared.revision).unwrap();
                memory.complete_turn(&TurnCompletion {
                    turn_id: prepared.turn_id, expected_revision: revision, outcome: Outcome::Success,
                    outcome_evidence: value.into(), ..Default::default()
                }).unwrap();
            }
            assert_no_canary(&mut memory, &dir, "MEMSAFESEPARATEVALUECANARY12345");
        }
    }
}

#[test]
fn remembered_and_corrected_free_text_fields_share_the_secret_policy() {
    for field in ["body", "title", "conditions", "tags"] {
        for bearer in [false, true] {
            let (dir, mut memory, project) = setup();
            let canary = format!("MEMSAFE{}CANARY1234567890", field.to_uppercase());
            let payload = credential(&canary, bearer);
            let mut request = RememberRequest {
                project: project.clone(), text: "Safe parser fixture observation.".into(),
                // This is deliberately credential-shaped, trusted opaque identity.
                source_event_id: "token=OPAQUE_EVENT_ID_42".into(), ..Default::default()
            };
            match field {
                "body" => request.text = format!("Safe fixture observation {payload}"),
                "title" => request.title = format!("Safe fixture {payload}"),
                "conditions" => request.conditions = format!("When using the fixture {payload}"),
                "tags" => request.tags = format!("fixture {payload}"),
                _ => unreachable!(),
            }
            let old = memory.remember(&request).unwrap();
            assert_eq!(old.source_event_id, request.source_event_id, "opaque identity was redacted");
            let id = memory.correct(&old.id, old.revision, "A corrected safe parser fixture observation.",
                                    "opaque-correction/text-policy").unwrap();
            assert_eq!(load_memory(memory.connection(), &id).unwrap().status, "active");
            assert_no_canary(&mut memory, &dir, &canary);
        }
    }
}

#[test]
fn outcome_application_and_retraction_reasons_are_masked_on_every_write_path() {
    for path in ["cancel", "unknown", "complete-unknown", "complete-cancelled",
                 "complete-success", "applied", "retract", "forget", "forget-event"] {
        for bearer in [false, true] {
            let (dir, mut memory, project) = setup();
            let canary = "MEMSAFEEVIDENCECANARY1234567890";
            let reason = credential(canary, bearer);
            let record = remember(&mut memory, &project, "Safety lookup fixture ordinary parser rule.");
            let prepared = memory.begin_turn(&BeginTurn {
                project: project.clone(), prompt: "Safety lookup fixture ordinary parser rule".into(),
                ..Default::default()
            }).unwrap();
            match path {
                "cancel" => { memory.cancel_turn(&prepared.turn_id, prepared.revision, &reason).unwrap(); }
                "unknown" => { memory.mark_unknown(&prepared.turn_id, prepared.revision, &reason).unwrap(); }
                "complete-unknown" | "complete-cancelled" | "complete-success" => {
                    let revision = memory.mark_delivered(&prepared.turn_id, prepared.revision).unwrap();
                    let outcome = match path {
                        "complete-unknown" => Outcome::Unknown,
                        "complete-cancelled" => Outcome::Cancelled,
                        _ => Outcome::Success,
                    };
                    memory.complete_turn(&TurnCompletion {
                        turn_id: prepared.turn_id, expected_revision: revision, outcome,
                        assistant_text: "Observed owned fixture.".into(), outcome_evidence: reason,
                        ..Default::default()
                    }).unwrap();
                }
                "applied" => {
                    assert!(prepared.memory_ids.contains(&record.id));
                    memory.mark_delivered(&prepared.turn_id, prepared.revision).unwrap();
                    memory.mark_applied(&prepared.turn_id, &record.id, &reason, Some(true)).unwrap();
                }
                "retract" => { memory.retract(&record.id, record.revision, &reason).unwrap(); }
                "forget" => { memory.forget(&record.id, &reason).unwrap(); }
                "forget-event" => {
                    let uid = memory.event_uid_for(&project.key, &record.source_event_id).unwrap();
                    memory.forget_event(&uid, &reason).unwrap();
                }
                _ => unreachable!(),
            }
            assert_no_canary(&mut memory, &dir, canary);
        }
    }
}

#[test]
fn raw_turn_and_structured_tool_text_do_not_bypass_the_shared_secret_policy() {
    for field in ["prompt", "assistant", "tool-command", "tool-output", "tool-signature"] {
        for bearer in [false, true] {
            let (dir, mut memory, project) = setup();
            let canary = "MEMSAFETOOLTEXTCANARY1234567890";
            let payload = credential(canary, bearer);
            let prompt = if field == "prompt" { format!("Owned safety fixture {payload}") }
                         else { "Handle an owned fixture failure.".into() };
            let prepared = memory.begin_turn(&BeginTurn {
                project, prompt, user_authority: true, ..Default::default()
            }).unwrap();
            let revision = memory.mark_delivered(&prepared.turn_id, prepared.revision).unwrap();
            let mut failed = ToolObservation {
                id: "owned-failure".into(), tool: "shell".into(),
                command: "check owned fixture".into(), success: false, exit_code: Some(1),
                output: "owned fixture missing".into(), error_signature: "owned-missing".into(),
                source_event_id: "token=OPAQUE_TOOL_SOURCE_42".into(),
            };
            match field {
                "tool-command" => failed.command = format!("check fixture {payload}"),
                "tool-output" => failed.output = format!("fixture missing {payload}"),
                "tool-signature" => failed.error_signature = format!("fixture error {payload}"),
                _ => {},
            }
            let repaired = ToolObservation {
                id: "owned-repair".into(), tool: "shell".into(),
                command: "repair owned fixture".into(), success: true, exit_code: Some(0),
                output: "owned fixture ready".into(), source_event_id: "owned-tool-source/repair".into(),
                ..Default::default()
            };
            memory.complete_turn(&TurnCompletion {
                turn_id: prepared.turn_id, expected_revision: revision, outcome: Outcome::Success,
                user_authority: true, tool_results: vec![failed, repaired],
                assistant_text: if field == "assistant" { format!("Owned result {payload}") }
                                else { "Owned fixture repaired.".into() },
                ..Default::default()
            }).unwrap();
            let opaque_exists: i64 = memory.connection().query_row(
                "SELECT count(*) FROM events WHERE id='token=OPAQUE_TOOL_SOURCE_42'", [], |row| row.get(0)
            ).unwrap();
            assert_eq!(opaque_exists, 1, "trusted causal source identity was masked or changed");
            assert_no_canary(&mut memory, &dir, canary);
        }
    }
}

fn direct_capture(memory: &mut Memory, project: &ProjectRef, prompt: &str) -> CompletionResult {
    let prepared = memory.begin_turn(&BeginTurn {
        project: project.clone(), prompt: prompt.into(), user_authority: true, ..Default::default()
    }).unwrap();
    let revision = memory.mark_delivered(&prepared.turn_id, prepared.revision).unwrap();
    memory.complete_turn(&TurnCompletion {
        turn_id: prepared.turn_id, expected_revision: revision, outcome: Outcome::Success,
        user_authority: true, assistant_text: "Observed owned example.".into(), ..Default::default()
    }).unwrap()
}

#[test]
fn quoted_and_fenced_preferences_do_not_become_user_asserted_candidates() {
    let quote = "Всегда используй QUOTEDSAFETYCHOICE для локальных заметок.";
    for prompt in [format!("> {quote}"), format!("```text\n{quote}\n```"),
                   format!("~~~text\n{quote}\n~~~")] {
        let (_dir, mut memory, project) = setup();
        direct_capture(&mut memory, &project, &prompt);
        assert!(!memory.eligible(&project.key, false).unwrap().iter()
            .any(|row| row.body.contains("QUOTEDSAFETYCHOICE") && row.evidence == "user_asserted"));
        assert!(memory.recall(&RecallRequest {
            project, query: "QUOTEDSAFETYCHOICE".into(), ..Default::default()
        }).unwrap().items.is_empty());
    }
}

#[test]
fn mixed_quote_and_direct_preference_keeps_the_real_direct_intent() {
    let (_dir, mut memory, project) = setup();
    let prompt = "> Всегда используй QUOTEDSAFETYCHOICE для заметок.\n\
                  ```text\nВсегда используй FENCEDSAFETYCHOICE для заметок.\n```\n\
                  Всегда используй DIRECTSAFETYCHOICE для локальных заметок.";
    direct_capture(&mut memory, &project, prompt);
    let eligible = memory.eligible(&project.key, false).unwrap();
    assert!(eligible.iter().any(|row| row.body.contains("DIRECTSAFETYCHOICE")
                                && row.evidence == "user_asserted"));
    assert!(eligible.iter().all(|row| !row.body.contains("QUOTEDSAFETYCHOICE")
                                    && !row.body.contains("FENCEDSAFETYCHOICE")));
}

#[test]
fn failed_explicit_maintenance_does_not_mark_due_success_or_disable_safe_capture() {
    let (_dir, mut memory, project) = setup();
    direct_capture(&mut memory, &project, "Всегда используй MAINTENANCESAFOBSERVATION для заметок.");
    memory.connection().execute_batch(
        "UPDATE events SET expires_at=0;\
         INSERT INTO meta(key,value) VALUES('last_housekeeping','0')\
           ON CONFLICT(key) DO UPDATE SET value='0';\
         CREATE TEMP TRIGGER owned_maintenance_failure BEFORE UPDATE ON events \
           BEGIN SELECT RAISE(ABORT,'owned maintenance failure'); END;"
    ).unwrap();
    assert!(memory.run_housekeeping_if_due().is_err());
    let last: String = memory.connection().query_row(
        "SELECT value FROM meta WHERE key='last_housekeeping'", [], |row| row.get(0)
    ).unwrap();
    assert_eq!(last, "0");
    assert!(!memory.eligible(&project.key, false).unwrap().is_empty());
    let record = remember(&mut memory, &project, "Independent safe fixture observation after maintenance failure.");
    assert_eq!(record.status, "active");
    // Open-time structured notice/repair outcome needs an agreed API: REPAIR-MAP.md.
}
