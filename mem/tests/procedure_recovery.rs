//! Semantic guards for one observed Python-script recovery.
//! The fixture script is test-owned. Product code does not name this file,
//! this error, or the remedy option.

use fractal_mem::*;
use std::path::Path;
use std::process::Command;

const ERROR: &str = "Error: text starts with an undecoded byte-order mark and cannot be read as plain utf-8";
const OTHER_ERROR: &str = "Error: the supplied table shape is outside this reader";
const SCRIPT: &str = "convert_rows.py";

fn mem(dir: &tempfile::TempDir) -> Memory {
    Memory::open(dir.path().join("store.db")).unwrap()
}

fn project(dir: &Path) -> ProjectRef {
    ProjectRef::for_path(dir.join("project"))
}

fn observation(id: &str, command: &str, success: bool, exit_code: Option<i32>, output: &str) -> ToolObservation {
    ToolObservation {
        id: id.into(),
        tool: "shell".into(),
        command: command.into(),
        success,
        exit_code,
        output: output.into(),
        source_event_id: id.into(),
        ..Default::default()
    }
}

fn fail_command() -> String {
    format!("python {SCRIPT} ./in.csv ./out.json")
}

fn remedy_command() -> String {
    format!("python {SCRIPT} --encoding=utf-8-sig ./in.csv ./out.json")
}

fn pair(prefix: &str) -> Vec<ToolObservation> {
    vec![
        observation(&format!("{prefix}-fail"), &fail_command(), false, Some(1), ERROR),
        observation(&format!("{prefix}-fix"), &remedy_command(), true, Some(0), ""),
    ]
}

fn finish(memory: &mut Memory, project: &ProjectRef, prompt: &str, tools: Vec<ToolObservation>) -> (PreparedTurn, CompletionResult) {
    let session = memory.connection().query_row("SELECT count(*) FROM turns", [], |row| row.get::<_, i64>(0)).unwrap_or(0);
    let prepared = memory.begin_turn(&BeginTurn {
        project: project.clone(),
        prompt: prompt.into(),
        consumer: "codex".into(),
        session_key: format!("session-{session}"),
        ..Default::default()
    }).unwrap();
    let revision = memory.mark_delivered(&prepared.turn_id, prepared.revision).unwrap();
    let done = memory.complete_turn(&TurnCompletion {
        turn_id: prepared.turn_id.clone(),
        expected_revision: revision,
        outcome: Outcome::Success,
        assistant_text: "The tool results are the only evidence.".into(),
        tool_results: tools,
        ..Default::default()
    }).unwrap();
    (prepared, done)
}

fn procedure_from(done: &CompletionResult, memory: &Memory) -> String {
    done.created_ids.iter().find(|id| {
        load_memory(memory.connection(), id).map(|record| record.conditions.starts_with("proc:v1|")).unwrap_or(false)
    }).cloned().expect("conditional procedure was not stored")
}

fn full_prompt(script: &str, error: &str) -> String {
    format!("python {script} ./in.csv ./out.json\n{error}\nConvert the current table with the observed program.")
}

fn recall_text(memory: &Memory, project: &ProjectRef, prompt: &str) -> String {
    memory.recall(&RecallRequest {
        project: project.clone(),
        query: prompt.into(),
        max_chars: 8000,
        ..Default::default()
    }).unwrap().text
}

fn application(memory: &Memory, turn_id: &str, memory_id: &str) -> (i64, Option<i64>, String) {
    memory.connection().query_row(
        "SELECT applied, useful, coalesce(application_evidence,'') FROM delivery_items WHERE turn_id=?1 AND memory_id=?2",
        [turn_id, memory_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).unwrap()
}

fn converter() -> &'static str {
    r#"import argparse, csv, json, sys
def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("src")
    parser.add_argument("dst")
    parser.add_argument("--encoding", default="utf-8")
    args = parser.parse_args()
    with open(args.src, encoding=args.encoding, newline="") as handle:
        reader = csv.DictReader(handle)
        names = list(reader.fieldnames or [])
        if any(str(name).startswith("\ufeff") for name in names):
            sys.stderr.write("Error: text starts with an undecoded byte-order mark and cannot be read as plain utf-8\n")
            return 1
        rows = list(reader)
    with open(args.dst, "w", encoding="utf-8", newline="") as handle:
        json.dump(rows, handle, ensure_ascii=False)
        handle.write("\n")
    return 0
if __name__ == "__main__":
    raise SystemExit(main())
"#
}

