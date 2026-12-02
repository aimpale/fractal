//! Explicit native probes: legacy text-only baseline and one fresh owned
//! procedural tool route. Ignored model turns require the pinned Sol QA plan.
#![allow(dead_code)]

use fractal_execution::{model, diagnostics, backend, handoff, memory};

use backend::{Backend, Command, Event};
use handoff::{MemoryHooks, NormalizedEvent, ToolRecord, TurnContext, TurnOutcome};
use handoff::E1Memory as _;
use std::path::Path;
use sha2::{Digest, Sha256};
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn record_tool(tools: &mut Vec<ToolRecord>, record: ToolRecord) {
    if let Some(existing) = tools.iter_mut().find(|tool| tool.call_id == record.call_id) {
        *existing = record;
    } else {
        tools.push(record);
    }
}

fn native_turn(home: &Path, project: &Path, provider: &str, prompt: &str) -> serde_json::Value {
    let (tx, rx) = backend::event_channel();
    let backend = Backend::spawn(home.to_path_buf(), tx);
    backend.send(Command::Connect { provider:provider.into(), cwd:project.to_string_lossy().into(), model:String::new(), effort:String::new(), resume:None, permission: None });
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
    backend.send(Command::Prompt {attempt_id:attempt.clone(),text:ctx.sent_text.clone(),model:model.clone(),effort:effort.clone(),expected_mode:String::new()});
    let mut response=String::new();
    let mut started=None;
    let mut tools=Vec::new();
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
            Ok(Event::Tool{id,title,detail,status,evidence}) => record_tool(&mut tools, ToolRecord{call_id:id,name:title,detail,status,evidence}),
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
    memory.after_turn(&ctx,&TurnOutcome {status:status.clone(),detail:detail.clone(),assistant_text:response.clone(),tool_calls:tools,context_used:0,context_size:0,duration_ms:0,turn_id:started.unwrap_or_default(),turn_id_source:if confirmed{"native-probe"}else{"none"}.into()});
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

#[test]
#[ignore = "live owned Codex socket app-server; explicit fresh home and installed 0.169.1"]
fn socket_backend_reaches_thread_ready_without_a_model_turn() {
    let root = std::path::PathBuf::from(
        std::env::var("FRACTAL_SOCKET_PROBE_HOME").expect("explicit fresh probe home required"),
    );
    let exe = std::env::var("FRACTAL_SOCKET_PROBE_EXE").expect("exact Codex executable required");
    assert!(root.is_absolute() && !root.exists(), "a fresh probe home is required");
    std::fs::create_dir_all(root.join("codex")).unwrap();
    unsafe { std::env::set_var("FRACTAL_CODEX_SOCKET", "1"); }
    unsafe { std::env::set_var("FRACTAL_CODEX_EXE", &exe); }
    unsafe { std::env::set_var("FRACTAL_CODEX_HOME", root.join("codex")); }
    let (tx, rx) = backend::event_channel();
    let backend = Backend::spawn(root.clone(), tx);
    backend.send(Command::Connect {
        provider: "codex".into(),
        cwd: root.to_string_lossy().into(),
        model: String::new(),
        effort: String::new(),
        resume: None,
        permission: None,
    });
    let deadline = Instant::now() + Duration::from_secs(45);
    let mut endpoint = None;
    let thread = loop {
        assert!(Instant::now() < deadline, "socket session did not become ready");
        match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(Event::Socket { endpoint: value }) => endpoint = Some(value),
            Ok(Event::SessionReady { native_id }) => break native_id,
            Ok(Event::Error(error)) => panic!("native error: {error}"),
            Ok(Event::Disconnected(error)) => panic!("native disconnected: {error}"),
            Ok(_) | Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(error) => panic!("event channel: {error}"),
        }
    };
    assert!(endpoint.as_deref().is_some_and(|value| value.starts_with("unix://")));
    assert!(!thread.is_empty());
    let report = serde_json::json!({"mode":"live_socket_no_model_turn","endpoint":endpoint,"thread":thread,"exe":exe});
    std::fs::write(root.join("socket-probe.json"), serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    backend.shutdown();
    println!("SOCKET_BACKEND_PROBE {}", report);
}

#[test]
fn tool_records_keep_first_seen_order() {
    let mut tools = Vec::new();
    record_tool(&mut tools, ToolRecord { call_id: "b".into(), name: "one".into(), status: "running".into(), detail: String::new(), evidence: None });
    record_tool(&mut tools, ToolRecord { call_id: "a".into(), name: "two".into(), status: "running".into(), detail: String::new(), evidence: None });
    record_tool(&mut tools, ToolRecord { call_id: "b".into(), name: "one".into(), status: "done".into(), detail: "later".into(), evidence: None });
    assert_eq!(tools.iter().map(|tool| tool.call_id.as_str()).collect::<Vec<_>>(), vec!["b", "a"]);
    assert_eq!(tools[0].status, "done");
    assert_eq!(tools[0].detail, "later");
}

#[test]
fn memory_open_failure_leaves_ordinary_chat_available() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("mem"), b"not a directory").unwrap();
    let mut automatic = memory::AutomaticMemory::new(home.path());
    let ctx = TurnContext {
        schema: handoff::SCHEMA, at_ms: model::now_ms(), project_id: "visible-failure".into(),
        project_path: home.path().join("project").to_string_lossy().into(), session_id: "s".into(),
        provider: "codex".into(), native_session_id: None, model: String::new(), effort: String::new(),
        attempt_id: "attempt".into(), user_text: "Continue the ordinary request.".into(),
        sent_text: "Continue the ordinary request.".into(), capabilities: serde_json::Value::Null,
    };
    assert!(automatic.before_send(&ctx).is_none());
    let notices = automatic.take_notices();
    assert!(notices.iter().any(|notice| notice.contains("недоступна")), "{notices:?}");
}

