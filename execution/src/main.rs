//! `fractal` common CLI and internal demand host.

use fractal_execution::client::ensure_host;
use fractal_execution::ipc::Client;
use fractal_execution::model::{new_id, now_ms, AppState, WorkRecord};
use fractal_execution::protocol::{
    CommandEnvelope, HostEvent, Snapshot, WireReply, OP_CHAT_SEND, OP_CHAT_CONFIG, OP_SESSION_PREPARE, OP_SESSION_INSPECT, OP_PROJECT_ENSURE, OP_HISTORY,
    OP_SESSION_CREATE, OP_SHUTDOWN, OP_SNAPSHOT, OP_WORK_INSPECT, OP_WORK_REVOKE,
    OP_WORK_START, OP_WORK_STATUS, OP_WORK_STOP, PROTOCOL,
};
use fractal_execution::{host, store};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args[0] == "--help" || args[0] == "help" {
        usage();
        return ExitCode::SUCCESS;
    }
    let result = match args[0].as_str() {
        "version" => {
            println!(
                "fractal {} protocol={} state_schema={}",
                env!("CARGO_PKG_VERSION"),
                PROTOCOL,
                fractal_execution::STATE_VERSION
            );
            Ok(())
        }
        "codex-post-tool" => {
            let reply = codex_post_tool(&args[1..]).unwrap_or_else(|| json!({}));
            println!("{reply}");
            Ok(())
        }
        "host" => command_host(&args[1..]),
        "proposal-mcp" => fractal_execution::proposal::serve_mcp().map_err(|e|CliError::new(e.to_string())),
        "status" => command_status(&args[1..]),
        "chat" => command_chat(&args[1..]),
        "work" => command_work(&args[1..]),
        "command" => command_raw(&args[1..]),
        "shutdown" => command_shutdown(&args[1..]),
        "doctor" => command_doctor(&args[1..]),
        other => Err(CliError::new(format!("unknown command {other}; run fractal --help"))),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(CliError { message, code }) => {
            eprintln!("fractal: {message}");
            ExitCode::from(code)
        }
    }
}

#[derive(Debug)]
struct CliError {
    message: String,
    code: u8,
}

impl CliError {
    fn new(message: impl Into<String>) -> Self {
        Self { message: message.into(), code: 2 }
    }
    fn code(message: impl Into<String>, code: u8) -> Self {
        Self { message: message.into(), code }
    }
}

impl From<String> for CliError {
    fn from(message: String) -> Self {
        Self::new(message)
    }
}

fn usage() {
    println!(
        "fractal {} — one common local execution entrance\n\
         \n\
         Commands:\n\
           host     --home DIR [--cwd DIR]            internal demand host (foreground)\n\
           codex-post-tool --home DIR --project DIR    trusted read-only Codex PostToolUse hook (stdin JSON)\n\\
           status   --home DIR [--json]               live host or offline read-only state inspection\n\
           chat send --home DIR --text TEXT|--text-file FILE [--session ID|--provider codex|grok|dsh|mlai]\n\
                     [--project DIR] [--model ID] [--effort ID] [--request-id ID] [--wait-secs N]\n\
           chat history --home DIR --session ID [--cursor-file FILE]   bounded JSON page and next cursor\n\
           work start --home DIR --project DIR (--goal TEXT|--goal-file FILE)\n\
                     [--criteria TEXT] [--model ID] [--effort ID] [--from-session ID]\n\
                     [--request-id ID] [--json] [--wait-secs N]\n\
           work start --home DIR --work ID --passport PATH   present an issued passport to its work\n\
           work status|inspect --home DIR [--work ID] [--json]\n\
           work revoke --home DIR --work ID [--reason TEXT]\n\
           work stop   --home DIR [--work ID] [--attempt ID]\n\
           work wait   --home DIR --work ID [--wait-secs N]\n\
           command  --home DIR --op OP [--target-file FILE|--target-json JSON]\n\
                    [--payload-file FILE|--payload-json JSON] [--request-id ID]\n\
           shutdown --home DIR\n\
           doctor   --home DIR                        safe facts only; does not start a host or model\n\
           version\n\
         \n\
         No command selects a fallback home. Future/corrupt authority bytes are refused, not migrated.\n\
         Native Stop, whole-work revoke, native receipt and independent acceptance are separate facts.",
        env!("CARGO_PKG_VERSION")
    );
}

fn value(args: &[String], name: &str) -> Option<String> {
    let prefix = format!("{name}=");
    for (i, arg) in args.iter().enumerate() {
        if let Some(v) = arg.strip_prefix(&prefix) {
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
        if arg == name {
            return args.get(i + 1).cloned();
        }
    }
    None
}

fn has(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

fn required(args: &[String], name: &str) -> Result<String, CliError> {
    value(args, name).ok_or_else(|| CliError::new(format!("missing {name}")))
}

fn read_bounded(path: &str, limit: usize, label: &str) -> Result<String, CliError> {
    let named=Path::new(path);
    let path=if named.is_absolute(){named.to_path_buf()}else{std::env::current_dir().map_err(|e|CliError::new(e.to_string()))?.join(named)};
    fractal_execution::bounded::read_utf8_limited(&path,limit).map_err(|e|CliError::new(format!("{label}: {}",e.message())))
}

/// Read-only receiver for an explicitly trusted project-specific Codex Bash hook.
fn codex_post_tool(args: &[String]) -> Option<Value> {
    use std::io::Read;
    let home = PathBuf::from(value(args, "--home")?);
    let project = value(args, "--project")?;
    if !home.is_absolute() { return None; }
    let mut bytes = Vec::new();
    std::io::stdin().lock().take(32769).read_to_end(&mut bytes).ok()?;
    if bytes.len() > 32768 { return None; }
    let fields = serde_json::from_slice(&bytes).ok()?;
    let address = fractal_execution::codex_tool_hint::hook_address(&fields, &project)?;
    // A native notification is useful only to an already-running Fractal turn.
    let client = Client::attach(&home, "codex-post-tool").ok()?;
    let reply = request(&client, fractal_execution::protocol::OP_CODEX_TOOL_HINT, Value::Null,
        serde_json::to_value(address).ok()?, None, Duration::from_secs(2)).ok()?;
    Some(reply.receipt.result)
}

fn home_arg(args: &[String]) -> Result<PathBuf, CliError> {
    Ok(PathBuf::from(required(args, "--home")?))
}

fn attach(home: &Path, role: &str) -> Result<Client, CliError> {
    ensure_host(home, role).map_err(CliError::new)
}

fn request(
    client: &Client,
    op: &str,
    target: Value,
    payload: Value,
    request_id: Option<String>,
    timeout: Duration,
) -> Result<WireReply, CliError> {
    let request_id = request_id.unwrap_or_else(|| new_id("rpc"));
    let reply = client
        .call(
            CommandEnvelope {
                protocol: PROTOCOL,
                kind: "command".into(),
                request_id,
                op: op.into(),
                target,
                payload,
                expected_seq: None,
                expected_epoch: Some(client.host_epoch),
            },
            timeout,
        )
        .map_err(|e| CliError::new(format!("host request failed: {e}")))?;
    if reply.receipt.outcome != "accepted" {
        return Err(CliError::new(format!(
            "{}: {} ({})",
            reply.receipt.code, reply.receipt.message, reply.receipt.op
        )));
    }
    Ok(reply)
}

fn get_snapshot(client: &Client) -> Result<Snapshot, CliError> {
    let reply = client
        .snapshot()
        .map_err(|e| CliError::new(format!("snapshot failed: {e}")))?;
    reply
        .snapshot
        .ok_or_else(|| CliError::new("host returned no snapshot"))
}

fn active_session(snapshot: &Snapshot) -> Option<&fractal_execution::Session> {
    snapshot.state.active_session()
}

fn find_session<'a>(snapshot: &'a Snapshot, id: &str) -> Option<&'a fractal_execution::Session> {
    snapshot.state.session(id)
}