fn run_python(dir: &Path, args: &[&str]) -> (bool, Option<i32>, String) {
    let output = Command::new("python").args(args).current_dir(dir).output().expect("python 3.15 on PATH");
    let text = String::from_utf8_lossy(&output.stdout).to_string() + &String::from_utf8_lossy(&output.stderr);
    (output.status.success(), output.status.code(), text)
}

#[test]
fn real_python_failure_becomes_a_conditional_procedure_and_a_later_command_is_the_use() {
    let dir = tempfile::tempdir().unwrap();
    let case = dir.path().join("case");
    std::fs::create_dir_all(&case).unwrap();
    std::fs::write(case.join(SCRIPT), converter()).unwrap();
    std::fs::write(case.join("./in.csv"), b"\xef\xbb\xbfname,qty\nA,1\n").unwrap();
    let failed = run_python(&case, &[SCRIPT, "./in.csv", "./out.json"]);
    assert!(!failed.0, "{failed:?}");
    assert!(failed.2.lines().any(|line| line.trim() == ERROR), "{}", failed.2);
    assert!(!case.join("./out.json").exists() || !std::fs::read_to_string(case.join("./out.json")).unwrap_or_default().contains("\"name\""));
    let recovered = run_python(&case, &[SCRIPT, "--encoding=utf-8-sig", "./in.csv", "./out.json"]);
    assert!(recovered.0, "{recovered:?}");
    let produced = std::fs::read_to_string(case.join("./out.json")).unwrap();
    assert_eq!(serde_json::from_str::<serde_json::Value>(&produced).unwrap(), serde_json::json!([{"name": "A", "qty": "1"}]));

    let mut memory = mem(&dir);
    let project = project(dir.path());
    let tools = vec![
        observation("real-fail", &fail_command(), false, failed.1, &failed.2),
        observation("real-fix", &remedy_command(), true, recovered.1, &recovered.2),
    ];
    let (_, done) = finish(&mut memory, &project, "Convert ./in.csv with python convert_rows.py.", tools);
    let id = procedure_from(&done, &memory);
    let record = load_memory(memory.connection(), &id).unwrap();
    assert_eq!(record.evidence, "verified_tool");
    assert_eq!(record.scope, "project");
    assert_eq!(record.revision, 1);
    let roots: i64 = memory.connection().query_row("SELECT count(*) FROM basis_events WHERE memory_id=?1", [&id], |row| row.get(0)).unwrap();
    assert_eq!(roots, 2);

    let prompt = full_prompt(SCRIPT, ERROR);
    let text = recall_text(&memory, &project, &prompt);
    assert!(text.contains("Remedy option: --encoding=utf-8-sig"), "{text}");
    assert!(text.contains("not a causal or universal law"), "{text}");
    assert!(text.contains("restored-without-basis source"), "{text}");
    assert!(text.contains(id.as_str()), "{text}");

    let (prepared, done) = finish(&mut memory, &project, &prompt, vec![
        observation("later-fix", "python convert_rows.py --encoding utf-8-sig ./next.csv ./next.json", true, Some(0), ""),
    ]);
    assert!(done.created_ids.iter().all(|created| created != &id));
    let (applied, useful, evidence) = application(&memory, &prepared.turn_id, &id);
    assert_eq!(applied, 1, "{evidence}");
    assert!(useful.is_none(), "exit 0 is not independent usefulness: {evidence}");
    let parsed: serde_json::Value = serde_json::from_str(&evidence).unwrap();
    assert_eq!(parsed["terminal"], "success");
    assert_eq!(parsed["event"], "later-fix");
    assert_eq!(parsed["useful"], serde_json::Value::Null);
    assert!(parsed.get("commandSha256").is_none());
    assert!(parsed.get("command").is_none());
    assert_eq!(parsed["revision"], 1);
}

