use fractal_mem::*;
use fractal_mem::lifecycle::contains_bytes;
use rusqlite::Connection;
use std::path::Path;
use tempfile::TempDir;

fn setup() -> (TempDir, Memory, ProjectRef) {
    let dir = TempDir::new().unwrap();
    let m = Memory::open(dir.path().join("store.db")).unwrap();
    let p = ProjectRef::with_key("controlled-project", dir.path().join("project"), "test");
    (dir,m,p)
}

fn tools(prefix: &str, marker: &str) -> Vec<ToolObservation> {
    vec![
        ToolObservation { id: "fail".into(), tool: "shell".into(), command: "check fixture".into(), success: false, exit_code: Some(1), output: "fixture missing".into(), error_signature: "fixture-missing".into(), source_event_id: format!("{prefix}/failed") },
        ToolObservation { id: "later".into(), tool: "shell".into(), command: format!("echo {marker}"), success: true, exit_code: Some(0), output: marker.into(), source_event_id: format!("{prefix}/later"), ..Default::default() },
    ]
}

fn run(m: &mut Memory, p: &ProjectRef, observations: Vec<ToolObservation>) -> (PreparedTurn, TurnCompletion, CompletionResult) {
    let b = m.begin_turn(&BeginTurn {project:p.clone(),prompt:"handle fixture failure".into(),..Default::default()}).unwrap();
    let rev = m.mark_delivered(&b.turn_id,b.revision).unwrap();
    let req = TurnCompletion {turn_id:b.turn_id.clone(),expected_revision:rev,outcome:Outcome::Success,tool_results:observations,assistant_text:"observed tools".into(),..Default::default()};
    let done = m.complete_turn(&req).unwrap();
    (b,req,done)
}

fn no_payload(m: &Memory, marker: &str) {
    let c = m.connection();
    for sql in ["SELECT count(*) FROM events WHERE content LIKE ?1", "SELECT count(*) FROM turns WHERE prompt LIKE ?1 OR outcome_evidence LIKE ?1", "SELECT count(*) FROM memories WHERE body LIKE ?1 OR title LIKE ?1 OR search_text LIKE ?1"] {
        assert_eq!(c.query_row(sql,[format!("%{marker}%")],|r|r.get::<_,i64>(0)).unwrap(),0,"{sql}");
    }
    assert_eq!(c.query_row("SELECT count(*) FROM memory_fts WHERE memory_fts MATCH ?1",[marker],|r|r.get::<_,i64>(0)).unwrap(),0);
    for suffix in ["","-wal","-shm"] {
        let path = format!("{}{suffix}",m.db_path().display());
        if Path::new(&path).exists() { assert!(!contains_bytes(Path::new(&path),marker.as_bytes()).unwrap(),"marker survived in {path}"); }
    }
}

#[test]
fn either_required_tool_root_revokes_and_physically_scrubs_the_sequence() {
    for root in ["failed","later"] {
        let (_dir,mut m,p) = setup();
        let marker = "SOLREQUIREDROOTCANARY777";
        let independent = m.remember(&RememberRequest {project:p.clone(),text:"Fixture reports are stored as JSON.".into(),source_event_id:"unrelated".into(),..Default::default()}).unwrap();
        let (_,req,done) = run(&mut m,&p,tools("first",marker));
        let lesson = done.created_ids.first().unwrap();
        let roots: i64 = m.connection().query_row("SELECT count(*) FROM basis_events WHERE memory_id=?1",[lesson],|r|r.get(0)).unwrap();
        assert_eq!(roots,2);
        let uid = m.event_uid_for(&p.key,&format!("first/{root}")).unwrap();
        let report = m.forget_event(&uid,"controlled source withdrawal").unwrap();
        assert!(report.engine_physical_commit,"{report:?}");
        let active = m.eligible(&p.key,false).unwrap();
        assert!(!active.iter().any(|v|v.id == *lesson));
        assert!(active.iter().any(|v|v.id == independent.id));
        assert!(m.recall(&RecallRequest {project:p.clone(),query:marker.into(),max_items:1,..Default::default()}).unwrap().items.is_empty());
        assert!(m.restore_stale(lesson).is_err());
        assert!(m.complete_turn(&req).unwrap().replayed);
        assert!(m.remember(&RememberRequest {project:p.clone(),text:marker.into(),source_event_id:format!("first/{root}"),..Default::default()}).is_err());
        no_payload(&m,marker);
    }
}