fn print_work(work: &WorkRecord) {
    println!("WORK {}", work.work_id);
    println!("MODE {}", work.mode);
    println!("SESSION {}", work.session_id);
    println!("STAGE {} ({})", work.stage, work.stage_label);
    println!("TERMINAL {:?} status={}", work.terminal_at_ms, work.terminal_status);
    println!("NEEDS_HUMAN {}", work.needs_human);
    println!("GOAL_SHA256 {}", work.goal_sha256);
    println!("RESULT_STATUS {}", work.result_status);
    println!("DELIVERY {}", work.delivery_state);
    println!("CONTINUATION {}", work.continuation_state);
    println!("CAN_INSPECT {} CAN_REVOKE {} CAN_STOP {}", work.can_inspect, work.can_revoke, work.can_stop);
    if !work.last_error.is_empty() {
        println!("ERROR {}", work.last_error);
    }
    for fact in &work.facts {
        println!(
            "FACT {} = {} [{}; source={}; {}; ref={}]",
            fact.label, fact.value, fact.status, fact.source, fact.epistemic, fact.event_ref
        );
    }
}

fn command_host(args: &[String]) -> Result<(), CliError> {
    let home = home_arg(args)?;
    let cwd = value(args, "--cwd").map(PathBuf::from);
    host::run(host::HostOptions { home, cwd, recovery_grace: std::time::Duration::from_secs(30) }).map_err(CliError::new)
}

fn command_status(args: &[String]) -> Result<(), CliError> {
    let home = home_arg(args)?;
    let json_out = has(args, "--json");
    match observe_status(&home)? {
        StatusObservation::Live(snapshot) => {
            if json_out {
                println!("{}", serde_json::to_string_pretty(&snapshot).unwrap_or_default());
            } else {
                print_snapshot_summary(&snapshot, false);
            }
        },
        StatusObservation::Offline(value) => {
            if json_out {
                println!("{}", serde_json::to_string_pretty(&value).unwrap_or_default());
            } else {
                let version = value.get("version").and_then(Value::as_u64).unwrap_or(0);
                println!("HOST none");
                println!("HOME {}", home.display());
                println!("STATE_VERSION {version} read_only=true");
                if version == 1 || version == 2 || version == 3 {
                    println!("LEGACY state version{version}: inspection only; no migration/native resume");
                }
                let projects = value.get("projects").and_then(Value::as_array).map(|v| v.len()).unwrap_or(0);
                let works = value.get("works").and_then(Value::as_array).map(|v| v.len()).unwrap_or(0);
                println!("PROJECTS {projects} WORKS {works}");
            }
        }
    }
    Ok(())
}

enum StatusObservation { Live(Snapshot), Offline(Value) }

fn observe_status(home:&Path) -> Result<StatusObservation,CliError> {
    // The verified live owner is authoritative even if an atomic state save is
    // between two inspector opens. Disk classification must not gate attach.
    match Client::attach(home,"cli-status") {
        Ok(client) => get_snapshot(&client).map(StatusObservation::Live),
        Err(error) if error.kind()==std::io::ErrorKind::NotFound => {
            store::inspect_offline(home).map(StatusObservation::Offline).map_err(|e|
                CliError::code(format!("offline read-only inspection refused/failed: {e}"),3))
        },
        Err(error) => Err(CliError::code(format!("live_status_unavailable: attach failed (kind={:?}, os_code={:?}); authority was not observed",error.kind(),error.raw_os_error()),3)),
    }
}

fn print_snapshot_summary(snapshot: &Snapshot, json_out: bool) {
    if json_out {
        println!("{}", serde_json::to_string_pretty(snapshot).unwrap_or_default());
        return;
    }
    println!("HOST live epoch={} seq={}", snapshot.host_epoch, snapshot.seq);
    println!("HOME {}", snapshot.home);
    println!("STATUS {}", snapshot.status_line);
    println!("PROCESS {}", snapshot.process_text);
    println!("HISTORY_TRUNCATED {}", snapshot.history_truncated);
    if let Some(project) = snapshot.state.active_project() {
        println!("PROJECT {} {}", project.id, project.path);
    }
    if let Some(session) = active_session(snapshot) {
        println!(
            "SESSION {} provider={} mode={} busy={} draft_chars={}",
            session.id,
            session.provider,
            session.mode,
            session.in_flight.is_some(),
            session.draft.chars().count()
        );
    }
    for work in &snapshot.state.works {
        println!(
            "WORK {} stage={} terminal={} needs_human={}",
            work.work_id,
            work.stage,
            work.terminal_at_ms.is_some(),
            work.needs_human
        );
    }
    for notice in &snapshot.notices {
        println!("NOTICE {notice}");
    }
}

fn command_doctor(args: &[String]) -> Result<(), CliError> {
    let home = home_arg(args)?;
    match store::classify(&home) {
        store::StateClass::Fresh => println!("STATE absent"),
        store::StateClass::Current => println!("STATE current version {}", fractal_execution::STATE_VERSION),
        store::StateClass::Legacy(version) => println!("STATE legacy {version} inspect_only=true"),
        store::StateClass::Future(version) => println!("STATE future {version} refused=true"),
        store::StateClass::Corrupt(_) => println!("STATE corrupt refused=true"),
    }
    let path = home.join(fractal_execution::diagnostics::SNAPSHOT_DIR).join(fractal_execution::diagnostics::SNAPSHOT_FILE);
    match std::fs::read(&path) {
        Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
            Ok(value) => println!("DIAG schema={} bytes={}", value.get("schema").and_then(Value::as_str).unwrap_or("unknown"), bytes.len()),
            Err(_) => println!("DIAG unreadable bytes={}", bytes.len()),
        },
        Err(_) => println!("DIAG absent"),
    }
    println!("doctor reads safe facts only; it does not start a host, a model, or host.shutdown");
    Ok(())
}

fn command_shutdown(args: &[String]) -> Result<(), CliError> {
    let home = home_arg(args)?;
    let client = Client::attach(&home, "cli-shutdown").map_err(|e| CliError::new(e.to_string()))?;
    let mut reply = request(
        &client,
        OP_SHUTDOWN,
        Value::Null,
        Value::Null,
        value(args, "--request-id"),
        Duration::from_secs(10),
    )?;
    reply.receipt.result = wait_shutdown_postcondition(&home, client.host_epoch, Duration::from_secs(5))?;
    println!("{}", serde_json::to_string_pretty(&reply.receipt).unwrap_or_default());
    Ok(())
}