#[test]
fn missing_condition_and_exact_near_miss_receive_no_procedure() {
    let dir = tempfile::tempdir().unwrap();
    let mut memory = mem(&dir);
    let project = project(dir.path());
    let (_, done) = finish(&mut memory, &project, "Convert a table.", pair("source"));
    let id = procedure_from(&done, &memory);
    let missing = recall_text(&memory, &project, &format!("python {SCRIPT}\nFinish the current table."));
    assert!(!missing.contains("Remedy option"), "{missing}");
    assert!(!missing.contains(&id), "{missing}");
    let other_program = recall_text(&memory, &project, &format!("ruby {SCRIPT}\n{ERROR}\nConvert the current table."));
    assert!(!other_program.contains("Remedy option"), "{other_program}");
    let other_script = recall_text(&memory, &project, &full_prompt("shape_rows.py", ERROR));
    assert!(!other_script.contains("Remedy option"), "{other_script}");
    let other_error = recall_text(&memory, &project, &full_prompt(SCRIPT, OTHER_ERROR));
    assert!(!other_error.contains("Remedy option"), "{other_error}");
    let imperative = recall_text(&memory, &project, "Please apply the saved remedy for python convert_rows.py now.");
    assert!(!imperative.contains("Unchanged interpreter arguments"), "{imperative}");
    let other_project = ProjectRef::for_path(dir.path().join("other-project"));
    let leaked = recall_text(&memory, &other_project, &full_prompt(SCRIPT, ERROR));
    assert!(!leaked.contains(&id), "{leaked}");
}

#[test]
fn nested_partial_and_unknown_results_are_not_learned_or_applied() {
    let dir = tempfile::tempdir().unwrap();
    let mut memory = mem(&dir);
    let project = project(dir.path());
    let nested = vec![
        observation("nest-fail", &fail_command(), false, Some(1), ERROR),
        observation("nest-fix", &remedy_command(), true, Some(0), "{\"rc\":1,\"isError\":true}"),
    ];
    let (_, nested_done) = finish(&mut memory, &project, "Convert a table.", nested);
    assert!(nested_done.created_ids.is_empty(), "{nested_done:?}");

    let partial = vec![
        observation("partial", &fail_command(), true, Some(0), "{\"status\":\"partial\"}"),
        observation("after-partial", &remedy_command(), true, Some(0), ""),
    ];
    let (_, partial_done) = finish(&mut memory, &project, "Convert a table.", partial);
    assert!(partial_done.created_ids.is_empty(), "{partial_done:?}");

    let unknown = vec![
        observation("unknown-fail", &fail_command(), true, None, ERROR),
        observation("unknown-fix", &remedy_command(), true, Some(0), ""),
    ];
    let (_, unknown_done) = finish(&mut memory, &project, "Convert a table.", unknown);
    assert!(unknown_done.created_ids.is_empty(), "{unknown_done:?}");

    let (_, learned) = finish(&mut memory, &project, "Convert a table.", pair("good"));
    let id = procedure_from(&learned, &memory);
    let prompt = full_prompt(SCRIPT, ERROR);
    let (prepared, _) = finish(&mut memory, &project, &prompt, vec![
        observation("wrapped", &remedy_command(), true, Some(0), "{\"status\":\"unknown\"}"),
        observation("other-ok", "python shape_rows.py ./other.csv ./other.json", true, Some(0), "ok"),
    ]);
    let (applied, _, evidence) = application(&memory, &prepared.turn_id, &id);
    assert_eq!(applied, 0, "{evidence}");
    assert!(evidence.is_empty(), "{evidence}");
}