#[test]
fn cancellation_before_late_completion_blocks_both_memory_and_raw_echo() {
    let (_dir,mut m,p) = setup();
    let marker = "SOLLATECANARY888";
    let b = m.begin_turn(&BeginTurn {project:p.clone(),prompt:"handle fixture".into(),..Default::default()}).unwrap();
    let rev = m.mark_delivered(&b.turn_id,1).unwrap();
    let uid = m.event_uid_for(&p.key,"late/later").unwrap();
    m.forget_event(&uid,"cancelled before result").unwrap();
    let done = m.complete_turn(&TurnCompletion {turn_id:b.turn_id,expected_revision:rev,outcome:Outcome::Success,tool_results:tools("late",marker),assistant_text:marker.into(),outcome_evidence:marker.into(),..Default::default()}).unwrap();
    assert!(done.created_ids.is_empty());
    m.checkpoint().unwrap();
    no_payload(&m,marker);
}

#[test]
fn automatic_repeat_is_a_controlled_copy_and_not_an_independent_basis() {
    let (_dir,mut m,p) = setup();
    let marker = "SOLREPEATCANARY999";
    let (_,_,first) = run(&mut m,&p,tools("first",marker));
    let (_,second_request,second) = run(&mut m,&p,tools("repeat",marker));
    assert_eq!(first.created_ids,second.deduplicated_ids);
    assert_eq!(m.connection().query_row("SELECT count(*) FROM memory_bases",[],|r|r.get::<_,i64>(0)).unwrap(),1);
    assert_eq!(m.connection().query_row("SELECT count(*) FROM memory_occurrences",[],|r|r.get::<_,i64>(0)).unwrap(),4);
    let root = m.event_uid_for(&p.key,"first/later").unwrap();
    m.forget_event(&root,"first observation withdrawn").unwrap();
    assert!(m.eligible(&p.key,false).unwrap().is_empty());
    assert!(m.complete_turn(&second_request).unwrap().replayed);
    let repeat = m.event_uid_for(&p.key,"repeat/later").unwrap();
    assert_eq!(m.connection().query_row("SELECT count(*) FROM guard.event_cancellations WHERE event_uid=?1",[repeat],|r|r.get::<_,i64>(0)).unwrap(),1);
    no_payload(&m,marker);
}

#[test]
fn stable_tool_event_replay_cannot_leave_an_unlinked_raw_turn_copy() {
    let (_dir,mut m,p) = setup();
    let marker = "SOLSTABLEREPLAYCANARY666";
    run(&mut m,&p,tools("same",marker));
    let b = m.begin_turn(&BeginTurn {project:p.clone(),prompt:format!("Repeat observation {marker}"),..Default::default()}).unwrap();
    let rev = m.mark_delivered(&b.turn_id,1).unwrap();
    m.complete_turn(&TurnCompletion {turn_id:b.turn_id,expected_revision:rev,outcome:Outcome::Success,tool_results:tools("same",marker),assistant_text:marker.into(),..Default::default()}).unwrap();
    let root = m.event_uid_for(&p.key,"same/later").unwrap();
    m.forget_event(&root,"source withdrawn").unwrap();
    no_payload(&m,marker);
}