fn wait_shutdown_postcondition(home: &Path, epoch: u64, timeout: Duration) -> Result<Value, CliError> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(state) = store::inspect_offline(home) {
            if state.get("host_epoch_last").and_then(Value::as_u64) != Some(epoch) {
                return Err(CliError::code("shutdown admitted but owner epoch changed; completion unknown, no replay", 3));
            }
            if state.get("clean_shutdown").and_then(Value::as_bool) != Some(true) {
                return Err(CliError::code("shutdown admitted but clean saved state was not observed; completion unknown, no replay", 3));
            }
            return Ok(json!({"observation_source":"cli_offline_state_and_released_owner_lease",
                "host_epoch":epoch,"owner_released":true,"clean_shutdown":true,"observed_at_ms":now_ms()}));
        }
        if Instant::now() >= deadline {
            return Err(CliError::code("shutdown admitted; owner release and clean saved state unconfirmed at deadline; no replay", 3));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChatCompletion { Pending, Completed, Failed, Unconfirmed }

/// The admitted attempt's authoritative outcome is the completion contract.
/// An empty in_flight or a rendered message marked done is not a terminal.
fn chat_completion(session: Option<&fractal_execution::Session>, attempt_id: &str) -> ChatCompletion {
    use fractal_execution::model::OutcomeSource;
    let Some(session) = session else { return ChatCompletion::Unconfirmed; };
    let Some(outcome) = session.last_outcome.as_ref().filter(|outcome| outcome.attempt_id == attempt_id) else {
        return ChatCompletion::Pending;
    };
    if matches!(outcome.state.as_str(), "failed" | "cancelled" | "interrupted" | "refused" | "max_tokens") {
        return ChatCompletion::Failed;
    }
    // Headless dsh emits a final for its native session and exits, with no
    // native turn ID. The host records that terminal on its addressed send.
    let turn_confirmed = match outcome.native_turn_id.as_deref() {
        Some(id) => !id.trim().is_empty(),
        None if session.provider == "dsh" => session.last_sent.as_ref().is_some_and(|sent| {
            sent.attempt_id == attempt_id && sent.stage == "terminal" && sent.native_turn_id.is_empty()
                && Some(sent.native_thread_id.as_str()) == outcome.native_session_id.as_deref()
                && outcome.connection_epoch.is_some_and(|epoch| sent.connection_id == format!("{}/{epoch}", session.id))
        }),
        None => false,
    };
    let identity_confirmed = outcome.native_session_id.as_deref().is_some_and(|id|
        !id.trim().is_empty() && session.native_session_id.as_deref() == Some(id))
        && turn_confirmed
        && outcome.connection_epoch.is_some_and(|epoch| epoch > 0);
    if outcome.state == "completed" && outcome.source == OutcomeSource::NativeTerminal && identity_confirmed {
        ChatCompletion::Completed
    } else {
        ChatCompletion::Unconfirmed
    }
}

fn command_chat(args: &[String]) -> Result<(), CliError> {
    if args.first().map(String::as_str) == Some("history") { return chat_history(&args[1..]); }
    if args.first().map(String::as_str) != Some("send") {
        return Err(CliError::new("usage: fractal chat send --home DIR ..."));
    }
    let args = &args[1..];
    let home = home_arg(args)?;
    let client = attach(&home, "cli-chat")?;
    let mut project_id = None;
    let mut selected_id = value(args, "--session");
    if let Some(cwd) = value(args, "--project") {
        let opened = request(
            &client,
            OP_PROJECT_ENSURE,
            Value::Null,
            json!({"path": cwd}),
            Some(new_id("req")),
            Duration::from_secs(20),
        )?;
        project_id = opened.receipt.result.get("project_id").and_then(Value::as_str).map(str::to_string);
    }
    let mut snapshot = get_snapshot(&client)?;
    if selected_id.is_none() { selected_id = snapshot.state.active_session.clone(); }
    if project_id.is_none() { project_id = selected_id.as_deref().and_then(|id| snapshot.state.project_of_session(id)).map(|p| p.id.clone()); }
    let selected = selected_id.as_deref().and_then(|id| snapshot.state.session(id));
    let provider = value(args, "--provider");
    let needs_session = match (&provider, selected) {
        (Some(p), Some(s)) => &s.provider != p,
        (Some(_), None) => true,
        (None, None) => true,
        _ => false,
    };
    if needs_session {
        let provider = provider.unwrap_or_else(|| "codex".into());
        let created = request(
            &client,
            OP_SESSION_CREATE,
            Value::Null,
            json!({"provider": provider, "project_id": project_id}),
            Some(new_id("req")),
            Duration::from_secs(20),
        )?;
        selected_id = created.receipt.result.get("session_id").and_then(Value::as_str).map(str::to_string);
        if selected_id.is_none() { return Err(CliError::new("session.create returned no exact session_id; send refused")); }
        snapshot = get_snapshot(&client)?;
    }
    let Some(session) = selected_id.as_deref().and_then(|id| snapshot.state.session(id)).cloned() else {
        return Err(CliError::new("exact selected session missing from projection; send refused"));
    };
    let text = if let Some(path) = value(args, "--text-file") {
        read_bounded(&path, 480_000, "chat text file")?
    } else {
        required(args, "--text")?
    };
    let head = request(&client, OP_HISTORY, json!({"session_id":session.id}), json!({"head_only":true}),
        None, Duration::from_secs(10))?;
    let before_messages = head.receipt.result.get("message_count").and_then(Value::as_u64)
        .ok_or_else(|| CliError::new("history head unavailable; send refused"))?;
    let target=json!({"session_id":session.id});
    let mut view:fractal_execution::presentation::SessionView=serde_json::from_value(request(&client,OP_SESSION_INSPECT,target.clone(),json!({}),None,Duration::from_secs(10))?.receipt.result)
        .map_err(|e|CliError::new(format!("session inspect: {e}")))?;
    let choose_model = value(args,"--model").is_some() || value(args,"--effort").is_some();
    if choose_model || matches!(session.provider.as_str(), "dsh" | "mlai" | "grok") {
        request(&client,OP_SESSION_PREPARE,target.clone(),json!({"prewarm_others":false}),None,Duration::from_secs(10))?;
    }
    if choose_model {
        let ready_by=Instant::now()+Duration::from_secs(20);
        while view.config.models.is_empty() && Instant::now()<ready_by {
            std::thread::sleep(Duration::from_millis(50));
            view=serde_json::from_value(request(&client,OP_SESSION_INSPECT,target.clone(),json!({}),None,Duration::from_secs(10))?.receipt.result).map_err(|e|CliError::new(e.to_string()))?;
        }
        if view.config.models.is_empty(){return Err(CliError::new("native catalogue was not confirmed; no model turn sent"));}
        let config=fractal_execution::presentation::ChatConfigRequest{model:value(args,"--model"),effort:value(args,"--effort"),mode:None,expected_config_revision:view.config.revision};
        let applied=request(&client,OP_CHAT_CONFIG,target.clone(),serde_json::to_value(config).unwrap(),None,Duration::from_secs(10))?;
        view.config=serde_json::from_value(applied.receipt.result).map_err(|e|CliError::new(e.to_string()))?;
    }
    let request_id = value(args, "--request-id");
    let reply = request(
        &client,
        OP_CHAT_SEND,
        json!({"session_id": session.id}),
        serde_json::to_value(fractal_execution::presentation::ChatSendRequest{
            text,expected_draft_revision:view.draft_revision,expected_config_revision:view.config.revision,
            client_edit_id:new_id("cli-message"),attachment_refs:Vec::new(),
        }).unwrap(),
        request_id.clone(),
        Duration::from_secs(30),
    )?;
    let receipt = &reply.receipt;
    println!("REQUEST {}", receipt.request_id);
    println!("OUTCOME {}", receipt.outcome);
    println!("SESSION {}", session.id);
    let admitted: fractal_execution::presentation::ChatSendResult = serde_json::from_value(receipt.result.clone())
        .map_err(|_| CliError::code("accepted chat receipt has no valid attempt result; inspect the request before any retry", 3))?;
    if admitted.attempt_id.trim().is_empty() {
        return Err(CliError::code("accepted chat receipt has no attempt_id; inspect the request before any retry", 3));
    }
    println!("ATTEMPT {}", admitted.attempt_id);
    let wait = value(args, "--wait-secs").and_then(|v| v.parse::<u64>().ok()).unwrap_or(240);
    let deadline = Instant::now() + Duration::from_secs(wait);
    let mut final_snapshot = reply.snapshot.unwrap_or(snapshot);
    let mut completion = chat_completion(find_session(&final_snapshot, &session.id), &admitted.attempt_id);
    while completion == ChatCompletion::Pending && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(300));
        final_snapshot = get_snapshot(&client)?;
        completion = chat_completion(find_session(&final_snapshot, &session.id), &admitted.attempt_id);
    }
    let Some(s) = find_session(&final_snapshot, &session.id) else {
        return Err(CliError::new("session disappeared from host projection"));
    };
    println!("NATIVE {:?}", s.native_session_id);
    println!("MODEL {} EFFORT {}", s.model, s.effort);
    let mut failed = false;
    let mut printed = false;
    let mut cursor = Value::Null;
    let mut complete = false;
    for _ in 0..1024 {
        let page = request(&client, OP_HISTORY, json!({"session_id":session.id}),
            json!({"start_index":before_messages,"cursor":cursor}), None, Duration::from_secs(10))?;
        let fragments = page.receipt.result["fragments"].as_array()
            .ok_or_else(|| CliError::new("history page has no fragments"))?;
        for fragment in fragments {
            if fragment["role"] == "you" { continue; }
            printed = true;
            if fragment["body_offset"] == 0 {
                println!("--- {} [{}] {}", fragment["role"].as_str().unwrap_or("unknown"),
                    fragment["status"].as_str().unwrap_or("unknown"), fragment["author"].as_str().unwrap_or("unknown"));
            }
            print!("{}", fragment["body"].as_str().unwrap_or(""));
            if fragment["message_complete"] == true { println!(); }
            if matches!(fragment["status"].as_str(), Some("unknown" | "failed" | "error" | "partial" | "cancelled" | "interrupted")) {
                failed = true;
            }
        }
        if page.receipt.result["complete"] == true { complete = true; break; }
        cursor = page.receipt.result["next"].clone();
        if cursor.is_null() { return Err(CliError::new("incomplete history page has no cursor")); }
    }
    if !complete { return Err(CliError::new("history output page budget exceeded; use chat history to continue")); }
    if !printed {
        println!("STATUS {}", final_snapshot.status_line);
    }
    report_chat_completion(completion, failed, &admitted.attempt_id)
}

