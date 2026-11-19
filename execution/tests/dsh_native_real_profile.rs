//! Real native dsh profile call through the D3 adapter.
//!
//! Ignored by default: it launches the installed `dsh` CLI, uses the caller's
//! real native home and spends one ordinary model turn on synthetic data. Run
//! only from an unsandboxed process that can write the native home:
//!
//! ```text
//! $env:FRACTAL_DSH_REAL_HOME='<real dsh home>'
//! $env:FRACTAL_DSH_CMD='<dsh.cmd>'
//! $env:FRACTAL_DSH_REAL_PATCH='<optional overlay.yml>'
//! cargo test --manifest-path execution/Cargo.toml --test dsh_native_real_profile -- --ignored --nocapture
//! ```
//!
//! The test never prints credential values. It asserts: a committed native
//! `completed` final with an observed successful exit, a native session id, a
//! non-empty useful text, and a readable native history projection.

#[path = "../src/dsh_native.rs"]
mod dsh_native;

use dsh_native::*;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from)
}

#[test]
#[ignore = "real native profile/model turn; requires an unsandboxed real dsh home"]
fn real_headless_profile_completes_a_synthetic_turn_and_keeps_history() {
    let home = env_path("FRACTAL_DSH_REAL_HOME").expect(
        "set FRACTAL_DSH_REAL_HOME to the real native dsh home (the test must run unsandboxed)",
    );
    let program = env_path("FRACTAL_DSH_CMD")
        .expect("set FRACTAL_DSH_CMD to the installed dsh.cmd");
    let cwd = env_path("FRACTAL_DSH_REAL_CWD").unwrap_or_else(|| {
        std::env::temp_dir().join("fractal-d3-real-profile")
    });
    std::fs::create_dir_all(&cwd).unwrap();
    let patch = env_path("FRACTAL_DSH_REAL_PATCH");
    let allowed_patch_roots = patch.iter().filter_map(|path| path.parent().map(PathBuf::from)).collect();

    let config = DshNativeConfig {
        cli: NativeCli { program: program.clone(), expected_version: Some(SUPPORTED_DSH_VERSION.into()) },
        home: home.clone(),
        agents_home: None,
        cwd: cwd.clone(),
        profile: "headless".into(),
        grant: RightsGrant::workspace_write_only(),
        allowed_patch_roots,
        owner_epoch: 1,
        terminal_token: "real-profile-check".into(),
        renderer_token: None,
    };
    let adapter = DshNativeAdapter::new(config).expect("native config must validate");
    let request = LaunchRequest {
        surface: NativeSurface::HeadlessJson,
        session: SessionSelection::New,
        task: "Reply with exactly the word PONG and nothing else. Do not use tools.\n".into(),
        rights: RightsRequest {
            preset: PermissionPreset::WorkspaceWrite,
            approval: ApprovalPolicy::Never,
            additional_dirs: Vec::new(),
        },
        patches: patch.into_iter().collect(),
    };
    let plan = adapter.plan(&request).expect("launch plan");
    eprintln!("d3-real: program={} args={:?} cwd={}", plan.command.program.display(), plan.command.args, plan.command.cwd.display());

    let mut main = adapter.attach(plan.clone()).expect("custody");
    let mut child = Command::new(&plan.command.program)
        .args(&plan.command.args)
        .current_dir(&plan.command.cwd)
        .envs(plan.command.env.iter().map(|(key, value)| (key, value)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn native dsh");
    child.stdin.take().expect("native stdin").write_all(&plan.stdin).expect("write task");

    let mut final_text = String::new();
    let mut final_seen = false;
    for line in BufReader::new(child.stdout.take().expect("native stdout")).lines() {
        let line = line.expect("native stdout line");
        if line.trim().is_empty() {
            continue;
        }
        match main.observe_line(&line).expect("strict native event") {
            LiveEvent::Final { text, .. } => {
                final_seen = true;
                final_text = text;
            }
            LiveEvent::Session { session_id, .. } => eprintln!("d3-real: native session {session_id}"),
            _ => {}
        }
    }
    let status = child.wait().expect("native exit");
    let outcome = main.finish(ExitObservation { observed: true, code: status.code(), success: status.success() });
    eprintln!(
        "d3-real: state={:?} session={:?} exit={:?} text_bytes={} detail={}",
        outcome.state, outcome.session_id, outcome.exit_code, outcome.text.len(), outcome.detail
    );
    assert!(final_seen, "no committed native final");
    assert_eq!(outcome.state, TurnStateKind::Completed, "not a delivered native turn: {}", outcome.detail);
    assert!(outcome.text.to_uppercase().contains("PONG"), "unexpected useful text: {:?}", outcome.text);

    let session_id = outcome.session_id.clone().expect("committed final carries the native session id");
    let projection = adapter.projection(&session_id).expect("native history projection");
    eprintln!("d3-real: projection session={} model={:?} permissions={:?}", projection.session_id, projection.model, projection.permissions);
    assert!(projection.model.is_some(), "native history has no observed model");
}
