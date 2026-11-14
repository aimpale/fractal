//! CLI door for the trusted user side: start, status, inspect, revoke.
//! Observer commands never acquire the owner lease and never start work.

use fractal_control::authority::{read_status, Owner};
use fractal_control::codex::CodexConfig;
use fractal_control::dsh::DshConfig;
use fractal_control::model::{StartRequest, FilesystemRights};
use fractal_control::runtime::{Runtime, RuntimeConfig};
use fractal_control::store::Store;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

const DEFAULT_CODEX_EXE: &str = r"C:\Users\admin\AppData\Roaming\npm\node_modules\@openai\codex\node_modules\@openai\codex-win32-x64\vendor\x86_64-pc-windows-msvc\bin\codex.exe";
const DEFAULT_CODEX_HOME: &str = r"C:\Users\admin\.codex-arch";
const DEFAULT_DSH_CMD: &str = r"C:\Users\admin\AppData\Local\Programs\DeepSeek Harness\resources\runtime\cli\bin\dsh.cmd";
const DEFAULT_DSH_HOME: &str = r"C:\dsdev";
const DEFAULT_NATIVE_PATCH: &str = r"C:\dsdev\profiles\headless\dsh-architect-20261109.patch.yml";
const DEFAULT_LOCAL_PATCH: &str =
    r"C:\Users\admin\fractal\dev\sol\control-backend-20261112\native-master.patch.yml";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args[0] == "--help" || args[0] == "help" {
        print_usage();
        return ExitCode::SUCCESS;
    }
    let result = match args[0].as_str() {
        "version" => {
            println!(
                "{} {} schema={}",
                env!("CARGO_PKG_NAME"),
                env!("CARGO_PKG_VERSION"),
                fractal_control::model::SCHEMA
            );
            Ok(ExitCode::SUCCESS)
        }
        "start" => command_start(&args[1..]),
        "status" => command_status(&args[1..]),
        "inspect" => command_inspect(&args[1..]),
        "revoke" => command_revoke(&args[1..]),
        other => Err(format!("unknown command {other}")),
    };
    match result {
        Ok(code) => code,
        Err(message) => {
            eprintln!("fractal-control: {message}");
            ExitCode::from(2)
        }
    }
}

fn print_usage() {
    println!(
        "fractal-control {}\n\
         \n\
         Commands:\n\
           start   --home DIR --project NAME --cwd DIR (--task TEXT | --task-file FILE)\n\
                   [--scope TEXT] [--max-assignments N] [--no-continuation]\n\
                   [--authority TEXT] [--model MODEL] [--effort EFFORT]\n\
                   [--timeout-secs N] [--expect TOKEN ...] [--extra TEXT | --extra-file FILE]\n\
                   [--codex-exe PATH] [--codex-home PATH] [--dsh-cmd PATH] [--dsh-home PATH]\n\
                   [--native-patch PATH] [--local-patch PATH] [--proof-dir DIR]\n\
                   [--sandbox read-only|workspace-write|danger-full-access]\n\
                   [--approval-policy on-request|never|...]\n\
                   [--dsh-permission-mode workspace-write|danger-full-access]\n\
           status  --home DIR\n\
           inspect --home DIR --work WORK_ID\n\
           revoke  --home DIR --work WORK_ID [--reason TEXT]\n\
           version\n\
         \n\
         Observer commands (status/inspect) never acquire the owner lease and never start work.",
        env!("CARGO_PKG_VERSION")
    );
}

