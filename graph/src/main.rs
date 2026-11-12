//! fgraph CLI. The shell/native tool is the integration surface; there is no
//! model loop, daemon, watcher or UI change here.
//!
//! Exit codes: 0 for an answer (including empty/stale/no-index fallback),
//! 2 for denial, usage or a clear refusal. The JSON envelope is the authority.

use std::path::PathBuf;

use fgraph::model::{Envelope, ENVELOPE_SCHEMA, ENVELOPE_VERSION};
use fgraph::service::{self, CliOptions};

const HELP: &str = "\
fgraph — read-only impact graph for Fractal

USAGE:
  fgraph index  --root <DIR> --data <DIR> [--policy <FILE>] [--json]
  fgraph status --root <DIR> --data <DIR> [--policy <FILE>] [--json]
  fgraph impact --root <DIR> --data <DIR> --target <PATH|SYMBOL> [--policy <FILE>]
                [--depth N] [--limit N] [--max-unknowns N] [--require-fresh] [--json]

The data directory must be outside the project root. The index is a derivative
SQLite projection; project files and Git metadata are only read.
";

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let json = argv.iter().any(|a| a == "--json");
    let compact = argv.iter().any(|a| a == "--compact");
    let (env, code) = run(&argv, json);
    if json {
        let text = if compact {
            serde_json::to_string(&env)
        } else {
            serde_json::to_string_pretty(&env)
        };
        match text {
            Ok(text) => println!("{text}"),
            Err(e) => {
                eprintln!("fgraph: cannot encode JSON envelope: {e}");
                std::process::exit(2);
            }
        }
    } else {
        print!("{}", service::human(&env));
    }
    std::process::exit(code);
}

fn run(argv: &[String], _json: bool) -> (Envelope, i32) {
    if argv.iter().any(|a| a == "--version") {
        println!("fgraph {}", env!("CARGO_PKG_VERSION"));
        std::process::exit(0);
    }
    if argv.iter().any(|a| a == "--help" || a == "-h") || argv.is_empty() {
        print!("{HELP}");
        std::process::exit(if argv.is_empty() { 2 } else { 0 });
    }
    let mut command = None;
    let mut root: Option<PathBuf> = None;
    let mut data: Option<PathBuf> = None;
    let mut policy: Option<PathBuf> = None;
    let mut target: Option<String> = None;
    let mut depth = 2usize;
    let mut limit = 200usize;
    let mut max_unknowns = 100usize;
    let mut require_fresh = false;
    let mut i = 0;
    while i < argv.len() {
        let arg = &argv[i];
        match arg.as_str() {
            "index" | "status" | "impact" if command.is_none() => {
                command = Some(arg.clone());
            }
            "--root" => {
                i += 1;
                match argv.get(i) {
                    Some(v) => root = Some(PathBuf::from(v)),
                    None => return usage("--root requires a value"),
                }
            }
            "--data" => {
                i += 1;
                match argv.get(i) {
                    Some(v) => data = Some(PathBuf::from(v)),
                    None => return usage("--data requires a value"),
                }
            }
            "--policy" => {
                i += 1;
                match argv.get(i) {
                    Some(v) => policy = Some(PathBuf::from(v)),
                    None => return usage("--policy requires a value"),
                }
            }
            "--target" => {
                i += 1;
                match argv.get(i) {
                    Some(v) => target = Some(v.clone()),
                    None => return usage("--target requires a value"),
                }
            }
            "--depth" => {
                i += 1;
                match argv.get(i).and_then(|v| v.parse::<usize>().ok()) {
                    Some(v) if (1..=8).contains(&v) => depth = v,
                    _ => return usage("--depth must be 1..=8"),
                }
            }
            "--limit" => {
                i += 1;
                match argv.get(i).and_then(|v| v.parse::<usize>().ok()) {
                    Some(v) if (1..=2000).contains(&v) => limit = v,
                    _ => return usage("--limit must be 1..=2000"),
                }
            }
            "--max-unknowns" => {
                i += 1;
                match argv.get(i).and_then(|v| v.parse::<usize>().ok()) {
                    Some(v) if (1..=500).contains(&v) => max_unknowns = v,
                    _ => return usage("--max-unknowns must be 1..=500"),
                }
            }
            "--require-fresh" => require_fresh = true,
            "--json" | "--compact" => {}
            other => return usage(&format!("unknown argument {other:?}")),
        }
        i += 1;
    }
    let Some(command) = command else {
        return usage("missing command (index|status|impact)");
    };
    let (Some(root), Some(data)) = (root, data) else {
        return usage("--root and --data are required");
    };
    if command == "impact" && target.is_none() {
        return usage("impact requires --target <PATH|SYMBOL>");
    }
    let options = CliOptions {
        command,
        root,
        data,
        policy,
        target,
        depth,
        limit,
        max_unknowns,
        require_fresh,
    };
    service::execute(&options)
}

fn usage(message: &str) -> (Envelope, i32) {
    let mut env = Envelope::fail("usage", "USAGE", format!("{message}\n\n{HELP}"));
    env.schema = ENVELOPE_SCHEMA.to_string();
    env.version = ENVELOPE_VERSION;
    (env, 2)
}
