//! `fractal-release` command line.

use fractal_release::cold::run_cold_start;
use fractal_release::error::{ReleaseError, Result};
use fractal_release::home::{backup_home, restore_home_with_legacy};
use fractal_release::lifetime::run_last_client;
use fractal_release::manifest::{load_manifest, verify_manifest};
use fractal_release::reader::{reader_check, run_old_reader};
use fractal_release::restore::run_restore_case;
use serde::Serialize;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "ok": false,
                    "code": error.code,
                    "detail": error.detail
                }))
                .unwrap_or_else(|_| format!("{}: {}", error.code, error.detail))
            );
            let code = if error.code == "live_attach_unavailable" { 4 } else { 3 };
            ExitCode::from(code)
        }
    }
}

fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args[0] == "--help" || args[0] == "help" {
        usage();
        return Ok(());
    }
    let parsed = Args { items: args.clone() };
    match args[0].as_str() {
        "version" => {
            println!(
                "fractal-release {} state_schema={} mem_schema=4",
                env!("CARGO_PKG_VERSION"),
                fractal_execution::STATE_VERSION
            );
            Ok(())
        }
        "verify" => command_verify(&parsed),
        "cold-start" => command_cold_start(&parsed),
        "old-reader" => command_old_reader(&parsed),
        "reader-check" => command_reader_check(&parsed),
        "restore" => command_restore(&parsed),
        "backup-home" => command_backup_home(&parsed),
        "restore-home" => command_restore_home(&parsed),
        "last-client" => command_last_client(&parsed),
        other => Err(ReleaseError::new(
            "unknown_command",
            format!("{other}; run fractal-release --help"),
        )),
    }
}

fn usage() {
    println!(
        "fractal-release {} -- release verification and synthetic recovery\n\
         \n\
         Commands:\n\
           verify       --manifest FILE [--json]\n\
           cold-start   --manifest FILE --home DIR [--timeout-secs 40] [--log-dir DIR] [--json]\n\
           old-reader   --old-exe FILE --home DIR [--work-dir DIR] [--json]\n\
           reader-check --home DIR [--declared-state-version 4] [--declared-mem-version N]\n\
                        [--old-reader-exe FILE] [--work-dir DIR] [--json]\n\
           restore      --authority STORE.db --snapshot SNAP.db --target NEW.db\n\
                        [--expect-retracted ID ...] [--json]\n\
           backup-home  --home DIR --backup DIR [--json]\n\
           restore-home --backup DIR --authority DIR --home NEWDIR\n\
                        [--legacy-owner OWNER_ID] [--expect-retracted ID ...] [--json]\n\
           last-client  --home DIR --cwd DIR [--hold-secs 21] [--attach-timeout-secs 10]\n\
                        [--exit-timeout-secs 40] [--json]\n\
           version\n\
         \n\
         The utility never uses a GUI, an installed shortcut, a live user profile or\n\
         an old installer. A restore target must be new; an old reader is run on a\n\
         private copy and every byte is fingerprinted before and after.",
        env!("CARGO_PKG_VERSION")
    );
}

struct Args {
    items: Vec<String>,
}

impl Args {
    fn flag(&self, name: &str) -> bool {
        self.items.iter().any(|item| item == name)
    }
    fn value(&self, name: &str) -> Option<String> {
        let prefix = format!("{name}=");
        for (index, item) in self.items.iter().enumerate() {
            if let Some(value) = item.strip_prefix(&prefix) {
                if !value.is_empty() {
                    return Some(value.to_string());
                }
            }
            if item == name {
                return self.items.get(index + 1).cloned().filter(|v| !v.is_empty());
            }
        }
        None
    }
    fn values(&self, name: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut index = 0;
        while index < self.items.len() {
            if self.items[index] == name {
                if let Some(value) = self.items.get(index + 1).filter(|v| !v.is_empty()) {
                    out.push(value.clone());
                    index += 1;
                }
            }
            index += 1;
        }
        out
    }
    fn required(&self, name: &str) -> Result<String> {
        self.value(name)
            .ok_or_else(|| ReleaseError::new("usage", format!("missing {name}")))
    }
    fn duration_secs(&self, name: &str, default: u64) -> Result<Duration> {
        match self.value(name) {
            Some(text) => text
                .parse::<u64>()
                .map(Duration::from_secs)
                .map_err(|_| ReleaseError::new("usage", format!("{name} is not seconds: {text}"))),
            None => Ok(Duration::from_secs(default)),
        }
    }
}