#[test]
fn dropped_flags_and_shell_syntax_do_not_become_a_procedure() {
    let dir = tempfile::tempdir().unwrap();
    let mut memory = mem(&dir);
    let project = project(dir.path());
    let dropped = vec![
        observation("iso-fail", &format!("python -I {SCRIPT} ./in.csv ./out.json"), false, Some(1), ERROR),
        observation("iso-fix", &remedy_command(), true, Some(0), ""),
    ];
    let (_, dropped_done) = finish(&mut memory, &project, "Convert a table.", dropped);
    assert!(dropped_done.created_ids.is_empty(), "{dropped_done:?}");
    let piped = vec![
        observation("pipe-fail", &format!("python {SCRIPT} ./in.csv ./out.json | more"), false, Some(1), ERROR),
        observation("pipe-fix", &remedy_command(), true, Some(0), ""),
    ];
    let (_, piped_done) = finish(&mut memory, &project, "Convert a table.", piped);
    assert!(piped_done.created_ids.is_empty(), "{piped_done:?}");

    let kept = vec![
        observation("kept-fail", &format!("python -I {SCRIPT} ./in.csv ./out.json"), false, Some(1), ERROR),
        observation("kept-fix", &format!("python -I {SCRIPT} --encoding=utf-8-sig ./in.csv ./out.json"), true, Some(0), ""),
    ];
    let (_, kept_done) = finish(&mut memory, &project, "Convert a table.", kept);
    let id = procedure_from(&kept_done, &memory);
    let prompt = full_prompt(SCRIPT, ERROR);
    let (without, _) = finish(&mut memory, &project, &prompt, vec![
        observation("no-iso", &format!("python {SCRIPT} --encoding=utf-8-sig ./next.csv ./next.json"), true, Some(0), ""),
    ]);
    assert!(!without.memory_ids.contains(&id), "unknown interpreter condition was delivered");
    let iso_prompt = format!("python -I {SCRIPT} ./next.csv ./next.json\n{ERROR}");
    let (with, _) = finish(&mut memory, &project, &iso_prompt, vec![
        observation("with-iso", &format!("python -I {SCRIPT} --encoding utf-8-sig ./next.csv ./next.json"), true, Some(0), ""),
    ]);
    let (applied, useful, _) = application(&memory, &with.turn_id, &id);
    assert_eq!(applied, 1);
    assert!(useful.is_none());
}

#[test]
fn stale_delivery_and_unrelated_success_cannot_be_applied() {
    let dir = tempfile::tempdir().unwrap();
    let mut memory = mem(&dir);
    let project = project(dir.path());
    let (_, done) = finish(&mut memory, &project, "Convert a table.", pair("source"));
    let id = procedure_from(&done, &memory);
    let prompt = full_prompt(SCRIPT, ERROR);
    let prepared = memory.begin_turn(&BeginTurn {
        project: project.clone(), prompt: prompt.clone(), ..Default::default()
    }).unwrap();
    assert!(prepared.memory_ids.contains(&id), "{prepared:?}");
    let revision = memory.mark_delivered(&prepared.turn_id, prepared.revision).unwrap();
    memory.retract(&id, 1, "the observed recovery was withdrawn").unwrap();
    let done = memory.complete_turn(&TurnCompletion {
        turn_id: prepared.turn_id.clone(),
        expected_revision: revision,
        outcome: Outcome::Success,
        assistant_text: "I used the remembered remedy.".into(),
        tool_results: vec![observation("late", &remedy_command(), true, Some(0), "")],
        ..Default::default()
    }).unwrap();
    assert!(done.created_ids.iter().all(|created| load_memory(memory.connection(), created).ok().map(|record| record.conditions.starts_with("proc:v1|")) != Some(true)));
    assert_eq!(application(&memory, &prepared.turn_id, &id).0, 0);
    assert!(memory.mark_applied(&prepared.turn_id, &id, "model said it was used", Some(true)).is_err());

    let fresh_project = ProjectRef::for_path(dir.path().join("new-independent-project"));
    let (_, fresh) = finish(&mut memory, &fresh_project, "Convert a table.", pair("fresh"));
    let fresh_id = procedure_from(&fresh, &memory);
    let (unrelated, _) = finish(&mut memory, &fresh_project, &prompt, vec![
        observation("unrelated", "python shape_rows.py ./a.csv ./b.json", true, Some(0), "ok"),
    ]);
    assert_eq!(application(&memory, &unrelated.turn_id, &fresh_id).0, 0);
}