fn report_chat_completion(completion: ChatCompletion, had_failed_item: bool, attempt: &str) -> Result<(), CliError> {
    match completion {
        ChatCompletion::Pending | ChatCompletion::Unconfirmed => Err(CliError::code(
            format!("chat attempt {attempt} has no confirmed completed native outcome; inspect unknown/partial output; no retry performed"), 3)),
        ChatCompletion::Failed => Err(CliError::code(
            format!("chat attempt {attempt} ended without success; inspect retained output; no retry performed"), 2)),
        ChatCompletion::Completed if had_failed_item => Err(CliError::code(
            format!("native chat attempt {attempt} completed; its history contains a failed or incomplete item. Check the requested result before any retry"), 2)),
        ChatCompletion::Completed => Ok(()),
    }
}

fn chat_history(args: &[String]) -> Result<(), CliError> {
    let client = attach(&home_arg(args)?, "cli-history")?;
    let session = required(args, "--session")?;
    let cursor: Value = match value(args, "--cursor-file") {
        Some(path) => serde_json::from_str(&read_bounded(&path, 4096, "history cursor")?)
            .map_err(|e| CliError::new(format!("invalid cursor JSON: {e}")))?,
        None => Value::Null,
    };
    let reply = request(&client, OP_HISTORY, json!({"session_id":session}), json!({"cursor":cursor}),
        None, Duration::from_secs(10))?;
    println!("{}", serde_json::to_string_pretty(&reply.receipt.result).map_err(|e| CliError::new(e.to_string()))?);
    Ok(())
}

fn command_work(args: &[String]) -> Result<(), CliError> {
    let Some(sub) = args.first().map(String::as_str) else {
        return Err(CliError::new("usage: fractal work start|status|inspect|revoke|stop|wait ..."));
    };
    let args = &args[1..];
    match sub {
        "start" => work_start(args),
        "status" | "inspect" => work_view(args, sub == "inspect"),
        "revoke" => work_revoke(args),
        "stop" => work_stop(args),
        "wait" => work_wait(args),
        other => Err(CliError::new(format!("unknown work subcommand {other}"))),
    }
}

fn work_start(args: &[String]) -> Result<(), CliError> {
    let home = home_arg(args)?;
    if value(args, "--work").is_some() {
        let work_id = required(args, "--work")?;
        return present_issued_passport(&home, &work_id, args);
    }
    let project = required(args, "--project")?;
    let goal = if let Some(path) = value(args, "--goal-file") {
        read_bounded(&path, 16 * 1024, "work goal")?
    } else {
        required(args, "--goal")?
    };
    if goal.trim().is_empty() {
        return Err(CliError::new("work goal is empty"));
    }
    if goal.len() > 16 * 1024 {
        return Err(CliError::new("work goal exceeds 16 KiB"));
    }
    // A repeat of the same request with another cwd is refused by the host
    // journal before any effect; the read-only look here only reports it.
    if let Some(request_id) = value(args, "--request-id") {
        if let Ok(state) = store::inspect_read_only(&home) {
            let requested = std::fs::canonicalize(&project).unwrap_or_else(|_| PathBuf::from(&project));
            let same_request = state.get("works").and_then(Value::as_array).into_iter().flatten()
                .find(|work| work.get("request_id").and_then(Value::as_str) == Some(request_id.as_str()));
            if let Some(work) = same_request {
                let existing = work.get("project_root").and_then(Value::as_str).unwrap_or("");
                if !existing.is_empty() && Path::new(existing) != requested.as_path() {
                    return Err(CliError::code(format!(
                        "request {request_id} belongs to {existing}; cwd {} conflicts and the host refused it before any effect",
                        requested.display()), 3));
                }
            }
        }
    }
    let client = attach(&home, "cli-work")?;
    // No project.ensure here: the host itself registers the exact project only
    // after every refusal of this command (mode, route conflict, admission), so
    // a refused start never leaves a project behind.
    let from_session = value(args, "--from-session");
    let mut payload = json!({
        "project_path": project,
        "goal": goal,
        "criteria": value(args, "--criteria").unwrap_or_default(),
        "model": value(args, "--model").unwrap_or_default(),
        "effort": value(args, "--effort").unwrap_or_default(),
        "from_session": from_session,
    });
    if let Some(executor) = value(args, "--executor") { payload["executor"] = json!(executor); }
    if let Some(mode) = value(args, "--mode") { payload["mode"] = json!(mode); }
    if has(args, "--authorize") { payload["authorize"] = json!(true); }
    let reply = request(
        &client,
        OP_WORK_START,
        Value::Null,
        payload,
        value(args, "--request-id"),
        Duration::from_secs(60),
    )?;
    if has(args, "--json") {
        println!("{}", serde_json::to_string_pretty(&reply.receipt).unwrap_or_default());
    } else {
        println!("REQUEST {}", reply.receipt.request_id);
        println!("{OUTCOME}", OUTCOME = reply.receipt.outcome);
        println!("{}", serde_json::to_string_pretty(&reply.receipt.result).unwrap_or_default());
    }
    let wait = value(args, "--wait-secs").and_then(|v| v.parse::<u64>().ok());
    if let Some(wait) = wait {
        let work_id = reply
            .receipt
            .result
            .get("work_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if !work_id.is_empty() {
            wait_for_work(&client, &work_id, wait)?;
        }
    }
    Ok(())
}