fn emit<T: Serialize>(value: &T, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(value)?);
    }
    Ok(())
}

fn command_verify(args: &Args) -> Result<()> {
    let manifest = args.required("--manifest")?;
    let report = verify_manifest(Path::new(&manifest))?;
    if args.flag("--json") {
        emit(&report, true)?;
    } else {
        println!(
            "OK manifest={} sha256={} source={} host={} artifacts={} resources={} warnings={}",
            report.manifest_path,
            report.manifest_sha256,
            report.source,
            report.host_binary,
            report.artifacts.len(),
            report.runtime_resources.len(),
            report.warnings.len()
        );
    }
    Ok(())
}

fn command_cold_start(args: &Args) -> Result<()> {
    let manifest_path = args.required("--manifest")?;
    let home = PathBuf::from(args.required("--home")?);
    let log_dir = args
        .value("--log-dir")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("fractal-release-cold-start"));
    let timeout = args.duration_secs("--timeout-secs", 40)?;
    let manifest = load_manifest(Path::new(&manifest_path))?;
    let verified = verify_manifest(Path::new(&manifest_path))?;
    let host = PathBuf::from(&verified.host_binary);
    let report = run_cold_start(&host, &home, timeout, &log_dir)?;
    let value = json!({
        "manifest": manifest.source,
        "runtime_source": manifest.runtime_source,
        "verify": verified,
        "cold_start": report
    });
    if args.flag("--json") {
        emit(&value, true)?;
    } else {
        println!(
            "COLD ok={} state_version={:?} created={} clean={} elapsed_ms={} home={}",
            report.ok,
            report.state_version,
            report.state_created,
            report.clean_shutdown,
            report.elapsed_ms,
            report.home
        );
    }
    if !report.ok {
        return Err(ReleaseError::new(
            "cold_start_failed",
            format!(
                "state_created={} version={:?} clean={} terminated={} exit={:?}",
                report.state_created,
                report.state_version,
                report.clean_shutdown,
                report.terminated_by_harness,
                report.exit_code
            ),
        ));
    }
    Ok(())
}

fn command_old_reader(args: &Args) -> Result<()> {
    let old_exe = PathBuf::from(args.required("--old-exe")?);
    let home = PathBuf::from(args.required("--home")?);
    let work_dir = args
        .value("--work-dir")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("fractal-release-old-reader"));
    let report = run_old_reader(&old_exe, &home, &work_dir)?;
    if args.flag("--json") {
        emit(&report, true)?;
    } else {
        println!(
            "OLD_READER ok={} refused={} bytes_unchanged={} exit={:?} source={}",
            report.ok, report.refused, report.bytes_unchanged, report.exit_code, report.source_home
        );
    }
    if !report.ok {
        return Err(ReleaseError::new(
            "old_reader_failed",
            format!(
                "refused={} bytes_unchanged={} changed={:?}",
                report.refused, report.bytes_unchanged, report.changed_files
            ),
        ));
    }
    Ok(())
}