fn command_start(args: &[String]) -> Result<ExitCode, String> {
    let home = PathBuf::from(required(args, "--home")?);
    let project = required(args, "--project")?;
    let cwd = PathBuf::from(required(args, "--cwd")?);
    let task = if let Some(path) = value(args, "--task-file") {
        std::fs::read_to_string(&path).map_err(|e| format!("cannot read task file: {e}"))?
    } else {
        required(args, "--task")?
    };
    let task = task.trim().to_string();
    if task.is_empty() {
        return Err("task text is empty".into());
    }
    if !cwd.is_dir() { return Err("project cwd is unavailable; no fallback or implicit creation".into()); }
    std::fs::create_dir_all(&home)
        .map_err(|e| format!("cannot create control home: {e}"))?;
    let scope = value(args, "--scope").unwrap_or_else(|| "synthetic control proof".into());
    let max_assignments = value(args, "--max-assignments")
        .map(|v| v.parse::<u32>().map_err(|_| "--max-assignments must be an integer".to_string()))
        .transpose()?
        .unwrap_or(1);
    let continuation = !has(args, "--no-continuation");
    let authority = value(args, "--authority").unwrap_or_else(|| {
        format!(
            "trusted-cli:{}",
            std::env::var("USERNAME").unwrap_or_else(|_| "local-user".into())
        )
    });
    let codex = CodexConfig {
        exe: PathBuf::from(value(args, "--codex-exe").unwrap_or_else(|| DEFAULT_CODEX_EXE.into())),
        home: PathBuf::from(
            value(args, "--codex-home").unwrap_or_else(|| DEFAULT_CODEX_HOME.into()),
        ),
        cwd: cwd.clone(),
        model: value(args, "--model"),
        effort: value(args, "--effort"),
        sandbox: value(args, "--sandbox").unwrap_or_else(|| "read-only".into()),
        approval_policy: value(args, "--approval-policy")
            .unwrap_or_else(|| "on-request".into()),
    };
    let dsh = DshConfig {
        cmd: PathBuf::from(value(args, "--dsh-cmd").unwrap_or_else(|| DEFAULT_DSH_CMD.into())),
        home: PathBuf::from(value(args, "--dsh-home").unwrap_or_else(|| DEFAULT_DSH_HOME.into())),
        cwd: cwd.clone(),
        additional_dirs: Vec::new(),
        native_patch: PathBuf::from(
            value(args, "--native-patch").unwrap_or_else(|| DEFAULT_NATIVE_PATCH.into()),
        ),
        local_patch: PathBuf::from(
            value(args, "--local-patch").unwrap_or_else(|| DEFAULT_LOCAL_PATCH.into()),
        ),
        permission_mode: value(args, "--dsh-permission-mode")
            .unwrap_or_else(|| "read-only".into()),
        approval_policy: "never".into(),
    };
    let timeout = value(args, "--timeout-secs")
        .map(|v| v.parse::<u64>().map_err(|_| "--timeout-secs must be an integer".to_string()))
        .transpose()?
        .unwrap_or(180);
    let extra = if let Some(path) = value(args, "--extra-file") {
        std::fs::read_to_string(&path).map_err(|e| format!("cannot read extra file: {e}"))?
    } else {
        value(args, "--extra").unwrap_or_default()
    };
    let expected_tokens = values(args, "--expect");
    let proof_dir = PathBuf::from(
        value(args, "--proof-dir").unwrap_or_else(|| home.join("proof").display().to_string()),
    );
    let request = StartRequest {
        project,
        cwd: cwd.clone(),
        scope,
        allowed_task: task,
        destination: "dsh".into(),
        primary: "codex".into(),
        max_assignments,
        continuation,
        authority,
        requested_model: codex.model.clone(),
        requested_effort: codex.effort.clone(),
        worker_filesystem: match dsh.permission_mode.as_str() {
            "workspace-write" => FilesystemRights::WorkspaceWrite,
            "read-only" => FilesystemRights::ReadOnly,
            _ => return Err("unsupported worker rights; unconfined writes cannot protect control authority".into()),
        },
        logical_session_id: String::new(),
        native_thread_id: String::new(),
        producer: String::new(),
        zones: Vec::new(),
        session_trust: false,
        explicit_authorization: false,
    };
    let runtime_config = RuntimeConfig {
        codex,
        dsh,
        timeout: Duration::from_secs(timeout),
        primary_extra: extra,
        expected_tokens,
        proof_dir,
        general: false,
        addressed: None,
        stop: None,
    };
    let mut owner = Owner::open(&home).map_err(|e| format!("cannot acquire owner: {e}"))?;
    for note in owner.diagnostics() {
        eprintln!("owner: {note}");
    }
    let start = owner
        .issue_work(&request)
        .map_err(|e| format!("cannot issue work/grant: {e}"))?;
    let work_id = start.work.id.clone();
    eprintln!(
        "control: work={} revision={} grant={} destination={} max_assignments={}",
        work_id, start.revision.revision, start.grant.id, start.grant.destination, start.grant.max_assignments
    );
    let runtime = Runtime::new(&mut owner, &work_id, runtime_config)
        .map_err(|e| format!("runtime preflight: {e}"))?;
    let outcome = runtime.run();
    println!(
        "{}",
        serde_json::to_string_pretty(&outcome).unwrap_or_else(|_| "{}".into())
    );
    let all_passed = outcome.checks.iter().all(|c| c.passed);
    let terminal = matches!(
        outcome.continuation_state.as_deref(),
        Some("completed") | Some("interrupted") | Some("failed")
    );
    if all_passed && terminal {
        Ok(ExitCode::SUCCESS)
    } else {
        eprintln!(
            "control: candidate run not complete; checks passed={}/{} notification={:?} continuation={:?}",
            outcome.checks.iter().filter(|c| c.passed).count(),
            outcome.checks.len(),
            outcome.notification_state,
            outcome.continuation_state
        );
        Ok(ExitCode::from(3))
    }
}