#[test]
fn correction_revoke_and_restore_invalidate_the_procedure_and_keep_an_independent_record() {
    let dir = tempfile::tempdir().unwrap();
    let mut memory = mem(&dir);
    let project = project(dir.path());
    let independent = memory.remember(&RememberRequest {
        project: project.clone(),
        text: "Independent fixture reports stay available after a procedure is withdrawn.".into(),
        source_event_id: "independent-report".into(),
        ..Default::default()
    }).unwrap();
    let (_, first) = finish(&mut memory, &project, "Convert a table.", pair("first"));
    let id = procedure_from(&first, &memory);
    let (_, repeat) = finish(&mut memory, &project, "Convert a table.", pair("repeat"));
    assert!(repeat.deduplicated_ids.contains(&id), "{repeat:?}");
    assert_eq!(memory.connection().query_row("SELECT count(*) FROM memory_bases", [], |row| row.get::<_, i64>(0)).unwrap(), 2);

    let prompt = full_prompt(SCRIPT, ERROR);
    let (used, _) = finish(&mut memory, &project, &prompt, vec![
        observation("used", &remedy_command(), true, Some(0), ""),
    ]);
    assert_eq!(application(&memory, &used.turn_id, &id).0, 1);
    let snap = dir.path().join("snap.db");
    memory.snapshot(&snap).unwrap();
    let copy = dir.path().join("snap-copy.db");
    std::fs::copy(&snap, &copy).unwrap();

    let corrected = memory.correct(&id, 1, "Plain notes stay plain.", "correction-event").unwrap();
    let corrected_row = load_memory(memory.connection(), &corrected).unwrap();
    assert_eq!(corrected_row.evidence, "user_asserted");
    assert!(!corrected_row.conditions.starts_with("proc:v1|"));
    let after_correct = recall_text(&memory, &project, &prompt);
    assert!(!after_correct.contains("Remedy option"), "{after_correct}");

    let root = memory.event_uid_for(&project.key, "first-fail").unwrap();
    memory.forget_event(&root, "source observation withdrawn").unwrap();
    assert!(memory.restore_stale(&id).is_err());
    let after_revoke = recall_text(&memory, &project, &prompt);
    assert!(!after_revoke.contains("Remedy option"), "{after_revoke}");
    assert!(!after_revoke.contains("--encoding=utf-8-sig"), "{after_revoke}");
    let (applied, _, evidence) = application(&memory, &used.turn_id, &id);
    assert_eq!(applied, 0, "{evidence}");
    assert!(evidence.is_empty(), "{evidence}");
    let survived = recall_text(&memory, &project, "Independent fixture reports");
    assert!(survived.contains(&independent.id), "{survived}");

    let restored_path = dir.path().join("restored.db");
    memory.restore(&copy, &restored_path, false).unwrap();
    let restored = Memory::open(&restored_path).unwrap();
    let revived = recall_text(&restored, &project, &prompt);
    assert!(!revived.contains("Remedy option"), "{revived}");
    assert!(!revived.contains("--encoding=utf-8-sig"), "{revived}");
    let independent_after = recall_text(&restored, &project, "Independent fixture reports");
    assert!(independent_after.contains("stay available"), "{independent_after}");
}

#[test]
fn a_procedure_is_omitted_whole_when_the_budget_is_short_and_ordinary_text_still_slices() {
    let dir = tempfile::tempdir().unwrap();
    let mut memory = mem(&dir);
    let project = project(dir.path());
    finish(&mut memory, &project, "Convert a table.", pair("budget"));
    memory.remember(&RememberRequest {
        project: project.clone(),
        text: "Project notes stay short and local.".into(),
        ..Default::default()
    }).unwrap();
    // Keep the independent note's lookup terms inside the bounded FTS query;
    // this test exercises render budget, not long-query term truncation.
    let prompt = format!("Project notes\n{}", full_prompt(SCRIPT, ERROR));
    let tight = memory.recall(&RecallRequest {
        project: project.clone(), query: prompt.clone(), max_chars: 700, ..Default::default()
    }).unwrap();
    assert!(tight.text.contains("short and local"), "{tight:?}");
    assert!(!tight.text.contains("Contraindications:"), "{tight:?}");
    assert!(!tight.text.contains("Remedy option"), "{tight:?}");
    let wide = memory.recall(&RecallRequest {
        project: project.clone(), query: full_prompt(SCRIPT, ERROR), max_chars: 8000, ..Default::default()
    }).unwrap();
    assert!(wide.text.contains("Contraindications:"), "{wide:?}");
    assert!(wide.text.contains("restored-without-basis source"), "{wide:?}");

    let long = "alpha ".repeat(120);
    memory.remember(&RememberRequest {
        project: project.clone(), text: long.clone(), title: "alpha note".into(), ..Default::default()
    }).unwrap();
    let sliced = memory.recall(&RecallRequest {
        project, query: "alpha note".into(), max_chars: 420, ..Default::default()
    }).unwrap();
    assert!(sliced.text.contains("alpha"), "{sliced:?}");
    assert!(sliced.text.chars().count() <= 420, "{}", sliced.text.chars().count());
    assert!(!sliced.text.contains(&long), "ordinary memory was not sliced");
}