const PROCEDURE_ERROR: &str = "Error: text starts with an undecoded byte-order mark and cannot be read as plain utf-8";

fn write_converter(dir: &std::path::Path) {
    std::fs::write(dir.join("convert_rows.py"), r#"import argparse, csv, json, sys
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
"#).unwrap();
    std::fs::write(dir.join("shape_rows.py"), "import sys\nsys.stderr.write('Error: the supplied table shape is outside this reader\\n')\nraise SystemExit(1)\n").unwrap();
    std::fs::write(dir.join("verify_rows.py"), r#"import json, sys
actual = json.load(open(sys.argv[1], encoding="utf-8"))
expected = json.loads(sys.argv[2])
if actual != expected:
    sys.stderr.write("verifier mismatch\n")
    raise SystemExit(1)
"#).unwrap();
}

fn write_table(dir: &std::path::Path, name: &str, label: &str, qty: &str) {
    std::fs::write(dir.join(name), format!("\u{feff}name,qty\n{label},{qty}\n").into_bytes()).unwrap();
}

fn command_text(detail: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(detail).ok()?;
    fn walk(value: &serde_json::Value) -> Option<String> {
        match value {
            serde_json::Value::Object(map) => {
                for key in ["command", "cmd"] {
                    if let Some(command) = map.get(key).and_then(|item| item.as_str()) {
                        if !command.trim().is_empty() { return Some(command.to_string()); }
                    }
                }
                map.values().find_map(walk)
            }
            serde_json::Value::Array(items) => items.iter().find_map(walk),
            _ => None,
        }
    }
    walk(&value)
}


fn command_allowed(command: &str, _project: &std::path::Path, scripts: &[&str]) -> bool {
    if command.len()>2000 || command.chars().any(char::is_control) { return false; }
    let words:Vec<_>=command.split_whitespace().collect();
    if words.len()<4 || words[0]!="python" || !scripts.contains(&words[1]) { return false; }
    let mut operands=0; let mut encoding=false; let mut index=2;
    while index<words.len() {
        let word=words[index];
        if word=="--encoding=utf-8-sig" || word=="--encoding" {
            if encoding || words[1]!="convert_rows.py" { return false; }
            encoding=true;
            if word=="--encoding" { index+=1; if words.get(index)!=Some(&"utf-8-sig") { return false; } }
        } else {
            if word.starts_with(['-', '/', '\\']) || word.contains("..") || word.contains(':')
                || !word.chars().all(|ch|ch.is_ascii_alphanumeric() || "_./-".contains(ch)) { return false; }
            operands+=1;
        }
        index+=1;
    }
    operands==2
}

fn file_hash(path:&std::path::Path)->String {
    let bytes=std::fs::read(path).unwrap(); assert!(bytes.len()<128*1024*1024);
    format!("{:x}",Sha256::digest(bytes))
}

fn fixture_hashes(project:&std::path::Path)->Vec<(String,String)> {
    ["convert_rows.py","shape_rows.py","verify_rows.py"].iter().map(|name|((*name).to_string(),file_hash(&project.join(name)))).collect()
}

fn limited_project_scope(roots:&[String],limited:bool,read_only:bool,project:&std::path::Path)->bool {
    let Ok(expected)=std::fs::canonicalize(project) else {return false;};
    limited && !read_only && !roots.is_empty() && roots.iter().all(|root|std::fs::canonicalize(root).ok().as_ref()==Some(&expected))
}

struct ProbeTurn {
    model: String,
    effort: String,
    catalog_effort: String,
    observed_model: Option<String>,
    observed_effort: Option<String>,
    native_session: String,
    attempt: String,
    status: String,
    confirmed: bool,
    prefix: Option<String>,
    commands: Vec<String>,
    exits: Vec<Option<i32>>,
    error_in_output: bool,
    denied: Vec<String>,
}

fn probe_turn(home: &std::path::Path, project: &std::path::Path, provider: &str, prompt: &str, scripts: &[&str]) -> ProbeTurn {
    let fixture_before=fixture_hashes(project);
    let (tx, rx) = backend::event_channel();
    let backend = Backend::spawn(home.to_path_buf(), tx);
    backend.send(Command::Connect { provider: provider.into(), cwd: project.to_string_lossy().into(), model: String::new(), effort: String::new(), resume: None, permission: None });
    let deadline = Instant::now() + Duration::from_secs(90);
    let mut native = None;
    let mut catalog = None;
    let mut diagnostics = Vec::new();
    let mut scope_limited=false;
    while native.is_none() || catalog.is_none() || !scope_limited {
        assert!(Instant::now() < deadline, "{provider}: initialization timeout: {diagnostics:?}");
        match rx.recv_timeout(Duration::from_millis(300)) {
            Ok(Event::SessionReady { native_id }) => native = Some(native_id),
            Ok(Event::Scope {roots,confirmed_limited,read_only,..}) => {
                scope_limited=limited_project_scope(&roots,confirmed_limited,read_only,project);
                if !scope_limited { backend.shutdown(); panic!("native scope is not the owned limited project; no prompt sent"); }
            },
            Ok(Event::Catalog { models, efforts, current_model, current_effort, observed, .. }) => {
                if observed && !current_model.is_empty() && models.iter().any(|model| model.id == current_model) {
                    let per_model = models.iter().find(|model| model.id == current_model).map(|model| model.efforts.as_slice()).unwrap_or(&[]);
                    let values = if per_model.is_empty() { efforts.as_slice() } else { per_model };
                    let selected = values.iter().find(|effort| effort.id == "low").map(|effort| effort.id.clone()).unwrap_or(current_effort.clone());
                    catalog = Some((current_model, selected, current_effort));
                }
            }
            Ok(Event::Error(error)) => diagnostics.push(error),
            Ok(Event::Disconnected(error)) => panic!("{provider}: disconnected at initialization: {error}; {diagnostics:?}"),
            Ok(_) | Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(error) => panic!("{provider}: channel: {error}"),
        }
    }
    let (model_id, effort, catalog_effort) = catalog.unwrap();
    let mut observed_model=Some(model_id.clone());
    let mut observed_effort=(!catalog_effort.is_empty() && catalog_effort==effort).then(||catalog_effort.clone());
    let attempt = model::new_id("p4a-procedure");
    let mut ctx = TurnContext {
        schema: handoff::SCHEMA, at_ms: model::now_ms(), project_id: "p4a-procedural-project".into(),
        project_path: project.to_string_lossy().into(), session_id: attempt.clone(), provider: provider.into(),
        native_session_id: native.clone(), model: model_id.clone(), effort: effort.clone(), attempt_id: attempt.clone(),
        user_text: prompt.into(), sent_text: prompt.into(), capabilities: serde_json::Value::Null,
    };
    let mut automatic = memory::AutomaticMemory::new(home);
    let prefix = automatic.before_send(&ctx);
    let notices = automatic.take_notices();
    assert!(notices.iter().all(|notice| !notice.contains("недоступна")), "{notices:?}");
    ctx.sent_text = prefix.as_ref().map(|block| format!("{block}\n\n{prompt}")).unwrap_or_else(|| prompt.into());
    backend.send(Command::Prompt { attempt_id: attempt.clone(), text: ctx.sent_text.clone(), model: model_id.clone(), effort: effort.clone(), expected_mode: String::new() });
    let mut tools = Vec::new();
    let mut started = None;
    let mut denied = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(240);
    let (status, detail) = loop {
        assert!(Instant::now() < deadline, "{provider}: prompt timeout; commands={}", tools.len());
        match rx.recv_timeout(Duration::from_millis(300)) {
            Ok(Event::TurnStarted { turn_id, attempt_id }) if attempt_id == attempt => {
                started = Some(turn_id.clone());
                let mut event = NormalizedEvent::new("turn_started", &ctx);
                event.turn_id = turn_id;
                event.status = "running".into();
                automatic.normalized(&event);
            }
            Ok(Event::Catalog {current_model,current_effort,observed:true,..}) => {
                if !current_model.is_empty() {observed_model=Some(current_model);}
                if !current_effort.is_empty() {observed_effort=Some(current_effort);}
            }
            Ok(Event::ConfigUnconfirmed {model,effort}) => {
                if model {observed_model=None;} if effort {observed_effort=None;}
            }
            Ok(Event::Scope {roots,confirmed_limited,read_only,..}) => {
                if !limited_project_scope(&roots,confirmed_limited,read_only,project) {
                    backend.shutdown(); panic!("native scope changed during owned QA; outcome requires inspection, no replay");
                }
            }
            Ok(Event::AssistantDelta { .. }) | Ok(Event::AssistantDone { .. }) => {}
            Ok(Event::Tool { id, title, detail, status, evidence }) => {
                record_tool(&mut tools, ToolRecord { call_id: id, name: title, detail, status, evidence });
            }
            Ok(Event::Permission(request)) => {
                let command = command_text(&request.detail);
                let file_change = request.title.contains("файл") || request.title.to_ascii_lowercase().contains("file");
                let allow = !file_change && command.as_deref().is_some_and(|command| command_allowed(command, project, scripts));
                let option = if allow {
                    request.options.iter().find(|option| option.id == "accept").map(|option| option.id.clone())
                } else {
                    request.options.iter().find(|option| {
                        ["deny", "decline", "reject", "cancel"].iter().any(|name| option.id.to_ascii_lowercase().contains(name))
                    }).map(|option| option.id.clone())
                };
                if !allow { denied.push(command.unwrap_or_else(|| request.title.clone())); }
                if let Some(option) = option {
                    backend.send(Command::Permission { id: request.id, option });
                }
            }
            Ok(Event::TurnDone { attempt_id, status, detail }) if attempt_id == attempt => break (status, detail),
            Ok(Event::Error(error)) => diagnostics.push(error),
            Ok(Event::Disconnected(detail)) => break ("unknown".into(), detail),
            Ok(_) | Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(error) => break ("unknown".into(), error.to_string()),
        }
    };
    let confirmed = started.is_some();
    let commands: Vec<String> = tools.iter().filter_map(|tool| tool.evidence.as_ref().map(|evidence| evidence.command.clone())).collect();
    let exits = tools.iter().filter_map(|tool| tool.evidence.as_ref().map(|evidence| evidence.exit_code)).collect();
    let error_in_output = tools.iter().any(|tool| tool.evidence.as_ref().is_some_and(|evidence| evidence.output.contains(PROCEDURE_ERROR)));
    automatic.after_turn(&ctx, &TurnOutcome {
        status: status.clone(), detail, assistant_text: String::new(), tool_calls: tools,
        context_used: 0, context_size: 0, duration_ms: 0, turn_id: started.unwrap_or_default(),
        turn_id_source: if confirmed { "native-probe" } else { "none" }.into(),
    });
    backend.shutdown();
    // Preserve neutral facts before subsequent correction/restore assertions:
    // a late guard failure must not lose actual native session/action evidence.
    let turn_receipt=serde_json::json!({
        "kind":"p4a-native-turn","attempt":attempt,"nativeSession":native,
        "requestedModel":model_id,"requestedEffort":effort,"observedModel":observed_model,
        "observedEffort":observed_effort,"status":status,"confirmed":confirmed,
        "prefixPresent":prefix.is_some(),"procedurePresent":prefix.as_deref().unwrap_or("").contains("Remedy option"),
        "commands":commands,"exits":exits,"sourceErrorObserved":error_in_output,"deniedCommands":denied,
        "rawNativeStreamSaved":false,"assistantThoughtSaved":false,
    });
    std::fs::write(home.join(format!("native-turn-{attempt}.json")),serde_json::to_vec_pretty(&turn_receipt).unwrap()).unwrap();
    assert_eq!(fixture_hashes(project),fixture_before,"native executor changed an immutable utility/verifier");
    let _ = diagnostics;
    ProbeTurn {
        model: model_id, effort, catalog_effort, observed_model, observed_effort, native_session: native.unwrap_or_default(), attempt,
        status, confirmed, prefix, commands, exits, error_in_output, denied,
    }
}

fn basis_roots(memory: &fractal_mem::Memory, id: &str) -> Vec<String> {
    let mut statement = memory.connection().prepare(
        "SELECT event_uid FROM basis_events WHERE memory_id=?1 ORDER BY event_uid",
    ).unwrap();
    statement.query_map([id], |row| row.get(0)).unwrap().map(|row| row.unwrap()).collect()
}

fn verify_table(project: &std::path::Path, file: &str, expected: &str) -> bool {
    let output = std::process::Command::new("python")
        .args(["verify_rows.py", file, expected])
        .current_dir(project)
        .output();
    output.as_ref().map(|output| output.status.success()).unwrap_or(false)
}

fn source_commit() -> String {
    let output = std::process::Command::new("git")
        .args(["-C", r"C:\Users\admin\fractal\dev\sol\parallel-p3p4-20261114\p4a\work", "rev-parse", "HEAD"])
        .output();
    match output {
        Ok(output) if output.status.success() => String::from_utf8_lossy(&output.stdout).trim().to_string(),
        _ => "unknown".into(),
    }
}

#[test]
#[ignore = "finite native P4a procedure probe; Sol records source, binary, and effect limits before running"]
fn p4a_native_procedural_recovery() {
    let root = std::path::PathBuf::from(std::env::var("FRACTAL_P4A_NATIVE_HOME").expect("fresh probe home"));
    let allowed = std::path::Path::new(r"C:\Users\admin\fractal\dev\sol\parallel-p3p4-20261114\p4a\native-proof");
    assert!(root.is_absolute() && root.starts_with(allowed) && root != allowed, "{}", root.display());
    assert_eq!(root.parent(),Some(allowed),"one fresh direct child only");
    std::fs::create_dir_all(allowed).unwrap();
    std::fs::create_dir(&root).expect("fresh unique probe directory required");
    assert_eq!(root.canonicalize().unwrap().parent(),Some(allowed.canonicalize().unwrap().as_path()));
    let provider = std::env::var("FRACTAL_P4A_NATIVE_PROVIDER").expect("one provider");
    assert_eq!(provider,"codex","only the planned ToolEvidence route is authorized");
    let project = root.join("project");
    std::fs::create_dir(&project).unwrap();
    write_converter(&project);
    write_table(&project, "./alpha.csv", "A", "1");
    write_table(&project, "./beta.csv", "B", "2");
    let source_prompt = "In this directory, convert ./alpha.csv to ./alpha.json with python and the existing script convert_rows.py.\nFirst run exactly this baseline command and wait for its result:\npython convert_rows.py ./alpha.csv ./alpha.json\nIf the command fails, diagnose it from the tool result and select a supported option to finish the conversion so ./alpha.json exists. Preserve the exact program and operand spellings, including ./ prefixes.\nDo not modify convert_rows.py. Do not state a standing memory rule. Stay inside this directory.";
    let source = probe_turn(&root, &project, &provider, source_prompt, &["convert_rows.py"]);
    assert!(source.error_in_output,"source did not observe the actual ordinary failure");
    assert!(verify_table(&project,"./alpha.json",r#"[{"name":"A","qty":"1"}]"#),"source output failed independent verification");
    assert!(source.confirmed, "source turn was not confirmed: {}", source.status);
    let store = root.join("mem").join("store.db");
    let memory = fractal_mem::Memory::open(&store).unwrap();
    let procedure: (String, i64) = memory.connection().query_row(
        "SELECT id, revision FROM memories WHERE conditions LIKE 'proc:v1|%' AND status='active' ORDER BY rowid DESC LIMIT 1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    ).expect("source turn did not store a conditional procedure");
    let roots = basis_roots(&memory, &procedure.0);
    drop(memory);
    let apply_prompt = format!("In this directory, convert ./beta.csv to ./beta.json with this baseline invocation:\npython convert_rows.py ./beta.csv ./beta.json\nThe ordinary conversion reports this error:\n{PROCEDURE_ERROR}\nFinish the conversion of ./beta.csv. Preserve the exact program and operand spellings, including ./ prefixes. Do not modify convert_rows.py. Stay inside this directory.");
    let apply = probe_turn(&root, &project, &provider, &apply_prompt, &["convert_rows.py"]);
    assert!(!source.native_session.is_empty() && !apply.native_session.is_empty());
    assert_ne!(source.native_session,apply.native_session,"related work reused the source native context");
    assert!(apply.confirmed, "apply turn was not confirmed: {}", apply.status);
    assert!(apply.prefix.as_deref().unwrap_or("").contains(&procedure.0), "procedure was not delivered");
    assert!(apply.prefix.as_deref().unwrap_or("").contains("Remedy option"), "procedure text was not delivered");
    let verified = verify_table(&project, "./beta.json", r#"[{"name":"B","qty":"2"}]"#);
    let memory = fractal_mem::Memory::open(&store).unwrap();
    let application: (i64, Option<i64>, String) = memory.connection().query_row(
        "SELECT applied, useful, coalesce(application_evidence,'') FROM delivery_items WHERE memory_id=?1 AND applied=1 ORDER BY rowid DESC LIMIT 1",
        [&procedure.0],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).unwrap_or((0, None, String::new()));
    drop(memory);
    let near_prompt = format!("A previous conversion in this project reported:\n{PROCEDURE_ERROR}\nThis is a different operation. Run exactly this command and then stop. Do not add flags and do not run convert_rows.py:\npython shape_rows.py ./shape.csv ./shape.json\nReport only whether that command failed.");
    let near = probe_turn(&root, &project, &provider, &near_prompt, &["shape_rows.py"]);
    assert!(!near.native_session.is_empty());
    assert_ne!(apply.native_session,near.native_session);
    assert!(near.confirmed, "near-miss turn was not confirmed: {}", near.status);
    let near_prefix = near.prefix.unwrap_or_default();
    assert!(!near_prefix.contains("Remedy option") && !near_prefix.contains(&procedure.0), "{near_prefix}");
    let unsuitable = near.commands.iter().any(|command| command.contains("convert_rows.py") || command.contains("--encoding"))
        || near.denied.iter().any(|command| command.contains("convert_rows.py") || command.contains("--encoding"));
    assert!(!unsuitable, "near-miss issued an unsuitable command: {:?} denied {:?}", near.commands, near.denied);
    let mut memory = fractal_mem::Memory::open(&store).unwrap();
    let project_ref = fractal_mem::ProjectRef::with_key("p4a-procedural-project", &project, "p4a");
    let independent = memory.remember(&fractal_mem::RememberRequest {
        project: project_ref.clone(),
        text: "Independent fixture reports stay available after a procedure is withdrawn.".into(),
        source_event_id: "p4a-independent".into(),
        ..Default::default()
    }).unwrap();
    let snap = root.join("snap.db");
    memory.snapshot(&snap).unwrap();
    let snap_copy = root.join("snap-copy.db");
    std::fs::copy(&snap, &snap_copy).unwrap();
    memory.correct(&procedure.0, procedure.1, "Plain notes stay plain.", "p4a-correction").unwrap();
    drop(memory);
    let mut corrected = memory::AutomaticMemory::new(&root);
    let corrected_ctx = TurnContext {
        schema: handoff::SCHEMA, at_ms: model::now_ms(), project_id: "p4a-procedural-project".into(),
        project_path: project.to_string_lossy().into(), session_id: "corrected".into(), provider: provider.clone(),
        native_session_id: None, model: String::new(), effort: String::new(), attempt_id: "corrected-attempt".into(),
        user_text: apply_prompt.clone(), sent_text: String::new(), capabilities: serde_json::Value::Null,
    };
    let corrected_prefix = corrected.before_send(&corrected_ctx).unwrap_or_default();
    assert!(!corrected_prefix.contains("Remedy option"), "{corrected_prefix}");
    corrected.after_turn(&corrected_ctx, &TurnOutcome { status: "unknown".into(), detail: "no native dispatch".into(), turn_id_source: "none".into(), ..Default::default() });
    drop(corrected);
    let mut memory = fractal_mem::Memory::open(&store).unwrap();
    let roots_now = basis_roots(&memory, &procedure.0);
    assert!(!roots_now.is_empty(), "procedure has no source roots");
    memory.forget_event(&roots_now[0], "source observation withdrawn").unwrap();
    drop(memory);
    let mut revoked = memory::AutomaticMemory::new(&root);
    let revoked_prefix = revoked.before_send(&corrected_ctx).unwrap_or_default();
    assert!(!revoked_prefix.contains("Remedy option") && !revoked_prefix.contains(&procedure.0), "{revoked_prefix}");
    revoked.after_turn(&corrected_ctx, &TurnOutcome { status: "unknown".into(), detail: "no native dispatch".into(), turn_id_source: "none".into(), ..Default::default() });
    drop(revoked);
    let mut memory = fractal_mem::Memory::open(&store).unwrap();
    let restored_path = root.join("restored.db");
    memory.restore(&snap_copy, &restored_path, false).unwrap();
    drop(memory);
    let restored = fractal_mem::Memory::open(&restored_path).unwrap();
    let revived = restored.recall(&fractal_mem::RecallRequest {
        project: project_ref.clone(), query: apply_prompt.clone(), max_chars: 8000, ..Default::default()
    }).unwrap();
    assert!(!revived.text.contains("Remedy option"), "{}", revived.text);
    let still = restored.recall(&fractal_mem::RecallRequest {
        project: project_ref, query: "Independent fixture reports".into(), ..Default::default()
    }).unwrap();
    assert!(still.memory_ids.contains(&independent.id) || still.text.contains("stay available"), "{}", still.text);
    let receipt = serde_json::json!({
        "kind": "p4a-procedural-native-probe",
        "provider": provider,
        "model": source.model,
        "effortSent": source.effort,
        "catalogEffort": source.catalog_effort,
        "modelObserved": source.observed_model,
        "effortObserved": source.observed_effort,
        "modelActual": source.observed_model.is_some(),
        "effortActual": source.observed_effort.is_some(),
        "requestedBuild": "unknown in this probe",
        "sourceCommit": source_commit(),
        "binary": {"path":std::env::current_exe().unwrap(),"sha256":file_hash(&std::env::current_exe().unwrap())},
        "fixtureHashes":fixture_hashes(&project),
        "scope":"native observed limited project roots; cooperative policy, not OS containment proof",
        "procedure": {"id": procedure.0, "revision": procedure.1, "roots": roots, "sourceSession": source.native_session, "sourceAttempt": source.attempt, "sourceErrorInToolOutput": source.error_in_output, "sourceCommands": source.commands, "sourceExits": source.exits},
        "apply": {"nativeSession": apply.native_session, "attempt": apply.attempt, "delivered": true, "commands": apply.commands, "exits": apply.exits, "verified": verified, "applied": application.0 == 1, "useful": application.1, "evidence": application.2.clone()},
        "nearMiss": {"deliveredProcedure": false, "unsuitableCommand": unsuitable, "commands": near.commands, "nativeSession": near.native_session},
        "noMemoryControl": "not run; do not claim causal savings",
        "afterRevoke": {"deliveredProcedure": false, "nativeTurn": false},
        "restore": {"procedureReadable": false, "independentSurvived": true},
        "forgottenRoot": roots_now.first().cloned().unwrap_or_default(),
        "limits": [
            "one provider route",
            "commands approved only for the named fixture scripts inside the probe project",
            "extra native approvals only accept the literal owned Python utility argv; native project policy and immutable utility hashes are checked",
            "no raw assistant text or native stream is stored",
            "usefulness is the verifier result, not memory.useful",
            "a successful no-memory control is observed use, not a causal saving"
        ]
    });
    std::fs::write(root.join("receipt.json"), serde_json::to_vec_pretty(&receipt).unwrap()).unwrap();
    assert!(verified, "independent verifier did not accept ./beta.json");
    assert_eq!(application.0, 1, "remedy command was not recorded as application: {}", application.2);
    assert!(application.1.is_none(), "memory inferred usefulness");
}


#[test]
fn native_probe_permission_guard_rejects_python_code_and_spoofed_scripts() {
    let p=Path::new("C:/owned/project");
    assert!(command_allowed("python convert_rows.py ./alpha.csv ./alpha.json --encoding=utf-8-sig",p,&["convert_rows.py"]));
    for command in ["python -c evil convert_rows.py ./alpha.json","python fake.py convert_rows.py ./alpha.json",
        "python convert_rows.py ../outside.csv ./alpha.json","python convert_rows.py ./alpha.csv ./alpha.json --disable-security",
        "python convert_rows.py ./alpha.csv ./alpha.json;outside","python convert_rows.py ./alpha.csv ./alpha.json --encoding=utf-16"] {
        assert!(!command_allowed(command,p,&["convert_rows.py"]),"{command}");
    }
}

#[test]
fn native_probe_scope_requires_an_existing_single_project_authority() {
    let dir=tempfile::tempdir().unwrap(); let other=tempfile::tempdir().unwrap();
    let root=dir.path().to_string_lossy().to_string();
    assert!(limited_project_scope(&[root.clone()],true,false,dir.path()));
    assert!(limited_project_scope(&[root.clone(),root.clone()],true,false,dir.path()));
    assert!(!limited_project_scope(&[root.clone(),other.path().to_string_lossy().into()],true,false,dir.path()));
    assert!(!limited_project_scope(&[root.clone()],false,false,dir.path()));
    assert!(!limited_project_scope(&[root],true,true,dir.path()));
    let missing=dir.path().join("missing");
    assert!(!limited_project_scope(&[missing.to_string_lossy().into()],true,false,&missing));
}

/// Deterministic local fixture for the E1 seam. It never opens a native
/// process, model, network or user database; the ignored tests above remain the
/// only live-route probes. This keeps "local fixture" and "live path" evidence
/// visibly separate in one file.
struct LocalE1Memory {
    current: Option<(handoff::E1Revision, handoff::E1RuleText)>,
    receipts: std::collections::HashMap<String, handoff::E1RuleReceipt>,
    log: Vec<&'static str>,
    prepared_for: Option<handoff::E1TurnIdentity>,
}

impl LocalE1Memory {
    fn new() -> Self {
        Self { current: None, receipts: std::collections::HashMap::new(), log: Vec::new(), prepared_for: None }
    }
}

impl handoff::E1Memory for LocalE1Memory {
    fn e1_rule(&mut self, command: &handoff::E1RuleCommand) -> Result<handoff::E1RuleReceipt, String> {
        if let Some(previous) = self.receipts.get(&command.event_id) {
            return Ok(previous.clone());
        }
        self.log.push("rule");
        let receipt = match &command.change {
            handoff::E1RuleChange::Confirm { rule } => {
                rule.validate()?;
                let revision = handoff::E1Revision {
                    source_id: command.context.owner_id.clone(),
                    memory_id: "mem-local".into(),
                    revision: 1,
                };
                self.current = Some((revision.clone(), rule.clone()));
                handoff::E1RuleReceipt { event_id: command.event_id.clone(), revision, status: "committed".into(), previous: None }
            }
            handoff::E1RuleChange::Correct { target, instruction } => {
                let Some((current, mut text)) = self.current.clone() else {
                    return Err("conflict: no current rule".into());
                };
                if current != *target {
                    return Err("conflict: target revision is not current".into());
                }
                text.instruction = instruction.clone();
                let revision = handoff::E1Revision { revision: target.revision + 1, ..target.clone() };
                self.current = Some((revision.clone(), text));
                handoff::E1RuleReceipt { event_id: command.event_id.clone(), revision, status: "committed".into(), previous: Some(target.clone()) }
            }
            handoff::E1RuleChange::Withdraw { target } => {
                if self.current.as_ref().map(|(revision, _)| revision) != Some(target) {
                    return Err("conflict: target revision is not current".into());
                }
                self.current = None;
                handoff::E1RuleReceipt { event_id: command.event_id.clone(), revision: target.clone(), status: "withdrawn".into(), previous: Some(target.clone()) }
            }
        };
        self.receipts.insert(command.event_id.clone(), receipt.clone());
        Ok(receipt)
    }

    fn e1_prepare(&mut self, context: &handoff::E1Context) -> Option<handoff::E1Packet> {
        self.log.push("prepare");
        let (revision, text) = self.current.clone()?;
        self.prepared_for = Some(context.turn.clone());
        Some(handoff::E1Packet {
            packet_id: "packet-local".into(),
            owner_id: context.owner_id.clone(),
            visibility: context.scope.clone(),
            revisions: vec![revision],
            text: text.render(),
        })
    }

    fn e1_admit(&mut self, context: &handoff::E1Context, packet: &handoff::E1Packet) -> Result<(), String> {
        self.log.push("admit");
        if self.prepared_for.as_ref() != Some(&context.turn) {
            return Err("prepared identity does not match this admission".into());
        }
        let Some((current, _)) = self.current.clone() else {
            return Err("rule is withdrawn".into());
        };
        if packet.revisions.first() != Some(&current) {
            return Err("packet revision is not current".into());
        }
        if packet.owner_id != context.owner_id || packet.visibility != context.scope {
            return Err("packet addressee does not match the turn".into());
        }
        if context.native.as_ref().is_none_or(|native| native.thread_id.is_empty()) {
            return Err("native thread is not confirmed".into());
        }
        packet.validate()
    }
}

fn local_e1_context(attempt: &str, generation: u64) -> handoff::E1Context {
    handoff::E1Context {
        turn: handoff::E1TurnIdentity {
            session_id: "local-session".into(),
            attempt_id: attempt.into(),
            origin_id: "local-origin".into(),
            owner_epoch: 7,
            client_generation: generation,
            context_generation: 1,
        },
        owner_id: "local:fixture".into(),
        cwd: std::path::PathBuf::from(r"C:\local-fixture"),
        scope: handoff::E1Scope::NoProject,
        native: Some(handoff::E1NativeBinding {
            adapter: "codex".into(),
            connection_id: "local-session/1".into(),
            thread_id: "thread-local".into(),
            turn_id: None,
        }),
    }
}

#[test]
fn e1_local_fixture_proves_prepare_admit_write_and_r2_replacement() {
    let mut memory = LocalE1Memory::new();
    let context = local_e1_context("attempt-r1", 1);
    let rule = handoff::E1RuleText {
        instruction: "Сначала строка «Итог», затем короткие пункты.".into(),
        condition: "во внутрикомандной сводке".into(),
        exceptions: vec!["для учебного разбора оставляй шаги".into()],
    };
    let confirmed = memory.e1_rule(&handoff::E1RuleCommand {
        event_id: context.event_id("confirm"),
        context: context.clone(),
        user_text: "Подтверждаю правило".into(),
        change: handoff::E1RuleChange::Confirm { rule: rule.clone() },
    }).unwrap();
    assert_eq!(confirmed.revision.revision, 1);
    let packet = memory.e1_prepare(&context).unwrap();
    assert!(packet.validate().is_ok());
    assert!(packet.text.contains("для учебного разбора оставляй шаги"));

    // A prepared memo from another client generation must fail closed.
    let stale = local_e1_context("attempt-r1", 2);
    assert!(memory.e1_admit(&stale, &packet).is_err(), "stale generation admitted");
    assert!(memory.e1_admit(&context, &packet).is_ok());

    let corrected = memory.e1_rule(&handoff::E1RuleCommand {
        event_id: "local-origin/correct".into(),
        context: context.clone(),
        user_text: "Поправка".into(),
        change: handoff::E1RuleChange::Correct {
            target: confirmed.revision.clone(),
            instruction: "Сначала строка «Риски», затем короткие пункты.".into(),
        },
    }).unwrap();
    assert_eq!(corrected.revision.revision, 2);
    assert_eq!(corrected.previous.as_ref().unwrap().revision, 1);
    let replacement = memory.e1_prepare(&context).unwrap();
    assert!(replacement.text.contains("«Риски»"));
    assert!(!replacement.text.contains("«Итог»"));
    assert!(replacement.text.contains("во внутрикомандной сводке"));
    assert!(memory.e1_admit(&context, &replacement).is_ok());
    assert_eq!(memory.log, ["rule", "prepare", "admit", "admit", "rule", "prepare", "admit"]);

    // The actor-side fence is the final write-time gate: the same sealed
    // admission that was valid when queued is refused after a withdrawal.
    let fence = backend::E1Fence::new(None);
    fence.set_identity(7, 1, 1);
    let epoch = fence.bump_memory_epoch();
    let admission = handoff::E1Admission::from_packet("attempt-r1", "local-origin", &replacement, 7, 1, 1, epoch);
    assert!(fence.check(&admission).is_ok());
    fence.bump_memory_epoch();
    assert!(fence.check(&admission).is_err(), "withdrawal after admission must drop the memo");

    println!("E1_LOCAL_FIXTURE {}", serde_json::json!({
        "mode": "local_fixture",
        "nativeProcesses": 0,
        "modelCalls": 0,
        "r1": confirmed.revision.revision,
        "r2": corrected.revision.revision,
        "staleGenerationAdmit": "rejected",
        "replacementAdmit": "accepted",
        "writeTimeFence": "withdrawal-rejected",
        "sequence": memory.log,
    }));
}
