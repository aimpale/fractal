use fractal_mem::*;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Debug, Default)]
struct Cli {
    cmd: String,
    flags: HashMap<String, Vec<String>>,
    free: Vec<String>,
    json: bool,
}

impl Cli {
    fn flag(&self, name: &str) -> Option<&str> {
        self.flags
            .get(name)
            .and_then(|v| v.last())
            .map(|s| s.as_str())
    }
    fn has(&self, name: &str) -> bool {
        self.flags.contains_key(name)
    }
    fn required(&self, name: &str) -> Result<&str> {
        self.flag(name)
            .ok_or_else(|| MemError::Invalid(format!("missing --{name}")))
    }
    fn text(&self, name: &str) -> String {
        self.flag(name)
            .map(|s| s.to_string())
            .unwrap_or_else(|| self.free.join(" "))
    }
}

fn main() {
    let cli = match parse_cli() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("fractal-mem: {e}");
            std::process::exit(2);
        }
    };
    if let Err(e) = run(&cli) {
        if cli.json {
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({"ok": false, "error": e.to_string()}))
                    .unwrap_or_else(|_| "{\"ok\":false}".into())
            );
        }
        eprintln!("fractal-mem: {e}");
        std::process::exit(1);
    }
}

fn parse_cli() -> Result<Cli> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut cli = Cli::default();
    if args.is_empty() {
        return Err(MemError::Invalid(
            "usage: fractal-mem <init|status|verify|begin|delivered|cancel|complete|recall|remember|correct|retract|forget|snapshot|restore|list|housekeeping|inspect-legacy|mark-applied> [flags]"
                .into(),
        ));
    }
    cli.cmd = args[0].clone();
    let mut i = 1;
    while i < args.len() {
        let a = &args[i];
        if a == "--json" {
            cli.json = true;
            i += 1;
            continue;
        }
        if let Some(rest) = a.strip_prefix("--") {
            let (key, value) = if let Some((k, v)) = rest.split_once('=') {
                (k.to_string(), v.to_string())
            } else if i + 1 < args.len() && !args[i + 1].starts_with("--") {
                (rest.to_string(), args[i + 1].clone())
            } else {
                (rest.to_string(), "true".to_string())
            };
            cli.flags.entry(key).or_default().push(value);
            i += if a.contains('=') { 1 } else if i + 1 < args.len() && !args[i + 1].starts_with("--") { 2 } else { 1 };
            continue;
        }
        cli.free.push(a.clone());
        i += 1;
    }
    Ok(cli)
}

fn default_db() -> PathBuf {
    if let Ok(p) = std::env::var("FRACTAL_MEM_DB") {
        return PathBuf::from(p);
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(local).join("Fractal").join("mem").join("store.db");
    }
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(".fractal-mem")
        .join("store.db")
}

fn open_mem(cli: &Cli) -> Result<Memory> {
    let db = cli
        .flag("db")
        .map(PathBuf::from)
        .unwrap_or_else(default_db);
    match cli.flag("guard") {
        Some(g) => Memory::open_with_guard(&db, g),
        None => Memory::open(&db),
    }
}

fn project(cli: &Cli) -> ProjectRef {
    let path = cli.flag("project").unwrap_or(".");
    let name = cli.flag("name").unwrap_or("");
    match cli.flag("project-key") {
        Some(key) => ProjectRef::with_key(key, path, name),
        None => ProjectRef::for_path(path),
    }
}

fn print_data(cli: &Cli, data: Value) -> Result<()> {
    if cli.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({"ok": true, "data": data}))?
        );
    } else {
        println!("{}", serde_json::to_string_pretty(&data)?);
    }
    Ok(())
}

