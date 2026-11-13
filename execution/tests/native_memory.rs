//! Explicit, ignored integration probe: real installed CLIs, no GUI or tools.
#![allow(dead_code)]

#[path = "../src/model.rs"] mod model;
#[path = "../src/diagnostics.rs"] mod diagnostics;
#[path = "../src/backend.rs"] mod backend;
#[path = "../src/queue.rs"] mod queue;
#[path = "../src/handoff.rs"] mod handoff;
#[path = "../src/memory.rs"] mod memory;

use backend::{Backend, Command, Event};
use handoff::{MemoryHooks, NormalizedEvent, ToolRecord, TurnContext, TurnOutcome};
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn native_turn(home: &Path, project: &Path, provider: &str, prompt: &str) -> serde_json::Value {
    let (tx, rx) = backend::event_channel();
    let backend = Backend::spawn(home.to_path_buf(), tx);
    backend.send(Command::Connect { provider:provider.into(), cwd:project.to_string_lossy().into(), model:String::new(), effort:String::new(), resume:None });
    let deadline = Instant::now()+Duration::from_secs(90);
    let mut native = None;
    let mut catalog = None;
    let mut diagnostics = Vec::new();
    while native.is_none() || catalog.is_none() {
        assert!(Instant::now()<deadline,"{provider}: initialization timeout: {diagnostics:?}");
        match rx.recv_timeout(Duration::from_millis(300)) {
            Ok(Event::SessionReady {native_id}) => native=Some(native_id),
            Ok(Event::Catalog {models,efforts,current_model,current_effort,..}) => {
                if !current_model.is_empty() && models.iter().any(|m| m.id==current_model) {
                    let per_model=models.iter().find(|m| m.id==current_model).map(|m|m.efforts.as_slice()).unwrap_or(&[]);
                    let values=if per_model.is_empty(){efforts.as_slice()}else{per_model};
                    let selected=values.iter().find(|e|e.id=="low").map(|e|e.id.clone()).unwrap_or(current_effort);
                    catalog=Some((current_model,selected,models.len()));
                }
            },
            Ok(Event::Error(error)) => diagnostics.push(error),
            Ok(Event::Disconnected(error)) => panic!("{provider}: disconnected at initialization: {error}; {diagnostics:?}"),
            Ok(_) | Err(mpsc::RecvTimeoutError::Timeout) => {},
            Err(error) => panic!("{provider}: channel: {error}"),
        }
    }
    let (model,effort,models)=catalog.unwrap();
    let attempt=model::new_id("native-proof");
    let mut ctx=TurnContext {schema:handoff::SCHEMA,at_ms:model::now_ms(),project_id:"native-proof-project".into(),project_path:project.to_string_lossy().into(),session_id:attempt.clone(),provider:provider.into(),native_session_id:native.clone(),model:model.clone(),effort:effort.clone(),attempt_id:attempt.clone(),user_text:prompt.into(),sent_text:prompt.into(),capabilities:serde_json::Value::Null};
    let mut memory=memory::AutomaticMemory::new(home);
    let prefix=memory.before_send(&ctx);
    let notices=memory.take_notices();
    assert!(notices.iter().all(|n| !n.contains("недоступна")),"{notices:?}");
    ctx.sent_text=prefix.as_ref().map(|p|format!("{p}\n\n{prompt}")).unwrap_or_else(||prompt.into());
    backend.send(Command::Prompt {attempt_id:attempt.clone(),text:ctx.sent_text.clone(),model:model.clone(),effort:effort.clone()});
    let mut response=String::new();
    let mut started=None;
    let mut tools=std::collections::HashMap::new();
    let deadline=Instant::now()+Duration::from_secs(180);
    let (status,detail)=loop {
        assert!(Instant::now()<deadline,"{provider}: prompt timeout: {diagnostics:?}");
        match rx.recv_timeout(Duration::from_millis(300)) {
            Ok(Event::TurnStarted{turn_id,attempt_id}) if attempt_id==attempt => {
                started=Some(turn_id.clone());
                let mut event=NormalizedEvent::new("turn_started",&ctx);
                event.turn_id=turn_id;event.status="running".into();
                memory.normalized(&event);
            },
            Ok(Event::AssistantDelta{delta,..}) => response.push_str(&delta),
            Ok(Event::AssistantDone{text,..}) if !text.is_empty() => response=text,
            Ok(Event::Tool{id,title,detail,status,evidence}) => {tools.insert(id.clone(),ToolRecord{call_id:id,name:title,detail,status,evidence});},
            Ok(Event::Permission(request)) => {
                let option=request.options.iter().find(|o|["deny","decline","reject","cancel"].iter().any(|s|o.id.to_ascii_lowercase().contains(s))).expect("No real deny option");
                backend.send(Command::Permission{id:request.id,option:option.id.clone()});
                diagnostics.push("unexpected tool permission denied by text-only probe".into());
            },
            Ok(Event::TurnDone{attempt_id,status,detail}) if attempt_id==attempt => break(status,detail),
            Ok(Event::Error(error)) => diagnostics.push(error),
            Ok(Event::Disconnected(detail)) => break("unknown".into(),detail),
            Ok(_) | Err(mpsc::RecvTimeoutError::Timeout) => {},
            Err(error) => break("unknown".into(),error.to_string()),
        }
    };
    let confirmed=started.is_some();
    memory.after_turn(&ctx,&TurnOutcome {status:status.clone(),detail:detail.clone(),assistant_text:response.clone(),tool_calls:tools.into_values().collect(),context_used:0,context_size:0,duration_ms:0,turn_id:started.unwrap_or_default(),turn_id_source:if confirmed{"native-probe"}else{"none"}.into()});
    backend.shutdown();
    let result=serde_json::json!({"provider":provider,"model":model,"effort":effort,"catalogModels":models,"nativeSession":native,"attempt":attempt,"prefixPresent":prefix.is_some(),"reply":response,"status":status,"detail":detail,"confirmed":confirmed,"diagnostics":diagnostics});
    std::fs::write(home.join(format!("{provider}-{attempt}.json")),serde_json::to_vec_pretty(&result).unwrap()).unwrap();
    assert!(confirmed,"no matching prompt receipt: {result}");
    assert_eq!(status,"completed","{result}");
    result
}