fn choose_work_id(args: &[String], snapshot: &Snapshot) -> Option<String> {
    value(args, "--work").or_else(|| snapshot.state.live_work().map(|w| w.work_id.clone()))
}

/// The CLI presents a permission the host already issued with a confirmed card
/// decision. It never names an object as its own right: the expected address is
/// read from the host's own record, the named file is compared locally with its
/// bounded bytes, and the host re-verifies the same address before anything is
/// inspected deeply or any project work appears.
fn present_issued_passport(home: &Path, work_id: &str, args: &[String]) -> Result<(), CliError> {
    let path = required(args, "--passport")?;
    let json_out = has(args, "--json");
    let client = attach(home, "cli-work-present")?;
    let view = request(&client, OP_WORK_STATUS, json!({"work_id": work_id}), json!({"work_id": work_id}),
        Some(new_id("req")), Duration::from_secs(20))?;
    let issued_sha = view.receipt.result.get("passport_sha256").and_then(|v| v.as_str()).unwrap_or("").to_ascii_lowercase();
    let issued_source = view.receipt.result.get("passport_source").and_then(|v| v.as_str()).unwrap_or("").to_ascii_lowercase();
    let issued_path = view.receipt.result.get("passport_path").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if issued_sha.is_empty() || issued_source.is_empty() {
        return Err(CliError::code(
            format!("work {work_id} carries no issued passport address; a request cannot introduce one"), 3));
    }
    let issued = json!({"path": issued_path, "sha256": issued_sha, "source": issued_source});
    // The declared canonical address is compared with the issued address
    // before any byte of the presented object is read. A matching digest of a
    // different path never substitutes the address.
    if !fractal_execution::passport::same_address(&path, &issued_path) {
        return Err(CliError::code(format!(
            "presented address {path} is not the issued address {issued_path}; no bytes at the presented path were read"), 3));
    }
    let observed = fractal_execution::passport::read_observed(Path::new(&path))
        .map_err(|reason| CliError::code(format!("presented passport rejected: {reason}"), 3))?;
    if fractal_execution::passport::normalize_sha256(&observed.sha256) != fractal_execution::passport::normalize_sha256(&issued_sha) {
        return Err(CliError::code(format!(
            "presented {} is not the issued address: observed sha256 {} vs issued {} ({}); no project work started",
            observed.path, observed.sha256, issued_sha, issued_path), 3));
    }
    if observed.source != issued_source {
        return Err(CliError::code(format!(
            "presented {} declares source {} but the issued address has {}; no project work started",
            observed.path, observed.source, issued_source), 3));
    }
    let presented = json!({"path": observed.path, "sha256": observed.sha256, "source": observed.source});
    let reply = request(
        &client,
        OP_WORK_START,
        json!({"work_id": work_id}),
        json!({"work_id": work_id, "passport": presented}),
        Some(new_id("req")),
        Duration::from_secs(20),
    )?;
    if json_out {
        println!("{}", serde_json::to_string_pretty(&reply.receipt).unwrap_or_default());
    } else {
        println!("WORK {}", work_id);
        println!("{OUTCOME}", OUTCOME = reply.receipt.outcome);
        println!("PASSPORT {} sha256 {}", observed.path, observed.sha256);
        println!("SOURCE {}", observed.source);
        println!("NEW WORK false");
    }
    Ok(())
}

fn work_view(args: &[String], inspect: bool) -> Result<(), CliError> {
    let home = home_arg(args)?;
    let json_out = has(args, "--json");
    let live_attach = matches!(
        store::classify(&home),
        store::StateClass::Current | store::StateClass::Legacy(_)
    );
    if live_attach {
        if let Ok(client) = Client::attach(&home, "cli-work-view") {
            let snapshot = get_snapshot(&client)?;
            let Some(work_id) = choose_work_id(args, &snapshot) else {
                if json_out {
                    println!("{}", serde_json::to_string_pretty(&snapshot.state.works).unwrap_or_default());
                    return Ok(());
                }
                for work in &snapshot.state.works {
                    print_work(work);
                }
                return Ok(());
            };
            let reply = request(
                &client,
                if inspect { OP_WORK_INSPECT } else { OP_WORK_STATUS },
                json!({"work_id": work_id}),
                Value::Null,
                Some(new_id("req")),
                Duration::from_secs(20),
            )?;
            if json_out {
                println!("{}", serde_json::to_string_pretty(&reply.receipt.result).unwrap_or_default());
            } else if let Ok(work) = serde_json::from_value::<WorkRecord>(reply.receipt.result) {
                print_work(&work);
            }
            return Ok(());
        }
    }
    let state = store::inspect_read_only(&home).map_err(|e| {
        CliError::code(format!("offline work inspection failed: {e}"), 3)
    })?;
    // An addressed offline read shows only that work. A missing address is a
    // refusal, never a reason to print somebody else's state.
    if let Some(work_id) = value(args, "--work") {
        let works = state.get("works").and_then(Value::as_array).cloned().unwrap_or_default();
        let Some(work) = works.into_iter().find(|work| work.get("work_id").and_then(Value::as_str) == Some(work_id.as_str())) else {
            return Err(CliError::code(
                format!("work {work_id} not found in the read-only state at {}; addressed offline view printed no other state", home.display()), 3));
        };
        if json_out {
            println!("{}", serde_json::to_string_pretty(&work).unwrap_or_default());
        } else if let Ok(work) = serde_json::from_value::<WorkRecord>(work) {
            print_work(&work);
        }
        return Ok(());
    }
    if json_out {
        println!("{}", serde_json::to_string_pretty(&state).unwrap_or_default());
    } else {
        println!("HOST none (read-only state inspection; no owner spawn)");
        let works = state.get("works").and_then(Value::as_array).cloned().unwrap_or_default();
        for work in works {
            println!(
                "WORK {} stage={} terminal={}",
                work.get("work_id").and_then(Value::as_str).unwrap_or(""),
                work.get("stage").and_then(Value::as_str).unwrap_or(""),
                work.get("terminal_at_ms").map(|v| !v.is_null()).unwrap_or(false)
            );
        }
    }
    Ok(())
}