#[test]
fn unconfirmed_native_start_records_unknown_without_delivery_or_claim_capture() {
    let (_dir,mut m,p) = setup();
    m.remember(&RememberRequest {project:p.clone(),text:"Independent fixture observation.".into(),..Default::default()}).unwrap();
    let mut host = HostSession::new(m,p,"s","controlled");
    assert!(host.prepare("Проект использует UNCONFIRMEDCLAIM777.\nfixture observation").unwrap().is_some());
    let id = host.pending_turn_id().unwrap().to_string();
    host.assistant("success claimed without start acknowledgement");
    for tool in tools("unconfirmed","SHOULDNOTBECAPTURED") { host.tool(tool); }
    let result = host.finish(Outcome::Unknown,"RPC disconnected before acknowledgement").unwrap().unwrap();
    assert_eq!(result.state,"unknown");
    assert_eq!(result.delivery_state,"unconfirmed");
    assert!(result.created_ids.is_empty());
    let row: (String,Option<i64>) = host.memory().connection().query_row("SELECT state,delivered_at FROM turns WHERE id=?1",[id],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
    assert_eq!(row,("unknown".into(),None));
    assert_eq!(host.memory().connection().query_row("SELECT count(*) FROM memories",[],|r|r.get::<_,i64>(0)).unwrap(),1);
    assert_eq!(host.memory().connection().query_row("SELECT count(*) FROM events",[],|r|r.get::<_,i64>(0)).unwrap(),0);
    assert_eq!(host.memory().connection().query_row("SELECT coalesce(sum(delivered),0) FROM delivery_items",[],|r|r.get::<_,i64>(0)).unwrap(),0);
    assert_eq!(host.memory().connection().query_row("SELECT count(*) FROM delivery_items",[],|r|r.get::<_,i64>(0)).unwrap(),1);
}

#[test]
fn an_explicit_alternative_basis_survives_and_transitive_joint_roots_still_revoke() {
    let (_dir,mut m,p) = setup();
    let source = |event: &str, text: &str| RememberRequest {project:p.clone(),source_event_id:event.into(),text:text.into(),..Default::default()};
    let a = m.remember(&source("source-a","Build A was independently checked.")).unwrap();
    let b = m.remember(&source("source-b","Build B was independently checked.")).unwrap();
    let req = source("derive-a","Use the checked local build.");
    let result = m.remember_derived(&a.id,&req).unwrap();
    let alt = m.remember_derived(&b.id,&RememberRequest {source_event_id:"derive-b".into(),..req}).unwrap();
    assert_eq!(result.id,alt.id);
    let child = m.remember_derived(&result.id,&source("child","Run the checked local build for this fixture.")).unwrap();
    assert_eq!(m.connection().query_row("SELECT count(*) FROM memory_bases WHERE memory_id=?1",[&result.id],|r|r.get::<_,i64>(0)).unwrap(),2);
    m.forget(&a.id,"withdraw A only").unwrap();
    let active = m.eligible(&p.key,false).unwrap();
    assert!(active.iter().any(|v|v.id == result.id));
    assert!(active.iter().any(|v|v.id == child.id));
    m.forget(&b.id,"withdraw last independent check").unwrap();
    let active = m.eligible(&p.key,false).unwrap();
    assert!(!active.iter().any(|v|v.id == result.id || v.id == child.id));
    assert!(load_memory(m.connection(),&result.id).unwrap().body.is_empty());
    assert!(load_memory(m.connection(),&child.id).unwrap().body.is_empty());
}

#[test]
fn forgetting_a_derived_assertion_preserves_its_independent_evidence_ancestors() {
    let (_dir,mut m,p) = setup();
    let evidence = m.remember(&RememberRequest {project:p.clone(),text:"Independent evidence: fixture build was checked.".into(),source_event_id:"original-check".into(),..Default::default()}).unwrap();
    let derived = m.remember_derived(&evidence.id,&RememberRequest {project:p.clone(),text:"SOLFORGOTTENDERIVEDCANARY111".into(),source_event_id:"derive-result".into(),..Default::default()}).unwrap();
    let child = m.remember_derived(&derived.id,&RememberRequest {project:p.clone(),text:"Dependent SOLFORGOTTENDERIVEDCANARY111 assertion.".into(),..Default::default()}).unwrap();
    m.forget(&derived.id,"forget assertion, retain evidence").unwrap();
    let eligible = m.eligible(&p.key,false).unwrap();
    assert!(eligible.iter().any(|v|v.id == evidence.id));
    assert!(!eligible.iter().any(|v|v.id == child.id));
    no_payload(&m,"SOLFORGOTTENDERIVEDCANARY111");
}

#[test]
fn trusted_independent_observation_is_explicit_and_model_echo_cannot_create_one() {
    let (_dir,mut m,p) = setup();
    let req = RememberRequest {project:p.clone(),text:"Independent measurement: fixture is ready.".into(),source_event_id:"measure-a".into(),evidence:"verified_tool".into(),..Default::default()};
    let a = m.remember(&req).unwrap();
    let b = m.remember_independent(&RememberRequest {source_event_id:"measure-b".into(),..req.clone()}).unwrap();
    assert_eq!(a.id,b.id);
    assert!(m.remember_independent(&RememberRequest {source_event_id:"model-echo".into(),evidence:"model_asserted".into(),..req}).is_err());
    let root = m.event_uid_for(&p.key,"measure-a").unwrap();
    m.forget_event(&root,"first measurement withdrawn").unwrap();
    assert!(m.eligible(&p.key,false).unwrap().iter().any(|v|v.id == a.id));
    let root = m.event_uid_for(&p.key,"measure-b").unwrap();
    m.forget_event(&root,"last measurement withdrawn").unwrap();
    assert!(m.eligible(&p.key,false).unwrap().is_empty());
}

#[test]
fn trusted_forget_runs_before_recall_and_restore_scrubs_raw_fts_and_file_bytes() {
    let (dir,m,p) = setup();
    let marker = "SOLCONTROLRESTORECANARY555";
    let fact = format!("Проект использует {marker}.");
    let mut host = HostSession::new(m,p.clone(),"session","controlled");
    host.prepare(&fact).unwrap(); host.started().unwrap(); host.assistant(marker);
    let created = host.finish(Outcome::Success,"observed").unwrap().unwrap();
    assert_eq!(created.created_ids.len(),1);
    let registered = dir.path().join("registered.db");
    host.memory_mut().snapshot(&registered).unwrap();
    let external = dir.path().join("retained.db");
    std::fs::copy(&registered,&external).unwrap();
    let external_before = std::fs::read(&external).unwrap();
    let prepared = host.prepare(&format!("Забудь: {fact}")).unwrap();
    assert!(prepared.is_none(),"old fact was delivered after the control");
    let controls = host.take_controls().unwrap();
    assert_eq!(controls.forgotten_ids,created.created_ids);
    assert!(controls.forget_reports[0].engine_physical_commit);
    assert!(host.take_controls().is_none());
    host.started().unwrap(); host.assistant(&format!("Forgot {marker}"));
    for t in tools("control-echo",marker) { host.tool(t); }
    let done = host.finish(Outcome::Success,marker).unwrap().unwrap();
    assert!(done.created_ids.is_empty());
    host.memory().checkpoint().unwrap();
    no_payload(host.memory(),marker);
    let target = dir.path().join("restored/store.db");
    host.memory_mut().restore(&external,&target,false).unwrap();
    let restored = Memory::open(&target).unwrap();
    no_payload(&restored,marker);
    assert!(restored.eligible(&p.key,false).unwrap().is_empty());
    assert_eq!(std::fs::read(&external).unwrap(),external_before,"external input archive was modified");
    for entry in std::fs::read_dir(target.parent().unwrap()).unwrap() {
        let path = entry.unwrap().path();
        assert!(!path.file_name().unwrap().to_string_lossy().contains("-private"));
    }
}

#[test]
fn correction_and_do_not_use_apply_before_delivery_but_quoted_or_untrusted_text_does_not() {
    let (_dir,mut m,p) = setup();
    let old = m.remember(&RememberRequest {project:p.clone(),text:"For parser fixtures use alpha.".into(),..Default::default()}).unwrap();
    let quoted = m.begin_turn(&BeginTurn {project:p.clone(),user_authority:true,prompt:format!("Quoted example:\n```text\nЗабудь: {}\n```\n> Не используй: {}",old.id,old.id),..Default::default()}).unwrap();
    assert!(quoted.controls.is_none());
    let untrusted = m.begin_turn(&BeginTurn {project:p.clone(),prompt:format!("Забудь: {}",old.id),..Default::default()}).unwrap();
    assert!(untrusted.controls.is_none());
    assert!(m.eligible(&p.key,false).unwrap().iter().any(|v|v.id == old.id));
    let corrected = m.begin_turn(&BeginTurn {project:p.clone(),prompt:format!("Исправь: {}: For parser fixtures use beta.",old.id),user_authority:true,..Default::default()}).unwrap();
    let controls = corrected.controls.unwrap();
    assert_eq!(controls.corrected_ids.len(),1);
    assert!(!corrected.memory_ids.contains(&old.id));
    assert!(corrected.memory_ids.contains(&controls.corrected_ids[0]));
    let revoked = m.begin_turn(&BeginTurn {project:p.clone(),prompt:format!("Не используй: {}\nparser beta",controls.corrected_ids[0]),user_authority:true,..Default::default()}).unwrap();
    assert_eq!(revoked.controls.unwrap().retracted_ids,controls.corrected_ids);
    assert!(revoked.memory_ids.is_empty());
}

#[test]
fn guard_blocks_top_k_even_if_physical_sanitization_failed() {
    let (_dir,mut m,p) = setup();
    let (_,_,done) = run(&mut m,&p,tools("guard","SOLTOPKCANARY444"));
    let independent = m.remember(&RememberRequest {project:p.clone(),text:"Observed fixture reports use JSON.".into(),..Default::default()}).unwrap();
    let uid = m.event_uid_for(&p.key,"guard/later").unwrap();
    m.set_test_failpoint(Some("forget_after_guard"));
    assert!(m.forget_event(&uid,"controlled failure").unwrap_err().to_string().contains("guard committed"));
    m.set_test_failpoint(None);
    assert!(!m.eligible(&p.key,false).unwrap().iter().any(|v|done.created_ids.contains(&v.id)));
    let block = m.recall(&RecallRequest {project:p.clone(),query:"Observed fixture".into(),max_items:1,..Default::default()}).unwrap();
    assert_eq!(block.memory_ids,vec![independent.id]);
    m.forget_event(&uid,"retry").unwrap();
    no_payload(&m,"SOLTOPKCANARY444");
}

#[test]
fn busy_checkpoint_and_uninspectable_registered_copy_are_reported_as_pending() {
    let (dir,mut m,p) = setup();
    let a = m.remember(&RememberRequest {project:p.clone(),text:"SOLBUSYCANARY333".into(),..Default::default()}).unwrap();
    let reader = Connection::open(m.db_path()).unwrap();
    reader.execute_batch("BEGIN; SELECT * FROM memories;").unwrap();
    m.set_busy_timeout(1).unwrap();
    let report = m.forget(&a.id,"controlled busy reader").unwrap();
    assert!(report.checkpoint_busy && !report.engine_physical_commit,"{report:?}");
    reader.execute_batch("COMMIT").unwrap(); drop(reader);
    assert!(m.forget(&a.id,"retry physical completion").unwrap().engine_physical_commit);
    no_payload(&m,"SOLBUSYCANARY333");
    let b = m.remember(&RememberRequest {project:p,text:"Copy membership fixture.".into(),..Default::default()}).unwrap();
    let snap = dir.path().join("uninspectable.db"); m.snapshot(&snap).unwrap();
    std::fs::write(&snap,b"controlled uninspectable snapshot").unwrap();
    let report = m.forget(&b.id,"controlled broken copy").unwrap();
    assert!(!report.engine_physical_commit);
    assert_eq!(report.snapshots_pending,vec![snap.to_string_lossy().to_string()]);
    std::fs::remove_file(&snap).unwrap();
    assert!(m.forget(&b.id,"copy removed; retry").unwrap().engine_physical_commit);
}

#[test]
fn a_sanitized_snapshot_without_the_later_target_is_preserved() {
    let (dir,mut m,p) = setup();
    let (_,_,done) = run(&mut m,&p,tools("first","SOLSANITIZEDSNAPSHOTCANARY101"));
    m.forget(&done.created_ids[0],"first withdrawal").unwrap();
    let clean = dir.path().join("sanitized-before-new-memory.db");
    m.snapshot(&clean).unwrap();
    let later = m.remember(&RememberRequest {project:p,text:"A separate later observation.".into(),..Default::default()}).unwrap();
    let report = m.forget(&later.id,"unrelated later target").unwrap();
    assert!(report.engine_physical_commit);
    assert!(clean.exists(),"an already sanitized independent copy was removed");
}

#[test]
fn failed_restore_never_publishes_raw_target_or_clobbers_existing_file() {
    let (dir,mut m,p) = setup();
    let a = m.remember(&RememberRequest {project:p,text:"SOLUNPUBLISHEDCANARY222".into(),..Default::default()}).unwrap();
    let snap = dir.path().join("before.db"); m.snapshot(&snap).unwrap();
    let external = dir.path().join("external.db"); std::fs::copy(&snap,&external).unwrap();
    m.forget(&a.id,"withdraw").unwrap();
    let target = dir.path().join("failed/store.db");
    m.set_test_failpoint(Some("restore_after_sanitize"));
    assert!(m.restore(&external,&target,false).is_err());
    assert!(!target.exists());
    for entry in std::fs::read_dir(target.parent().unwrap()).unwrap() {
        let path = entry.unwrap().path();
        assert!(!contains_bytes(&path,b"SOLUNPUBLISHEDCANARY222").unwrap());
    }
    m.set_test_failpoint(None);
    std::fs::write(&target,b"existing target sentinel").unwrap();
    assert!(m.restore(&external,&target,true).is_err());
    assert_eq!(std::fs::read(&target).unwrap(),b"existing target sentinel");
}

fn downgrade_fixture(path: &Path) {
    let c = Connection::open(path).unwrap();
    c.execute_batch("PRAGMA foreign_keys=OFF; DROP TABLE memory_occurrences; DROP TABLE basis_events; DROP TABLE basis_memories; DROP TABLE memory_bases;
        DROP INDEX idx_memories_dedup; ALTER TABLE memories DROP COLUMN dedup_text;
        ALTER TABLE turns DROP COLUMN user_event_uid; ALTER TABLE turns DROP COLUMN user_authority;
        ALTER TABLE turns DROP COLUMN global_allowed; ALTER TABLE turns DROP COLUMN capture_suppressed; ALTER TABLE turns DROP COLUMN control_json;
        PRAGMA user_version=1;").unwrap();
}

#[test]
fn v1_migration_is_atomic_and_does_not_invent_lost_tool_provenance() {
    let (dir,mut m,p) = setup();
    m.remember(&RememberRequest {project:p.clone(),text:"Known standalone v1 fact.".into(),..Default::default()}).unwrap();
    run(&mut m,&p,tools("v1","legacy-sequence"));
    let db = m.db_path().to_path_buf(); drop(m); downgrade_fixture(&db);
    let archive = dir.path().join("v1-archive.db"); std::fs::copy(&db,&archive).unwrap();
    let bytes = std::fs::read(&db).unwrap();
    assert!(matches!(Memory::open(&db),Err(MemError::Incompatible(_))));
    assert_eq!(std::fs::read(&db).unwrap(),bytes,"legacy refusal changed the populated store");
    let mut c = Connection::open(&db).unwrap();
    c.execute_batch("DELETE FROM delivery_items; DELETE FROM memory_edges; DELETE FROM memories; DELETE FROM events; DELETE FROM turns; DELETE FROM snapshots; CREATE TABLE basis_memories(poison TEXT)").unwrap();
    assert!(schema::migrate(&mut c).is_err());
    assert_eq!(c.query_row("PRAGMA user_version",[],|r|r.get::<_,i64>(0)).unwrap(),1);
    assert_eq!(c.query_row("SELECT count(*) FROM pragma_table_info('turns') WHERE name='user_authority'",[],|r|r.get::<_,i64>(0)).unwrap(),0);
    assert_eq!(c.query_row("SELECT count(*) FROM sqlite_master WHERE name='memory_bases'",[],|r|r.get::<_,i64>(0)).unwrap(),0);
    c.execute_batch("DROP TABLE basis_memories").unwrap();
    schema::migrate(&mut c).unwrap(); drop(c);
    let mut migrated = Memory::open(&db).unwrap();
    assert_eq!(migrated.status().unwrap().schema_version,SCHEMA_VERSION);
    assert!(migrated.eligible(&p.key,false).unwrap().is_empty());
    assert!(migrated.restore(&archive,dir.path().join("legacy-restore/store.db"),false).is_err());
}

#[test]
fn future_schema_is_rejected_before_guard_ddl() {
    let dir = TempDir::new().unwrap();
    let db = dir.path().join("future.db"); let guard = dir.path().join("not-created.db");
    let c = Connection::open(&db).unwrap();
    c.execute_batch("PRAGMA user_version=999; CREATE TABLE sentinel(x)").unwrap(); drop(c);
    let bytes = std::fs::read(&db).unwrap();
    assert!(matches!(Memory::open_with_guard(&db,&guard),Err(MemError::FutureSchema {..})));
    assert!(!guard.exists()); assert_eq!(std::fs::read(db).unwrap(),bytes);
}