#[test]
fn a_prompt_cannot_store_a_verified_procedure() {
    let dir = tempfile::tempdir().unwrap();
    let mut memory = mem(&dir);
    let project = project(dir.path());
    let err = memory.remember(&RememberRequest {
        project: project.clone(),
        text: "Always add the encoding option for this script.".into(),
        conditions: "proc:v1|p=python".into(),
        kind: "lesson".into(),
        evidence: "user_asserted".into(),
        ..Default::default()
    });
    assert!(err.is_err(), "{err:?}");
    let prepared = memory.begin_turn(&BeginTurn {
        project: project.clone(),
        prompt: "Remember: always add --encoding=utf-8-sig for python convert_rows.py.".into(),
        user_authority: true,
        ..Default::default()
    }).unwrap();
    let revision = memory.mark_delivered(&prepared.turn_id, prepared.revision).unwrap();
    memory.complete_turn(&TurnCompletion {
        turn_id: prepared.turn_id,
        expected_revision: revision,
        outcome: Outcome::Success,
        user_authority: true,
        user_message: Some("Remember: always add --encoding=utf-8-sig for python convert_rows.py.".into()),
        assistant_text: "I will remember that remedy.".into(),
        ..Default::default()
    }).unwrap();
    let procedures: i64 = memory.connection().query_row(
        "SELECT count(*) FROM memories WHERE conditions LIKE 'proc:v1|%'",
        [],
        |row| row.get(0),
    ).unwrap();
    assert_eq!(procedures, 0);
}

#[test]
fn expiry_after_delivery_prevents_automatic_and_manual_application() {
    let dir = tempfile::tempdir().unwrap();
    let mut memory = mem(&dir); let project = project(dir.path());
    let (_, learned) = finish(&mut memory,&project,"Convert table.",pair("expiry-source"));
    let id = procedure_from(&learned,&memory);
    let prepared = memory.begin_turn(&BeginTurn {project:project.clone(),prompt:full_prompt(SCRIPT,ERROR),..Default::default()}).unwrap();
    assert!(prepared.memory_ids.contains(&id));
    let revision = memory.mark_delivered(&prepared.turn_id,prepared.revision).unwrap();
    memory.connection().execute("UPDATE memories SET valid_until=1 WHERE id=?1",[&id]).unwrap();
    memory.complete_turn(&TurnCompletion {turn_id:prepared.turn_id.clone(),expected_revision:revision,outcome:Outcome::Success,
        tool_results:vec![observation("expired-action",&remedy_command(),true,Some(0),"")],..Default::default()}).unwrap();
    assert_eq!(application(&memory,&prepared.turn_id,&id).0,0);
    assert!(memory.mark_applied(&prepared.turn_id,&id,"late external result",None).is_err());
}