fn work_revoke(args: &[String]) -> Result<(), CliError> {
    let home = home_arg(args)?;
    let work_id = required(args, "--work")?;
    let client = attach(&home, "cli-work-revoke")?;
    let reply = request(
        &client,
        OP_WORK_REVOKE,
        json!({"work_id": work_id}),
        json!({"reason": value(args, "--reason").unwrap_or_else(|| "trusted CLI revoke".into())}),
        value(args, "--request-id"),
        Duration::from_secs(20),
    )?;
    println!("{}", serde_json::to_string_pretty(&reply.receipt).unwrap_or_default());
    Ok(())
}

fn work_stop(args: &[String]) -> Result<(), CliError> {
    let home = home_arg(args)?;
    let work_id = required(args, "--work")?;
    let attempt = value(args, "--attempt").unwrap_or_default();
    let client = attach(&home, "cli-work-stop")?;
    let payload = if attempt.is_empty() { json!({}) } else { json!({"attempt_id": attempt}) };
    let reply = request(
        &client,
        OP_WORK_STOP,
        json!({"work_id": work_id}),
        payload,
        value(args, "--request-id"),
        Duration::from_secs(20),
    )?;
    println!("{}", serde_json::to_string_pretty(&reply.receipt).unwrap_or_default());
    Ok(())
}

fn work_wait(args: &[String]) -> Result<(), CliError> {
    let home = home_arg(args)?;
    let work_id = required(args, "--work")?;
    let wait = value(args, "--wait-secs").and_then(|v| v.parse::<u64>().ok()).unwrap_or(1800);
    let client = attach(&home, "cli-work-wait")?;
    wait_for_work(&client, &work_id, wait)
}

fn wait_for_work(client: &Client, work_id: &str, wait_secs: u64) -> Result<(), CliError> {
    let deadline = Instant::now() + Duration::from_secs(wait_secs);
    while Instant::now() < deadline {
        let snapshot = get_snapshot(client)?;
        let Some(work) = snapshot.state.work(work_id) else {
            return Err(CliError::new(format!("work {work_id} not found")));
        };
        if work.terminal_at_ms.is_some() || work.revoke_adopted_at_ms.is_some() {
            print_work(work);
            let unresolved = work.stage == "unknown"
                || work.stage == "failed"
                || work.terminal_status == "unknown"
                || work.terminal_status == "result_failed"
                || work.result_status == "failed"
                || work.result_status == "partial"
                || work.needs_human;
            if unresolved {
                return Err(CliError::code(
                    "work terminal with failed/partial/unknown/needs-human facts; independent acceptance not established and no retry is performed",
                    3,
                ));
            }
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(400));
    }
    Err(CliError::code("work wait deadline reached; outcome remains open/unknown", 3))
}

fn command_raw(args: &[String]) -> Result<(), CliError> {
    let home = home_arg(args)?;
    let op = required(args, "--op")?;
    let target = json_source(args, "--target-file", "--target-json")?.unwrap_or(Value::Null);
    let payload = json_source(args, "--payload-file", "--payload-json")?.unwrap_or(Value::Null);
    let client = attach(&home, "cli-technical")?;
    let reply = request(
        &client,
        &op,
        target,
        payload,
        value(args, "--request-id"),
        Duration::from_secs(60),
    )?;
    println!("{}", serde_json::to_string_pretty(&reply.receipt).unwrap_or_default());
    Ok(())
}

fn json_source(args: &[String], file: &str, inline: &str) -> Result<Option<Value>, CliError> {
    if let Some(path) = value(args, file) {
        let text = read_bounded(&path, 1024 * 1024, "JSON file")?;
        return serde_json::from_str(&text)
            .map(Some)
            .map_err(|e| CliError::new(format!("{file} is not JSON: {e}")));
    }
    if let Some(text) = value(args, inline) {
        if text.len() > 1024 * 1024 {
            return Err(CliError::new("inline JSON exceeds 1 MiB"));
        }
        return serde_json::from_str(&text)
            .map(Some)
            .map_err(|e| CliError::new(format!("{inline} is not JSON: {e}")));
    }
    Ok(None)
}

#[allow(dead_code)]
fn _unused(_: &AppState, _: HostEvent) {
    let _ = (now_ms(), OP_SNAPSHOT);
}

#[cfg(all(test,windows))]
mod status_tests {
    use super::*;

    #[test]
    fn shutdown_completion_requires_released_owner_clean_state_and_same_epoch() {
        let dir=tempfile::tempdir().unwrap();let home=dir.path();
        let lease=store::claim_home(home).unwrap();
        let mut state=AppState::fresh();state.host_epoch_last=7;state.clean_shutdown=true;
        store::save(home,&state).unwrap();
        assert_eq!(wait_shutdown_postcondition(home,7,Duration::ZERO).unwrap_err().code,3);
        drop(lease);
        assert_eq!(wait_shutdown_postcondition(home,7,Duration::ZERO).unwrap()["owner_released"],json!(true));
        assert!(wait_shutdown_postcondition(home,8,Duration::ZERO).unwrap_err().message.contains("epoch changed"));
        state.clean_shutdown=false;store::save(home,&state).unwrap();
        assert!(wait_shutdown_postcondition(home,7,Duration::ZERO).unwrap_err().message.contains("clean saved state"));
    }

    #[test]
    fn status_prefers_verified_live_ipc_even_when_disk_classification_fails() {
        let dir=tempfile::tempdir().unwrap();let home=dir.path();
        std::fs::create_dir(home.join("state")).unwrap();
        std::fs::write(store::state_path(home),b"atomic-replacement-inspector-fault").unwrap();
        assert!(matches!(store::classify(home),store::StateClass::Corrupt(_)));
        let server=fractal_execution::ipc::start_server(home,91).unwrap();
        let deadline=Instant::now()+Duration::from_secs(3);
        loop {
            if let Ok(probe)=Client::attach(home,"fixture-listener-ready") {drop(probe);break;}
            assert!(Instant::now()<deadline);std::thread::sleep(Duration::from_millis(5));
        }
        let snapshot=Snapshot{protocol:PROTOCOL,kind:"snapshot".into(),home:std::fs::canonicalize(home).unwrap().to_string_lossy().into_owned(),host_epoch:91,seq:4,
            state:AppState::fresh(),catalogs:Default::default(),contexts:Default::default(),connected_sessions:vec![],permissions:vec![],status_line:String::new(),
            process_label:String::new(),process_text:String::new(),notices:vec![],history_truncated:false,runtime:Default::default(),runtime_truncated:false};
        let peer=std::thread::spawn(move || {
            let deadline=Instant::now()+Duration::from_secs(4);
            loop {
                assert!(Instant::now()<deadline,"status never queried the live owner");
                match server.incoming.recv_timeout(Duration::from_millis(100)) {
                    Ok(fractal_execution::ipc::ServerIncoming::Command{command,reply,..}) => {
                        assert_eq!(command.op,OP_SNAPSHOT);
                        reply.send(WireReply{protocol:PROTOCOL,kind:"reply".into(),receipt:fractal_execution::CommandReceipt::accepted(&command.request_id,&command.op,4,"fixture"),snapshot_seq:4,snapshot:Some(snapshot)}).unwrap();
                        std::thread::sleep(Duration::from_millis(10));server.stop();break;
                    },
                    Ok(fractal_execution::ipc::ServerIncoming::Connected{..})
                    |Ok(fractal_execution::ipc::ServerIncoming::Disconnected{..})
                    |Err(std::sync::mpsc::RecvTimeoutError::Timeout)=>{},
                    Err(_)=>panic!("fixture server closed"),
                }
            }
        });
        let observed=observe_status(home).unwrap_or_else(|e|panic!("{}",e.message));
        let StatusObservation::Live(snapshot)=observed else {panic!("live owner was replaced by offline state")};
        assert_eq!(snapshot.host_epoch,91);assert_eq!(snapshot.state.version,4);
        peer.join().unwrap();
    }