fn command_status(args: &[String]) -> Result<ExitCode, String> {
    let home = PathBuf::from(required(args, "--home")?);
    let status = read_status(&home).map_err(|e| format!("status failed: {e}"))?;
    println!(
        "{}",
        serde_json::to_string_pretty(&status).unwrap_or_else(|_| "{}".into())
    );
    Ok(ExitCode::SUCCESS)
}

fn command_inspect(args: &[String]) -> Result<ExitCode, String> {
    let home = PathBuf::from(required(args, "--home")?);
    let work = required(args, "--work")?;
    let store = Store::open_observer(&home).map_err(|e| format!("inspect failed: {e}"))?;
    let view = store.inspect(&work).map_err(|e| format!("inspect failed: {e}"))?;
    println!(
        "{}",
        serde_json::to_string_pretty(&view).unwrap_or_else(|_| "{}".into())
    );
    Ok(ExitCode::SUCCESS)
}

fn command_revoke(args: &[String]) -> Result<ExitCode, String> {
    let home = PathBuf::from(required(args, "--home")?);
    let work = required(args, "--work")?;
    let reason = value(args, "--reason").unwrap_or_else(|| "trusted revoke request".into());
    let requester = format!(
        "trusted-cli:{}",
        std::env::var("USERNAME").unwrap_or_else(|_| "local-user".into())
    );
    let outcome = Owner::revoke_cli(&home, &work, &reason, &requester)
        .map_err(|e| format!("revoke failed: {e}"))?;
    println!(
        "{}",
        serde_json::to_string_pretty(&outcome).unwrap_or_else(|_| "{}".into())
    );
    if outcome.confirmed {
        Ok(ExitCode::SUCCESS)
    } else {
        // The intent is durable and the live owner checks it before each new
        // effect; this is not a claim of immediate native cancellation.
        Ok(ExitCode::SUCCESS)
    }
}

fn required(args: &[String], name: &str) -> Result<String, String> {
    value(args, name).ok_or_else(|| format!("missing required {name}"))
}

fn value(args: &[String], name: &str) -> Option<String> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == name {
            return iter.next().cloned();
        }
    }
    None
}

fn values(args: &[String], name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == name {
            if let Some(value) = iter.next() {
                out.push(value.clone());
            }
        }
    }
    out
}

fn has(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}
