use fractal_mem::*;
use rusqlite::Connection;
use tempfile::TempDir;

fn legacy_id(project_key: &str, text: &str) -> String {
    let normalized = fractal_mem::search::normalize_text(text);
    let material = format!("{project_key}\0project\0fact\0{normalized}");
    format!("m-{}", &sha256_hex(material.as_bytes())[..24])
}

#[test]
fn physically_forgotten_four_digits_have_no_retained_dictionary_key() {
    let dir = TempDir::new().unwrap();
    let mut m = Memory::open(dir.path().join("store.db")).unwrap();
    let p = ProjectRef::with_key("sol-controlled-project",dir.path().join("project"),"test");
    let old = m.remember(&RememberRequest {project:p.clone(),text:"Lookup choice is 1729".into(),source_event_id:"host-observation-a".into(),..Default::default()}).unwrap();
    let dependent = m.remember_derived(&old.id,&RememberRequest {project:p.clone(),text:"Derived lookup choice is 1729".into(),source_event_id:"host-derivation-a".into(),..Default::default()}).unwrap();
    let prepared = m.begin_turn(&BeginTurn {project:p.clone(),prompt:"Lookup choice".into(),..Default::default()}).unwrap();
    assert!(prepared.memory_ids.contains(&old.id));
    let snapshot = dir.path().join("registered.db");
    m.snapshot(&snapshot).unwrap();
    assert!(m.forget(&old.id,"controlled physical forget").unwrap().engine_physical_commit);

    // All of these remain after forgetting. They must identify observations and
    // revisions, rather than encode a dictionary-testable digest of the body.
    let retained: Vec<String> = m.connection().prepare("SELECT memory_id FROM guard.tombstones \
        UNION ALL SELECT event_uid FROM guard.event_cancellations \
        UNION ALL SELECT id FROM memories UNION ALL SELECT source_id FROM basis_memories \
        UNION ALL SELECT basis_id FROM memory_bases UNION ALL SELECT event_uid FROM basis_events \
        UNION ALL SELECT coalesce(context_hash,'') FROM turns \
        UNION ALL SELECT coalesce(result_json,'') FROM turns \
        UNION ALL SELECT sha256 FROM snapshots")
        .unwrap().query_map([],|r|r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
    let recovered: Vec<_> = (0..10000).filter(|guess| {
        let expected = legacy_id(&p.key,&format!("Lookup choice is {guess}"));
        retained.iter().any(|value|value.contains(&expected))
    }).collect();
    assert!(recovered.is_empty(),"retained identifiers revealed {recovered:?}");
    assert!(m.connection().query_row("SELECT context_hash IS NULL FROM turns WHERE id=?1",[prepared.turn_id],|r|r.get::<_,bool>(0)).unwrap());
    assert!(m.connection().query_row("SELECT sha256='' FROM snapshots",[],|r|r.get::<_,bool>(0)).unwrap());
    assert_eq!(load_memory(m.connection(),&dependent.id).unwrap().body,"");
    assert!(m.connection().query_row("SELECT dedup_text='' FROM memories WHERE id=?1",[&dependent.id],|r|r.get::<_,bool>(0)).unwrap());

    // Revocation belongs to the known source, not an everlasting content digest.
    assert!(m.remember(&RememberRequest {project:p.clone(),text:"Lookup choice is 1729".into(),source_event_id:"host-observation-a".into(),..Default::default()}).is_err());
    let fresh = m.remember(&RememberRequest {project:p.clone(),text:"Lookup choice is 1729".into(),source_event_id:"host-observation-b".into(),..Default::default()}).unwrap();
    assert_ne!(fresh.id,old.id);
    let duplicate = m.remember(&RememberRequest {project:p,text:"Lookup choice is 1729".into(),source_event_id:"host-observation-c".into(),..Default::default()}).unwrap();
    assert_eq!(duplicate.id,fresh.id);
}

#[test]
fn recall_bundle_fingerprint_depends_only_on_opaque_ids_and_revisions() {
    let dir = TempDir::new().unwrap();
    let mut m = Memory::open(dir.path().join("store.db")).unwrap();
    let p = ProjectRef::for_path(dir.path().join("project"));
    m.remember(&RememberRequest {project:p.clone(),text:"Lookup choice is 1729".into(),source_event_id:"host-observation-a".into(),..Default::default()}).unwrap();
    let block = m.recall(&RecallRequest {project:p,query:"Lookup choice".into(),..Default::default()}).unwrap();
    assert!(!block.items.is_empty());
    let identities: Vec<_> = block.items.iter().map(|item|(&item.id,item.revision)).collect();
    assert_eq!(block.bundle_hash,sha256_hex(serde_json::to_string(&identities).unwrap().as_bytes()));
}

#[test]
fn legacy_content_digest_guard_is_refused_before_creating_a_new_store() {
    let dir = TempDir::new().unwrap();
    let guard = dir.path().join("guard.db");
    let db = dir.path().join("new.db");
    let c = Connection::open(&guard).unwrap();
    c.execute_batch(schema::GUARD_SQL).unwrap();
    let id = legacy_id("sol-controlled-project","Lookup choice is 1729");
    c.execute("INSERT INTO tombstones(memory_id,epoch,at,reason) VALUES(?1,1,1,'controlled old guard')",[id]).unwrap();
    drop(c);
    let bytes = std::fs::read(&guard).unwrap();
    assert!(matches!(Memory::open_with_guard(&db,&guard),Err(MemError::Incompatible(_))));
    assert_eq!(std::fs::read(&guard).unwrap(),bytes);
    assert!(!db.exists());
}

#[test]
fn populated_v2_is_refused_without_rewriting_identifiers_and_empty_v2_migrates() {
    let dir = TempDir::new().unwrap();
    let db = dir.path().join("store.db");
    let mut m = Memory::open(&db).unwrap();
    m.remember(&RememberRequest {project:ProjectRef::for_path(dir.path().join("project")),text:"Controlled old-format value.".into(),..Default::default()}).unwrap();
    drop(m);
    let c = Connection::open(&db).unwrap();
    c.execute_batch("DROP INDEX idx_memories_dedup; ALTER TABLE memories DROP COLUMN dedup_text; PRAGMA user_version=2").unwrap();
    drop(c);
    let before = std::fs::read(&db).unwrap();
    assert!(matches!(Memory::open(&db),Err(MemError::Incompatible(_))));
    assert_eq!(std::fs::read(&db).unwrap(),before);
    let c = Connection::open(&db).unwrap();
    c.execute_batch("PRAGMA foreign_keys=ON; DELETE FROM memories;").unwrap(); drop(c);
    let migrated = Memory::open(&db).unwrap();
    assert_eq!(migrated.status().unwrap().schema_version,SCHEMA_VERSION);
    assert_eq!(migrated.connection().query_row("SELECT count(*) FROM pragma_table_info('memories') WHERE name='dedup_text'",[],|r|r.get::<_,i64>(0)).unwrap(),1);
}

#[test]
fn future_guard_is_refused_before_store_or_guard_mutation() {
    let dir = TempDir::new().unwrap();
    let db = dir.path().join("new.db");
    let guard = dir.path().join("guard.db");
    let c = Connection::open(&guard).unwrap();
    c.execute_batch("PRAGMA user_version=999; CREATE TABLE sentinel(x)").unwrap(); drop(c);
    let before = std::fs::read(&guard).unwrap();
    assert!(matches!(Memory::open_with_guard(&db,&guard),Err(MemError::FutureSchema {..})));
    assert!(!db.exists());
    assert_eq!(std::fs::read(&guard).unwrap(),before);
}