    #[test]
    fn status_missing_endpoint_does_not_replace_a_held_owner_with_offline_state() {
        let dir=tempfile::tempdir().unwrap();let home=dir.path();
        let lease=store::claim_home(home).unwrap();store::save(home,&AppState::fresh()).unwrap();
        let error=match observe_status(home) {Err(e)=>e,Ok(_)=>panic!("live lease was hidden by offline fallback")};
        assert_eq!(error.code,3);assert!(error.message.contains("owner_unavailable"));
        drop(lease);
        assert!(matches!(observe_status(home),Ok(StatusObservation::Offline(_))));
    }

    #[test]
    fn status_of_a_missing_home_is_read_only() {
        let dir=tempfile::tempdir().unwrap();let home=dir.path().join("absent-home");
        assert!(observe_status(&home).is_err());assert!(!home.exists());
    }
}

#[cfg(all(test, windows))]
mod chat_completion_tests {
    use super::*;
    use fractal_execution::model::{ObservedOutcome, OutcomeSource};
    use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};

    fn outcome(attempt: &str, state: &str, source: OutcomeSource) -> ObservedOutcome {
        ObservedOutcome { attempt_id: attempt.into(), state: state.into(), source, observed_at: 1,
            connection_epoch: Some(1), native_session_id: Some("fixture-native".into()),
            native_turn_id: Some("fixture-turn".into()), cause: None }
    }

    fn session() -> fractal_execution::Session {
        let mut session = fractal_execution::Session::new("codex", "fixture");
        session.native_session_id = Some("fixture-native".into());
        session
    }

    #[test]
    fn completed_turn_and_intermediate_failure_are_reported_separately() {
        let mixed = super::report_chat_completion(super::ChatCompletion::Completed, true, "turn-a").unwrap_err();
        assert_eq!(mixed.code, 2);
        assert!(mixed.message.contains("turn-a completed"));
        assert!(mixed.message.contains("item"));
        let unknown = super::report_chat_completion(super::ChatCompletion::Unconfirmed, true, "turn-b").unwrap_err();
        assert_eq!(unknown.code, 3);
        assert!(!unknown.message.contains("turn-b completed"));
        assert!(super::report_chat_completion(super::ChatCompletion::Completed, false, "turn-c").is_ok());
    }

    #[test]
    fn headless_dsh_requires_its_matching_terminal_send_instead_of_a_native_turn_id() {
        let mut session = fractal_execution::Session::new("dsh", "fixture");
        session.native_session_id = Some("fixture-native".into());
        let mut completed = outcome("issued", "completed", OutcomeSource::NativeTerminal);
        completed.native_turn_id = None;
        session.last_outcome = Some(completed);
        let sent = fractal_execution::model::SentTurn {
            attempt_id: "issued".into(), stage: "terminal".into(), native_thread_id: "fixture-native".into(),
            connection_id: format!("{}/1", session.id), ..Default::default()
        };
        assert_eq!(chat_completion(Some(&session), "issued"), ChatCompletion::Unconfirmed);
        session.last_sent = Some(sent.clone());
        assert_eq!(chat_completion(Some(&session), "issued"), ChatCompletion::Completed);
        for changed in [
            fractal_execution::model::SentTurn { stage: "written".into(), ..sent.clone() },
            fractal_execution::model::SentTurn { native_thread_id: "another".into(), ..sent.clone() },
            fractal_execution::model::SentTurn { attempt_id: "another".into(), ..sent.clone() },
            fractal_execution::model::SentTurn { connection_id: format!("{}/2", session.id), ..sent },
        ] {
            session.last_sent = Some(changed);
            assert_eq!(chat_completion(Some(&session), "issued"), ChatCompletion::Unconfirmed);
        }
    }

    #[test]
    fn only_matching_confirmed_native_completion_is_success() {
        let mut session = session();
        session.last_outcome = Some(outcome("issued", "completed", OutcomeSource::NativeTerminal));
        assert_eq!(chat_completion(Some(&session), "issued"), ChatCompletion::Completed);
        assert_eq!(chat_completion(Some(&session), "foreign"), ChatCompletion::Pending);
        for source in [OutcomeSource::Recovery, OutcomeSource::TransportFailure, OutcomeSource::AdapterRejection, OutcomeSource::HostPreDispatchStop] {
            session.last_outcome = Some(outcome("issued", "completed", source));
            assert_eq!(chat_completion(Some(&session), "issued"), ChatCompletion::Unconfirmed);
        }
        for field in ["native_session", "native_turn", "connection"] {
            let mut observed = outcome("issued", "completed", OutcomeSource::NativeTerminal);
            match field { "native_session" => observed.native_session_id = Some("another-native".into()),
                "native_turn" => observed.native_turn_id = Some(" ".into()), _ => observed.connection_epoch = None }
            session.last_outcome = Some(observed);
            assert_eq!(chat_completion(Some(&session), "issued"), ChatCompletion::Unconfirmed, "{field}");
        }
        for state in ["failed", "cancelled", "interrupted", "refused", "max_tokens"] {
            session.last_outcome = Some(outcome("issued", state, OutcomeSource::NativeTerminal));
            assert_eq!(chat_completion(Some(&session), "issued"), ChatCompletion::Failed, "{state}");
        }
        session.last_outcome = Some(outcome("issued", "unknown", OutcomeSource::TransportFailure));
        assert_eq!(chat_completion(Some(&session), "issued"), ChatCompletion::Unconfirmed);
        session.last_outcome = None;
        session.in_flight = None;
        assert_eq!(chat_completion(Some(&session), "issued"), ChatCompletion::Pending);
        assert_eq!(chat_completion(None, "issued"), ChatCompletion::Unconfirmed);
    }

    #[derive(Clone, Copy)]
    enum Case { UnknownErrorDone, Completed, Foreign, Missing, Unproven, Failed, QueuedThenComplete }

    fn snapshot(state: AppState) -> Snapshot {
        Snapshot { protocol: PROTOCOL, kind: "snapshot".into(), home: "fixture".into(), host_epoch: 92, seq: 1,
            state, catalogs: Default::default(), contexts: Default::default(), connected_sessions: vec![],
            permissions: vec![], status_line: "fixture".into(), process_label: String::new(), process_text: String::new(),
            notices: vec![], history_truncated: false, runtime: Default::default(), runtime_truncated: false }
    }

    fn inspection(session: &fractal_execution::Session) -> Value {
        json!({"summary": {"id": session.id, "project_id": null, "title": "fixture", "provider": "codex",
            "updated_at": 0, "message_count": 0, "draft_revision": 0, "config_revision": 0, "mode": "chat", "work_id": null, "recovery_state": "idle"},
            "draft": "", "draft_revision": 0, "attachment_refs": [],
            "config": {"revision": 0, "requested_model": "", "requested_effort": "", "requested_mode": null,
                "effective_model": null, "effective_effort": null, "effective_mode": null, "pending": false, "models": [], "modes": [], "session_trust": false},
            "runtime": {"session_id": session.id, "actor_id": null, "attempt_id": null, "connection_epoch": null,
                "host_epoch": 92, "phase": "idle", "busy": false, "ready": true, "observed_at": 0, "cause": null, "timings": []},
            "permissions": [], "commands_status": "unknown", "commands": [], "attachment_capabilities": [],
            "recovery": {"state": "idle", "reason": null, "can_reattach": false, "can_continue": false,
                "continuation_kind": null, "basis_revision": 0}, "instructions": []})
    }

    /// Exercises the actual CLI send/wait/history consumer against an owned IPC
    /// producer. The producer emits no native commands and never starts a model.
    fn exercise(case: Case) -> (Result<(), CliError>, usize, usize) {
        let directory = tempfile::tempdir().unwrap();
        let home = directory.path().to_path_buf();
        let mut state = AppState::default_for(&home);
        let id = state.new_session("codex").unwrap();
        state.session_mut(&id).unwrap().native_session_id = Some("fixture-native".into());
        let initial = snapshot(state.clone());
        let inspect = inspection(state.session(&id).unwrap());
        let server = fractal_execution::ipc::start_server(&home, 92).unwrap();
        let ready_by = Instant::now() + Duration::from_secs(3);
        loop {
            if let Ok(client) = Client::attach(&home, "cli-fixture-ready") { drop(client); break; }
            assert!(Instant::now() < ready_by);
            std::thread::sleep(Duration::from_millis(5));
        }
        let sends = Arc::new(AtomicUsize::new(0));
        let polls = Arc::new(AtomicUsize::new(0));
        let (sends_peer, polls_peer) = (sends.clone(), polls.clone());
        let session_id = id.clone();
        let peer = std::thread::spawn(move || {
            let mut sent = false;
            let deadline = Instant::now() + Duration::from_secs(6);
            let observed = |case: Case, final_poll: bool| {
                let mut state = state.clone();
                state.session_mut(&id).unwrap().last_outcome = match case {
                    Case::UnknownErrorDone => { let mut o = outcome("issued", "unknown", OutcomeSource::TransportFailure); o.native_turn_id = None; Some(o) },
                    Case::Completed => Some(outcome("issued", "completed", OutcomeSource::NativeTerminal)),
                    Case::Foreign => Some(outcome("another-attempt", "completed", OutcomeSource::NativeTerminal)),
                    Case::Unproven => { let mut o = outcome("issued", "completed", OutcomeSource::NativeTerminal); o.native_turn_id = None; Some(o) },
                    Case::Failed => Some(outcome("issued", "failed", OutcomeSource::NativeTerminal)),
                    Case::QueuedThenComplete if final_poll => Some(outcome("issued", "completed", OutcomeSource::NativeTerminal)),
                    _ => None,
                };
                snapshot(state)
            };
            loop {
                assert!(Instant::now() < deadline, "CLI consumer did not finish its finite fixture");
                let incoming = match server.incoming.recv_timeout(Duration::from_millis(100)) {
                    Ok(value) => value, Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(error) => panic!("fixture closed: {error}"),
                };
                let fractal_execution::ipc::ServerIncoming::Command { command, reply, .. } = incoming else { continue; };
                let mut receipt = fractal_execution::CommandReceipt::accepted(&command.request_id, &command.op, 1, "fixture");
                let mut current = None;
                let mut done = false;
                match command.op.as_str() {
                    OP_SNAPSHOT => current = Some(if sent {
                        let poll = polls_peer.fetch_add(1, Ordering::SeqCst) + 1;
                        observed(case, poll >= 2)
                    } else { initial.clone() }),
                    OP_SESSION_INSPECT => receipt.result = inspect.clone(),
                    OP_CHAT_SEND => {
                        assert_eq!(sends_peer.fetch_add(1, Ordering::SeqCst), 0, "a CLI wait must not resend");
                        sent = true;
                        receipt.result = json!({"attempt_id": "issued", "config_revision": 0,
                            "draft_ack": {"session_id": id, "draft_revision": 0, "client_edit_id": "fixture", "cleared": false}});
                        current = Some(observed(case, false));
                    },
                    OP_HISTORY if command.payload["head_only"] == true => receipt.result = json!({"message_count": 0}),
                    OP_HISTORY => {
                        receipt.result = if matches!(case, Case::UnknownErrorDone) {
                            json!({"fragments": [{"role": "error", "status": "done", "author": "SYSTEM", "body_offset": 0,
                                "body": "resume outcome unknown; no replay", "message_complete": true}], "complete": true, "next": null})
                        } else { json!({"fragments": [], "complete": true, "next": null}) };
                        done = true;
                    },
                    other => panic!("unexpected effect {other}"),
                }
                reply.send(WireReply { protocol: PROTOCOL, kind: "reply".into(), receipt, snapshot_seq: 1, snapshot: current }).unwrap();
                if done { std::thread::sleep(Duration::from_millis(10)); server.stop(); break; }
            }
        });
        let wait = if matches!(case, Case::Foreign | Case::Missing) { "0" } else { "2" };
        let args = vec!["send".into(), "--home".into(), home.to_string_lossy().into_owned(),
            "--session".into(), session_id, "--text".into(), "fixture".into(), "--wait-secs".into(), wait.into()];
        let result = command_chat(&args);
        peer.join().unwrap();
        (result, sends.load(Ordering::SeqCst), polls.load(Ordering::SeqCst))
    }

    #[test]
    fn real_cli_consumer_rejects_unknown_error_done_without_replay() {
        let (result, sends, _) = exercise(Case::UnknownErrorDone);
        let error = result.unwrap_err();
        assert_eq!(error.code, 3);
        assert!(error.message.contains("issued") && error.message.contains("no retry"));
        assert_eq!(sends, 1);
    }

    #[test]
    fn real_cli_consumer_requires_its_own_complete_proven_outcome() {
        let (result, sends, _) = exercise(Case::Completed);
        assert!(result.is_ok()); assert_eq!(sends, 1);
        for case in [Case::Foreign, Case::Missing, Case::Unproven] {
            let (result, sends, _) = exercise(case);
            assert_eq!(result.unwrap_err().code, 3); assert_eq!(sends, 1);
        }
        let (result, sends, _) = exercise(Case::Failed);
        assert_eq!(result.unwrap_err().code, 2); assert_eq!(sends, 1);
    }

    #[test]
    fn real_cli_consumer_waits_through_queued_empty_in_flight() {
        let (result, sends, polls) = exercise(Case::QueuedThenComplete);
        assert!(result.is_ok()); assert_eq!(sends, 1); assert!(polls >= 2);
    }
}