fn run(cli: &Cli) -> Result<()> {
    match cli.cmd.as_str() {
        "init" => {
            let m = open_mem(cli)?;
            print_data(cli, serde_json::to_value(m.status()?)?)
        }
        "status" => {
            let m = open_mem(cli)?;
            print_data(cli, serde_json::to_value(m.status()?)?)
        }
        "verify" => {
            let m = open_mem(cli)?;
            let v = m.verify()?;
            let ok = v.ok;
            print_data(cli, serde_json::to_value(v)?)?;
            if !ok {
                return Err(MemError::Verify("store did not verify".into()));
            }
            Ok(())
        }
        "repair-fts" => {
            let m = open_mem(cli)?;
            m.repair_fts()?;
            print_data(cli, json!({"repaired": true}))
        }
        "housekeeping" => {
            let mut m = open_mem(cli)?;
            print_data(cli, serde_json::to_value(m.housekeeping()?)?)
        }
        "begin" => {
            let mut m = open_mem(cli)?;
            let prompt = cli
                .flag("prompt")
                .map(|s| s.to_string())
                .unwrap_or_else(|| cli.text("prompt"));
            let req = BeginTurn {
                project: project(cli),
                session_key: cli.flag("session").unwrap_or("default").into(),
                consumer: cli.flag("consumer").unwrap_or("cli").into(),
                prompt,
                user_authority: cli.has("authority"),
                global_allowed: cli.has("global"),
                ..Default::default()
            };
            let b = m.begin_turn(&req)?;
            print_data(cli, serde_json::to_value(b)?)
        }
        "delivered" => {
            let mut m = open_mem(cli)?;
            let turn = cli.required("turn")?.to_string();
            let rev: i64 = cli.required("revision")?.parse().map_err(|_| {
                MemError::Invalid("--revision must be an integer".into())
            })?;
            let new = m.mark_delivered(&turn, rev)?;
            print_data(cli, json!({"turn": turn, "revision": new, "state": "delivered"}))
        }
        "cancel" => {
            let mut m = open_mem(cli)?;
            let turn = cli.required("turn")?.to_string();
            let rev: i64 = cli.required("revision")?.parse().map_err(|_| {
                MemError::Invalid("--revision must be an integer".into())
            })?;
            let new = m.cancel_turn(&turn, rev, cli.flag("reason").unwrap_or("cancelled"))?;
            print_data(cli, json!({"turn": turn, "revision": new, "state": "cancelled"}))
        }
        "complete" => {
            let mut m = open_mem(cli)?;
            let turn = cli.required("turn")?.to_string();
            let rev: i64 = cli.required("revision")?.parse().map_err(|_| {
                MemError::Invalid("--revision must be an integer".into())
            })?;
            let outcome = Outcome::parse(cli.required("outcome")?).ok_or_else(|| {
                MemError::Invalid("--outcome must be success|failure|cancelled|unknown".into())
            })?;
            let tools: Vec<ToolObservation> = match cli.flag("tools-file") {
                Some(path) => serde_json::from_slice(&std::fs::read(path)?)?,
                None => Vec::new(),
            };
            let completion = TurnCompletion {
                turn_id: turn,
                expected_revision: rev,
                outcome,
                user_message: cli.flag("user").map(|s| s.to_string()),
                user_authority: cli.has("authority"),
                assistant_text: cli.flag("assistant").unwrap_or("").into(),
                tool_results: tools,
                outcome_evidence: cli.flag("evidence").unwrap_or("").into(),
            };
            let r = m.complete_turn(&completion)?;
            print_data(cli, serde_json::to_value(r)?)
        }
        "recall" => {
            let m = open_mem(cli)?;
            let req = RecallRequest {
                project: project(cli),
                query: cli.required("query")?.into(),
                global_allowed: cli.has("global"),
                ..Default::default()
            };
            let b = m.recall(&req)?;
            print_data(cli, serde_json::to_value(b)?)
        }
        "remember" => {
            let mut m = open_mem(cli)?;
            let text = cli.text("text");
            if text.trim().is_empty() {
                return Err(MemError::Invalid("--text is required".into()));
            }
            let req = RememberRequest {
                project: project(cli),
                text,
                title: cli.flag("title").unwrap_or("").into(),
                kind: cli.flag("kind").unwrap_or("fact").into(),
                scope: cli.flag("scope").unwrap_or("project").into(),
                evidence: cli.flag("evidence").unwrap_or("user_asserted").into(),
                conditions: cli.flag("conditions").unwrap_or("").into(),
                tags: cli.flag("tags").unwrap_or("").into(),
                source_event_id: cli.flag("source-event").unwrap_or("").into(),
                source_kind: "user_cli".into(),
                global_allowed: cli.has("global-allowed"),
            };
            let rec = m.remember(&req)?;
            print_data(cli, serde_json::to_value(rec)?)
        }
        "correct" => {
            let mut m = open_mem(cli)?;
            let id = cli.required("id")?.to_string();
            let rev: i64 = cli.required("revision")?.parse().map_err(|_| {
                MemError::Invalid("--revision must be an integer".into())
            })?;
            let text = cli.text("text");
            let new_id = m.correct(&id, rev, &text, cli.flag("source-event").unwrap_or(""))?;
            print_data(cli, json!({"id": id, "corrected_id": new_id}))
        }
        "retract" => {
            let mut m = open_mem(cli)?;
            let id = cli.required("id")?.to_string();
            let rev: i64 = cli.required("revision")?.parse().map_err(|_| {
                MemError::Invalid("--revision must be an integer".into())
            })?;
            let new = m.retract(&id, rev, cli.flag("reason").unwrap_or("retracted"))?;
            print_data(cli, json!({"id": id, "revision": new, "status": "retracted"}))
        }
        "forget" => {
            let mut m = open_mem(cli)?;
            let id = cli.required("id")?.to_string();
            let r = m.forget(&id, cli.flag("reason").unwrap_or("user forget"))?;
            print_data(cli, serde_json::to_value(r)?)
        }
        "forget-event" => {
            let mut m = open_mem(cli)?;
            let report = m.forget_event(cli.required("uid")?, cli.flag("reason").unwrap_or("cancelled"))?;
            print_data(cli, serde_json::to_value(report)?)
        }
        "event-uid" => {
            let m = open_mem(cli)?;
            let uid = m.event_uid_for(
                cli.required("project-key")?,
                cli.required("event")?,
            )?;
            print_data(cli, json!({"uid": uid}))
        }
        "snapshot" => {
            let mut m = open_mem(cli)?;
            let info = m.snapshot(cli.required("out")?)?;
            print_data(cli, serde_json::to_value(info)?)
        }
        "restore" => {
            let mut m = open_mem(cli)?;
            let r = m.restore(
                cli.required("from")?,
                cli.required("to")?,
                cli.has("overwrite"),
            )?;
            print_data(cli, serde_json::to_value(r)?)
        }
        "list" => {
            let m = open_mem(cli)?;
            let p = project(cli);
            let mut m2 = m;
            m2.resolve_project(&p)?;
            let records = m2.eligible(&p.key, cli.has("global"))?;
            print_data(cli, serde_json::to_value(records)?)
        }
        "inspect-legacy" => {
            let i = inspect_legacy(std::path::Path::new(cli.required("path")?))?;
            print_data(cli, serde_json::to_value(i)?)
        }
        "mark-applied" => {
            let mut m = open_mem(cli)?;
            let useful = match cli.flag("useful") {
                Some("true") => Some(true),
                Some("false") => Some(false),
                _ => None,
            };
            m.mark_applied(
                cli.required("turn")?,
                cli.required("memory")?,
                cli.flag("evidence").unwrap_or("observed"),
                useful,
            )?;
            print_data(cli, json!({"applied": true}))
        }
        other => Err(MemError::Invalid(format!("unknown command: {other}"))),
    }
}