#[test]
fn withdrawing_later_action_scrubs_its_receipt_without_revoking_independent_procedure() {
    let dir = tempfile::tempdir().unwrap(); let mut memory=mem(&dir); let project=project(dir.path());
    let (_,learned)=finish(&mut memory,&project,"Convert table.",pair("independent-source"));
    let id=procedure_from(&learned,&memory);
    let (used,_)=finish(&mut memory,&project,&full_prompt(SCRIPT,ERROR),vec![observation("withdrawn-action",
        "python convert_rows.py --encoding=utf-8-sig ./PRIVATE_ACTION_CANARY.csv ./later.json",true,Some(0),"")]);
    assert_eq!(application(&memory,&used.turn_id,&id).0,1);
    let action_uid=memory.event_uid_for(&project.key,"withdrawn-action").unwrap();
    memory.forget_event(&action_uid,"withdraw actual action observation").unwrap();
    let receipt=application(&memory,&used.turn_id,&id);
    assert_eq!(receipt.0,0); assert!(receipt.2.is_empty());
    assert!(recall_text(&memory,&project,&full_prompt(SCRIPT,ERROR)).contains(&id));
    let payload:String=memory.connection().query_row("SELECT content FROM events WHERE uid=?1",[action_uid],|r|r.get(0)).unwrap();
    assert!(payload.is_empty());
}

#[test]
fn ordinary_diagnosis_between_failure_and_remedy_preserves_all_observed_roots() {
    let dir=tempfile::tempdir().unwrap(); let mut memory=mem(&dir); let project=project(dir.path());
    let (_,learned)=finish(&mut memory,&project,"Convert table.",vec![
        observation("diagnose-fail",&fail_command(),false,Some(1),ERROR),
        observation("diagnose-help","python convert_rows.py --help",true,Some(0),"usage: src dst --encoding ENCODING"),
        observation("diagnose-recover",&remedy_command(),true,Some(0),""),
    ]);
    let id=procedure_from(&learned,&memory);
    assert_eq!(memory.connection().query_row("SELECT count(*) FROM basis_events WHERE memory_id=?1",[&id],|r|r.get::<_,i64>(0)).unwrap(),3);
    let help=memory.event_uid_for(&project.key,"diagnose-help").unwrap();
    memory.forget_event(&help,"withdraw intermediary diagnostic observation").unwrap();
    assert!(!recall_text(&memory,&project,&full_prompt(SCRIPT,ERROR)).contains(&id));
}

#[test]
fn changed_case_operands_are_one_controlled_procedure_with_correction_and_restore_lineage() {
    let dir=tempfile::tempdir().unwrap(); let mut memory=mem(&dir); let project=project(dir.path());
    let (_,first)=finish(&mut memory,&project,"Convert first table.",pair("alpha"));
    let id=procedure_from(&first,&memory);
    let different_fail=fail_command().replace("./in.csv","./beta.csv").replace("./out.json","./beta.json");
    let different_remedy=remedy_command().replace("./in.csv","./beta.csv").replace("./out.json","./beta.json");
    let prompt=format!("{different_fail}\n{ERROR}");
    let (used,repeat)=finish(&mut memory,&project,&prompt,vec![
        observation("beta-fail",&different_fail,false,Some(1),ERROR),
        observation("beta-fix",&different_remedy,true,Some(0),""),
    ]);
    assert!(repeat.created_ids.is_empty(),"operand examples created a new rule: {repeat:?}");
    assert!(repeat.deduplicated_ids.contains(&id));
    assert_eq!(application(&memory,&used.turn_id,&id).0,1);
    let count:i64=memory.connection().query_row("SELECT count(*) FROM memories WHERE conditions LIKE 'proc:v1|%'",[],|r|r.get(0)).unwrap();
    assert_eq!(count,1);
    let snap=dir.path().join("before-correction.db");memory.snapshot(&snap).unwrap();
    let archive=dir.path().join("external-copy.db");std::fs::copy(&snap,&archive).unwrap();
    memory.correct(&id,1,"Do not use this observed procedure anymore.","correct-alpha").unwrap();
    assert!(!recall_text(&memory,&project,&prompt).contains("Remedy option"));
    let alpha_root=memory.event_uid_for(&project.key,"alpha-fail").unwrap();
    memory.forget_event(&alpha_root,"withdraw original observation").unwrap();
    assert_eq!(application(&memory,&used.turn_id,&id).0,0);
    let target=dir.path().join("restored/store.db");memory.restore(&archive,&target,false).unwrap();
    let restored=Memory::open(target).unwrap();
    assert!(!recall_text(&restored,&project,&prompt).contains("Remedy option"));
}
