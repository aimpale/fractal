use fractal_mem::*;
use rusqlite::Connection;

fn logical_rows(memory:&Memory)->Vec<(String,i64,String,String)> {
    memory.connection().prepare("SELECT id,revision,status,body FROM memories ORDER BY id").unwrap()
        .query_map([],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?))).unwrap().collect::<rusqlite::Result<_>>().unwrap()
}

#[test]
fn populated_v3_migrates_without_identity_basis_or_guard_loss() {
    let dir=tempfile::tempdir().unwrap(); let db=dir.path().join("store.db"); let mut memory=Memory::open(&db).unwrap();
    let project=ProjectRef::for_path(dir.path().join("project"));
    let root=memory.remember(&RememberRequest {project:project.clone(),text:"Root independent report".into(),source_event_id:"root".into(),..Default::default()}).unwrap();
    memory.remember_derived(&root.id,&RememberRequest {project:project.clone(),text:"Dependent report".into(),source_event_id:"derived".into(),..Default::default()}).unwrap();
    let forgotten=memory.remember(&RememberRequest {project:project.clone(),text:"Withdraw this temporary report".into(),source_event_id:"forgotten".into(),..Default::default()}).unwrap();
    memory.forget(&forgotten.id,"test current guard").unwrap(); memory.retract(&root.id,root.revision,"current knowledge control").unwrap();
    let before=logical_rows(&memory);
    let bases:i64=memory.connection().query_row("SELECT count(*) FROM basis_events",[],|r|r.get(0)).unwrap();
    let epoch=memory.status().unwrap().guard_epoch;
    memory.connection().pragma_update(None,"user_version",3).unwrap(); memory.checkpoint().unwrap(); drop(memory);
    let upgraded=Memory::open(&db).unwrap();
    assert_eq!(upgraded.status().unwrap().schema_version,4);
    assert_eq!(upgraded.connection().query_row("PRAGMA guard.user_version",[],|r|r.get::<_,i64>(0)).unwrap(),3);
    assert_eq!(logical_rows(&upgraded),before);
    assert_eq!(upgraded.connection().query_row("SELECT count(*) FROM basis_events",[],|r|r.get::<_,i64>(0)).unwrap(),bases);
    assert_eq!(upgraded.status().unwrap().guard_epoch,epoch);
    assert!(upgraded.connection().query_row("SELECT EXISTS(SELECT 1 FROM guard.tombstones WHERE memory_id=?1)",[forgotten.id],|r|r.get::<_,bool>(0)).unwrap());
    assert!(upgraded.verify().unwrap().ok);
}

#[test]
fn next_unknown_main_and_guard_versions_fail_before_writes() {
    for guard in [false,true] {
        let dir=tempfile::tempdir().unwrap(); let db=dir.path().join("store.db"); let memory=Memory::open(&db).unwrap();
        let selected=if guard {memory.guard_path().to_path_buf()} else {db.clone()}; drop(memory);
        let conn=Connection::open(&selected).unwrap(); conn.pragma_update(None,"user_version",if guard{4}else{5}).unwrap(); drop(conn);
        let bytes=std::fs::read(&selected).unwrap();
        assert!(matches!(Memory::open(&db),Err(MemError::FutureSchema{..})));
        assert_eq!(std::fs::read(&selected).unwrap(),bytes);
    }
}