fn command_reader_check(args: &Args) -> Result<()> {
    let home = PathBuf::from(args.required("--home")?);
    let declared_state: u32 = args
        .value("--declared-state-version")
        .unwrap_or_else(|| "4".into())
        .parse()
        .map_err(|_| ReleaseError::new("usage", "--declared-state-version is not a number"))?;
    let declared_mem: Option<i64> = match args.value("--declared-mem-version") {
        Some(text) => Some(
            text.parse()
                .map_err(|_| ReleaseError::new("usage", "--declared-mem-version is not a number"))?,
        ),
        None => None,
    };
    let old_reader = args.value("--old-reader-exe").map(PathBuf::from);
    let work_dir = args.value("--work-dir").map(PathBuf::from);
    let report = reader_check(
        &home,
        declared_state,
        declared_mem,
        old_reader.as_deref(),
        work_dir.as_deref(),
    )?;
    if args.flag("--json") {
        emit(&report, true)?;
    } else {
        println!(
            "READER ok={} actual={:?} declared={} compatible={} refusal={:?} bytes_unchanged={}",
            report.ok,
            report.actual_state_version,
            report.declared_state_version,
            report.compatible,
            report.refusal,
            report.bytes_unchanged
        );
    }
    if !report.compatible {
        return Err(ReleaseError::new(
            "reader_incompatible",
            report.refusal.unwrap_or_else(|| "reader compatibility failed".into()),
        ));
    }
    Ok(())
}

fn command_restore(args: &Args) -> Result<()> {
    let authority = PathBuf::from(args.required("--authority")?);
    let snapshot = PathBuf::from(args.required("--snapshot")?);
    let target = PathBuf::from(args.required("--target")?);
    let expected = args.values("--expect-retracted");
    let report = run_restore_case(&authority, &snapshot, &target, &expected)?;
    if args.flag("--json") {
        emit(&report, true)?;
    } else {
        println!(
            "RESTORE ok={} schema={} controls_replayed={} dependents_stale={} target={} sha256={}",
            report.ok,
            report.schema_version,
            report.knowledge_controls_replayed,
            report.knowledge_dependents_stale,
            report.target,
            report.target_sha256
        );
    }
    Ok(())
}

fn command_backup_home(args: &Args) -> Result<()> {
    let source = PathBuf::from(args.required("--home")?);
    let backup = PathBuf::from(args.required("--backup")?);
    let report = backup_home(&source, &backup)?;
    if args.flag("--json") {
        emit(&report, true)?;
    } else {
        println!(
            "BACKUP ok={} files={} scratch={} provenance={} owner={} control={} journal={} mem={} backup={}",
            report.ok,
            report.files.len(),
            report.scratch.len(),
            report.provenance.state,
            report.provenance.owner_id,
            report.control_present,
            report.journal_present,
            report.mem_present,
            report.backup_home
        );
    }
    Ok(())
}

fn command_restore_home(args: &Args) -> Result<()> {
    let backup = PathBuf::from(args.required("--backup")?);
    let authority = PathBuf::from(args.required("--authority")?);
    let target = PathBuf::from(args.required("--home")?);
    let expected = args.values("--expect-retracted");
    let legacy_owner = args.value("--legacy-owner");
    let report = restore_home_with_legacy(
        &backup,
        &authority,
        &target,
        &expected,
        legacy_owner.as_deref(),
    )?;
    if args.flag("--json") {
        emit(&report, true)?;
    } else {
        println!(
            "RESTORE_HOME ok={} files={} scratch={} provenance={} owner={} mem={} target={} published={}",
            report.ok,
            report.files.len(),
            report.scratch.len(),
            report.provenance.state,
            report.provenance.owner_id,
            report.mem_present,
            report.target_home,
            report.published
        );
    }
    Ok(())
}

fn command_last_client(args: &Args) -> Result<()> {
    let home = PathBuf::from(args.required("--home")?);
    let cwd = PathBuf::from(args.required("--cwd")?);
    let hold = args.duration_secs("--hold-secs", 21)?;
    let attach = args.duration_secs("--attach-timeout-secs", 10)?;
    let exit = args.duration_secs("--exit-timeout-secs", 40)?;
    let report = run_last_client(&home, &cwd, hold, attach, exit)?;
    if args.flag("--json") {
        emit(&report, true)?;
    } else {
        println!(
            "LAST_CLIENT ok={} held_ms={} exit_after_release_ms={} clean={} epoch={}",
            report.ok,
            report.held_ms,
            report.exit_after_release_ms,
            report.clean_shutdown,
            report.host_epoch_last
        );
    }
    Ok(())
}