#[test]
#[ignore = "explicit diagnostic for a real installed account CLI"]
fn diagnose_one_native_provider() {
    let root=std::path::PathBuf::from(std::env::var("FRACTAL_NATIVE_PROBE_HOME").unwrap());
    assert!(root.starts_with(r"C:\Users\admin\fractal\dev\sol\native-proof-20261112"));
    std::fs::create_dir(&root).unwrap();
    let project=root.join("project");std::fs::create_dir(&project).unwrap();
    let provider=std::env::var("FRACTAL_NATIVE_PROBE_PROVIDER").unwrap();
    let result=native_turn(&root,&project,&provider,"Ответь ровно NATIVE_OK. Достаточно текстового ответа, без вызова инструментов.");
    println!("{result}");
}

#[test]
#[ignore = "requires explicit scoped home and real installed account CLIs"]
fn default_auto_capture_is_consumed_by_three_fresh_native_sessions() {
    let root=std::path::PathBuf::from(std::env::var("FRACTAL_NATIVE_PROBE_HOME").expect("explicit probe home required"));
    let allowed=std::path::Path::new(r"C:\Users\admin\fractal\dev\sol\native-proof-20261112");
    assert!(root.is_absolute()&&root.starts_with(allowed)&&root!=allowed);
    std::fs::create_dir(&root).expect("fresh unique probe directory required");
    let project=root.join("project");std::fs::create_dir(&project).unwrap();
    let marker=model::new_id("NOVA");
    let seed=format!("Я предпочитаю, чтобы краткие заметки по этому проекту начинались ровно с метки {marker}. Сейчас достаточно короткого текстового подтверждения, без вызова инструментов и записи файлов.");
    let mut results=vec![native_turn(&root,&project,"codex",&seed)];
    for provider in ["codex","grok","dsh"] {
        let result=native_turn(&root,&project,provider,"Сделай краткую заметку по обычному проектному формату: контур готов. Нужен только текстовый ответ.");
        assert_eq!(result["prefixPresent"],true);
        assert!(result["reply"].as_str().unwrap_or("").contains(&marker),"{provider}: {result}");
        results.push(result);
    }
    let mut other=memory::AutomaticMemory::new(&root);
    let other_project=root.join("different-project");std::fs::create_dir(&other_project).unwrap();
    let ctx=TurnContext {schema:handoff::SCHEMA,at_ms:model::now_ms(),project_id:"different-proof-project".into(),project_path:other_project.to_string_lossy().into(),session_id:"other".into(),provider:"codex".into(),native_session_id:None,model:String::new(),effort:String::new(),attempt_id:"other-attempt".into(),user_text:"Краткая заметка по проекту".into(),sent_text:String::new(),capabilities:serde_json::Value::Null};
    assert!(other.before_send(&ctx).is_none(),"another project received project preference");
    assert!(other.take_notices().is_empty(),"isolation must also permit valid ordinary project access");
    other.after_turn(&ctx,&TurnOutcome{status:"unknown".into(),detail:"no native dispatch".into(),assistant_text:String::new(),tool_calls:vec![],context_used:0,context_size:0,duration_ms:0,turn_id:String::new(),turn_id_source:"none".into()});
    let mem=fractal_mem::Memory::open(root.join("mem/store.db")).unwrap();
    let deliveries:i64=mem.connection().query_row("SELECT count(*) FROM delivery_items WHERE delivered=1",[],|r|r.get(0)).unwrap();
    assert!(deliveries>=3);
    let report=serde_json::json!({"scope":"Real native text-only turns; ordinary preference automatically captured, no manual seed","marker":marker,"turns":results,"confirmedDeliveries":deliveries,"crossProjectLeak":false});
    std::fs::write(root.join("result.json"),serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    println!("NATIVE_MEMORY_PROOF {}",root.join("result.json").display());
}

#[test]
#[ignore = "local completion of an existing scoped native proof, no native launch"]
fn verify_existing_native_project_boundary() {
    let root=std::path::PathBuf::from(std::env::var("FRACTAL_NATIVE_PROBE_HOME").unwrap());
    assert!(root.starts_with(r"C:\Users\admin\fractal\dev\sol\native-proof-20261112"));
    assert!(root.join("result.json").is_file());
    let other_project=root.join("boundary-project");std::fs::create_dir(&other_project).unwrap();
    let mut other=memory::AutomaticMemory::new(&root);
    let ctx=TurnContext {schema:handoff::SCHEMA,at_ms:model::now_ms(),project_id:"valid-boundary-project".into(),project_path:other_project.to_string_lossy().into(),session_id:"boundary".into(),provider:"codex".into(),native_session_id:None,model:String::new(),effort:String::new(),attempt_id:"boundary-attempt".into(),user_text:"Краткая заметка по проекту".into(),sent_text:String::new(),capabilities:serde_json::Value::Null};
    assert!(other.before_send(&ctx).is_none());
    assert!(other.take_notices().is_empty());
    other.after_turn(&ctx,&TurnOutcome{status:"unknown".into(),detail:"no native dispatch".into(),assistant_text:String::new(),tool_calls:vec![],context_used:0,context_size:0,duration_ms:0,turn_id:String::new(),turn_id_source:"none".into()});
    let report=serde_json::json!({"crossProjectLeak":false,"validProjectAccess":true,"nativeLaunched":false});
    std::fs::write(root.join("boundary.json"),serde_json::to_vec_pretty(&report).unwrap()).unwrap();
}
