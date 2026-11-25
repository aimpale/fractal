//! Focused, standalone tests for the D3 native dsh adapter.
//!
//! The source module is included by path so the adapter can be built and
//! reviewed before the integrator registers it in `execution/src/lib.rs`.

#[path = "../src/dsh_native.rs"]
mod dsh_native;

#[allow(unused_imports)]
use dsh_native::*;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const SESSION: &str = "session-fixture";

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    work: PathBuf,
    cli: PathBuf,
    patch: PathBuf,
    config: DshNativeConfig,
}

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, text).unwrap();
}

fn dir(path: &Path) -> PathBuf {
    std::fs::create_dir_all(path).unwrap();
    path.to_path_buf()
}

fn fixture() -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().to_path_buf();
    let cli = root.join("cli").join("dsh.cmd");
    write(&cli, "@echo off\r\nexit /b 0\r\n");
    let home = dir(&root.join("home"));
    let profile = dir(&home.join("profiles").join("headless"));
    write(
        &profile.join("package.json"),
        &json!({
            "name": "dsh-profile-headless",
            "private": true,
            "dependencies": {},
            "dsh": { "profile": { "bundles": [
                "@deepseek-ai/dsh-base",
                "@deepseek-ai/dsh-headless"
            ] } }
        })
        .to_string(),
    );
    write(&profile.join("cordis.yml"), "[]\n");
    write(&profile.join("cordis.patch.yml"), "[]\n");
    let work = dir(&root.join("work"));
    let patch = root.join("patches").join("common-tools.patch.yml");
    write(&patch, "[]\n");
    let agents_home = dir(&root.join("agents-home"));
    let work_text = work.display().to_string();
    let projection = json!({
        "version": 7,
        "record": {
            "identity": {
                "formatVersion": 4,
                "createdAt": 1795105694945u64,
                "cwd": work_text.clone(),
                "isSeeded": false,
                "inheritedEventCount": 0
            },
            "rows": {
                "turnBoundary": { "ver": 2, "seq": 16, "val": {
                    "openTurnStartSeq": 4,
                    "lastStepStartSeq": 15,
                    "lastStepBoundary": { "kind": "end", "seq": 15 },
                    "lastTurn": 1
                } },
                "approvalState": { "ver": 1, "seq": 16, "val": { "policy": "never", "turnOpen": false } },
                "tokenUsage": { "ver": 2, "seq": 16, "val": {
                    "totals": { "uncachedInputTokens": 100, "outputTokens": 20, "cacheReadTokens": 300, "cacheWriteTokens": 0 },
                    "last": { "turn": 1, "step": 1, "buckets": { "uncachedInputTokens": 10, "outputTokens": 5, "cacheReadTokens": 2, "cacheWriteTokens": 0 } }
                } },
                "modelSelection": { "ver": 3, "seq": 16, "val": {
                    "lastUsed": { "provider": "deepseek-official", "model": "deepseek-flash" },
                    "pending": null
                } },
                "permissions": { "ver": 2, "seq": 16, "val": {
                    "preset": "workspace-write", "sandbox": "workspace-write", "approval": "never", "seeded": false
                } },
                "workingDirectory": { "ver": 1, "seq": 16, "val": work_text.clone() },
                "title": { "ver": 1, "seq": 16, "val": "Fixture title" },
                "contextPressure": { "ver": 5, "seq": 16, "val": { "surfaceTokens": 1000, "contextWindow": 1048576, "pressureTokens": 1200 } },
                "inbox": { "ver": 1, "seq": 16, "val": { "next-turn": [], "next-step": [] } },
                "userQuestions": { "ver": 2, "seq": 16, "val": { "questions": { "active": [], "settled": [] } } },
                "sandboxMode": { "ver": 1, "seq": 16, "val": "workspace-write" }
            }
        }
    });
    write(
        &home
            .join(PROJECTION_CACHE_DIR)
            .join(format!("{SESSION}.json")),
        &projection.to_string(),
    );
    let log = home
        .join("sessions")
        .join("--fixture-work--")
        .join(SESSION)
        .join(SESSION_PLAIN_FILENAME);
    write(&log, &fixture_session_log(&work_text));
    let config = DshNativeConfig {
        cli: NativeCli {
            program: cli.clone(),
            expected_version: Some(SUPPORTED_DSH_VERSION.into()),
        },
        home: home.clone(),
        agents_home: Some(agents_home),
        cwd: work.clone(),
        profile: "headless".into(),
        grant: RightsGrant {
            allowed_presets: vec![PermissionPreset::WorkspaceWrite],
            allowed_approvals: vec![ApprovalPolicy::Never],
            additional_dirs: vec![work.clone()],
        },
        allowed_patch_roots: vec![root.join("patches")],
        owner_epoch: 7,
        terminal_token: "term-a".into(),
        renderer_token: Some("render-a".into()),
    };
    Fixture {
        _dir: temp,
        root,
        home,
        work,
        cli,
        patch,
        config,
    }
}

fn line(value: Value) -> String {
    serde_json::to_string(&value).unwrap()
}

fn fixture_session_log(work: &str) -> String {
    let mut lines = vec![
        line(json!({"type":"session","id":SESSION,"cwd":work,"version":4,"createdAt":1795105694945u64,"delegationDepth":0,"isSeeded":false})),
        line(json!({"type":"permission/preset","seq":0,"data":{"preset":"workspace-write"}})),
        line(json!({"type":"sandbox/mode","seq":1,"data":{"mode":"workspace-write"}})),
        line(json!({"type":"approval/policy","seq":2,"data":{"policy":"never"}})),
        line(json!({"type":"turn/start","seq":4,"data":{"turn":1}})),
        line(json!({"type":"step/start","seq":5,"data":{"turn":1,"step":1}})),
        line(json!({"type":"system/message","seq":6,"data":{"message":{"content":[{"type":"text","text":"system instructions"}]}}})),
        line(json!({"type":"user/message","seq":7,"data":{"id":"m1","role":"user","content":[{"type":"text","text":"hello"}],"source":{"kind":"user"}}})),
        line(json!({"type":"request/header","seq":8,"data":{"header":{"config":{"provider":"deepseek-official","model":"deepseek-flash","maxTokens":256000,"reasoningEffort":"high"},"adapterDefaults":{"reasoningEffort":true,"maxTokens":true},"tools":[{"name":"read"},{"name":"pwsh"}]},"reason":"initial"}})),
        line(json!({"type":"request/context","seq":9,"data":{"provider":"deepseek-official","model":"deepseek-flash","contextWindow":1048576,"systemPromptUpdate":"in-history"}})),
        line(json!({"type":"session/title","seq":10,"data":{"title":"Fixture title","source":"user"}})),
        line(json!({"type":"assistant/attempt","seq":11,"data":{"turn":1,"step":1,"stream":{"0":{"usage":{"inputTokens":10,"outputTokens":5,"totalTokens":15,"cacheReadTokens":2,"cacheWriteTokens":0}},"1":{"usage":{"inputTokens":10,"outputTokens":5,"totalTokens":15,"cacheReadTokens":2,"cacheWriteTokens":0}}}}})),
        line(json!({"type":"assistant/message","seq":12,"data":{"turn":1,"step":1,"message":{"content":[{"type":"reasoning","text":"secret reasoning"},{"type":"text","text":"hi there"}]},"usage":{"inputTokens":10,"outputTokens":5,"totalTokens":15,"cacheReadTokens":2,"cacheWriteTokens":0}}})),
        line(json!({"type":"tool/call","seq":13,"data":{"callId":"call-1","name":"read","arguments":"{\"path\":\"a\"}","turn":1,"step":1}})),
        line(json!({"type":"job/registered","seq":14,"data":{"jobId":"job-1","kind":"read","owner":SESSION,"toolCall":{"callId":"call-1","rootCallId":"call-1"}}})),
        line(json!({"type":"tool/result","seq":15,"data":{"message":{"toolCallId":"call-1","isError":false,"content":[{"type":"text","text":"file contents"}]},"turn":1,"step":1}})),
        line(json!({"type":"job/settled","seq":16,"data":{"jobId":"job-1","kind":"read","owner":SESSION,"status":"completed","cause":"producer","producerReported":true}})),
        line(json!({"type":"step/end","seq":17,"data":{"turn":1,"step":1}})),
        line(json!({"type":"turn/end","seq":18,"data":{"turn":1,"reason":{"kind":"completed"}}})),
        line(json!({"type":"session-log-deepseek/delivery-accepted","seq":19,"data":{"sessionId":SESSION,"throughSeq":19,"sessionFormatVersion":4}})),
        line(json!({"type":"future/unknown","seq":20,"data":{}})),
        // A duplicate seq is recognized and skipped.
        line(json!({"type":"assistant/message","seq":12,"data":{"turn":1,"step":1,"message":{"content":[{"type":"text","text":"duplicate"}]},"usage":{"inputTokens":999,"outputTokens":999,"totalTokens":1998,"cacheReadTokens":0,"cacheWriteTokens":0}}})),
        // An out-of-order but new seq is retained and counted.
        line(json!({"type":"permission/preset","seq":3,"data":{"preset":"workspace-write"}})),
        "not-json".to_string(),
    ];
    lines.push(String::new());
    lines.join("\n")
}

fn live_session_log(work: &str) -> Vec<String> {
    vec![
        line(json!({"type":"session","sessionId":SESSION,"cwd":work})),
        line(json!({"type":"status","phase":"turn_start","turn":1})),
        line(json!({"type":"status","phase":"step_start","turn":1,"step":1})),
        line(json!({"type":"thinking","text":"private think"})),
        line(json!({"type":"text","text":"hello "})),
        line(json!({"type":"tool_call","callId":"call-1","tool":"read","input":{"path":"a"}})),
        line(json!({"type":"tool_result","callId":"call-1","status":"completed","result":"ok"})),
        line(json!({"type":"status","phase":"step_end","turn":1,"step":1,"usage":{"inputTokens":10,"outputTokens":5,"totalTokens":15,"cacheReadTokens":2,"cacheWriteTokens":0}})),
        line(json!({"type":"status","phase":"turn_end","turn":1,"reason":{"kind":"completed"}})),
        line(json!({"type":"final","sessionId":SESSION,"reason":{"kind":"completed"},"text":"done"})),
    ]
}

fn has_pair(args: &[String], first: &str, second: &str) -> bool {
    args.windows(2)
        .any(|pair| pair[0] == first && pair[1] == second)
}

fn base_request(session: SessionSelection) -> LaunchRequest {
    LaunchRequest {
        surface: NativeSurface::HeadlessJson,
        session,
        task: "do it".into(),
        rights: RightsRequest {
            preset: PermissionPreset::WorkspaceWrite,
            approval: ApprovalPolicy::Never,
            additional_dirs: Vec::new(),
        },
        patches: Vec::new(),
    }
}

#[test]
fn compatibility_contract_pins_the_observed_native_surface() {
    let compatibility = Compatibility::embedded().expect("embedded compatibility contract");
    assert_eq!(compatibility.native_version, SUPPORTED_DSH_VERSION);
    assert!(compatibility.surface("headless_json").is_some());
    assert_eq!(
        compatibility.surface("interactive_tui").unwrap().support,
        "unavailable"
    );
    assert!(
        compatibility.surface("acp").is_none(),
        "the ACP surface is not declared; an undeclared surface is refused by plan validation"
    );
    assert_eq!(compatibility.projection_version, 7);
    assert_eq!(normalize_version("v0.2.2-rc.1\n"), Some("0.2.2-rc.1".into()));
    assert_eq!(normalize_version("0.2.1"), Some("0.2.1".into()));
}

#[test]
fn config_accepts_the_installed_headless_shape_and_rejects_acp() {
    let fixture = fixture();
    let adapter = DshNativeAdapter::new(fixture.config.clone()).unwrap();
    assert_eq!(adapter.config().profile, "headless");

    let profile = fixture.config.profile_dir();
    // Missing headless is its own refusal: one base bundle is not enough.
    write(
        &profile.join("package.json"),
        &json!({"name":"dsh-profile-headless","private":true,"dependencies":{},"dsh":{"profile":{"bundles":["@deepseek-ai/dsh-base"]}}}).to_string(),
    );
    let missing_headless = match DshNativeAdapter::new(fixture.config.clone()) {
        Err(error) => error,
        Ok(_) => panic!("missing headless bundle must be refused before launch"),
    };
    match missing_headless {
        DshNativeError::UnsupportedProfile { reason, .. } => {
            assert!(reason.contains("@deepseek-ai/dsh-headless"), "{reason}");
            assert!(!reason.contains("ACP"), "missing headless was reported as the ACP ban: {reason}");
        }
        other => panic!("missing headless bundle must be refused before launch: {other}"),
    }

    // The ACP ban is distinguishable: both ordinary bundles are present and
    // the ACP bundle is added. Construction fails before any CLI launch.
    write(
        &profile.join("package.json"),
        &json!({"name":"dsh-profile-acp","private":true,"dependencies":{},"dsh":{"profile":{"bundles":["@deepseek-ai/dsh-base","@deepseek-ai/dsh-headless","@deepseek-ai/dsh-acp"]}}}).to_string(),
    );
    let bounded_acp = match DshNativeAdapter::new(fixture.config.clone()) {
        Err(error) => error,
        Ok(_) => panic!("ACP profile must be refused before launch"),
    };
    match bounded_acp {
        DshNativeError::UnsupportedProfile { reason, .. } => {
            assert!(reason.contains("ACP"), "the added acp bundle was not the refusal reason: {reason}");
        }
        other => panic!("ACP profile must be refused before launch: {other}"),
    }
}

#[test]
fn new_plan_builds_exact_headless_argv_and_keeps_the_task_on_stdin() {
    let fixture = fixture();
    let adapter = DshNativeAdapter::new(fixture.config.clone()).unwrap();
    let mut request = base_request(SessionSelection::New);
    request.patches.push(fixture.patch.clone());
    let plan = adapter.plan(&request).unwrap();
    assert_eq!(plan.command.program, fixture.cli);
    let args = &plan.command.args;
    assert!(has_pair(args, "--profile", "headless"));
    assert!(args.iter().any(|arg| arg == "--json"));
    assert!(has_pair(args, "--patch", fixture.patch.to_str().unwrap()));
    assert!(has_pair(args, "--permission-mode", "workspace-write"));
    assert!(has_pair(args, "--approval-policy", "never"));
    assert_eq!(args.last().map(String::as_str), Some("-"));
    assert!(!args.iter().any(|arg| arg == "--session-id"));
    assert_eq!(plan.expected_session_id, None);
    assert!(plan.session_key.session_id.starts_with("pending-"));
    assert_eq!(plan.stdin, b"do it\n".to_vec());
    assert!(plan
        .command
        .env
        .iter()
        .any(|(key, value)| key == "DSH_HOME" && Path::new(value.as_str()) == fixture.home));
    assert!(plan.command.env.iter().any(|(key, _)| key == "DSH_AGENTS_HOME"));
    assert_eq!(plan.patches.len(), 1);
    assert_eq!(plan.patches[0].sha256, {
        let bytes = std::fs::read(&fixture.patch).unwrap();
        let mut hasher = sha2::Sha256::new();
        use sha2::Digest;
        hasher.update(&bytes);
        format!("{:x}", hasher.finalize())
    });
    assert!(plan.display.contains("<task on stdin>"));
    assert!(!plan.display.contains("do it"));
}

#[test]
fn resume_plan_pins_the_saved_session_and_stored_cwd() {
    let fixture = fixture();
    let adapter = DshNativeAdapter::new(fixture.config.clone()).unwrap();
    let plan = adapter
        .plan(&base_request(SessionSelection::Resume {
            session_id: SESSION.into(),
        }))
        .unwrap();
    assert!(has_pair(
        &plan.command.args,
        "--session-id",
        SESSION
    ));
    assert_eq!(plan.expected_session_id.as_deref(), Some(SESSION));
    assert_eq!(plan.session_key.session_id, SESSION);
    assert_eq!(
        plan.resumed_permissions.as_ref().and_then(|value| value.preset.as_deref()),
        Some("workspace-write")
    );
    assert_eq!(plan.display.matches(SESSION).count(), 1);
}

#[test]
fn resume_refuses_unknown_or_different_cwd_sessions() {
    let fixture = fixture();
    let adapter = DshNativeAdapter::new(fixture.config.clone()).unwrap();
    assert!(matches!(
        adapter.plan(&base_request(SessionSelection::Resume {
            session_id: "session-unknown".into(),
        })),
        Err(DshNativeError::SessionUnavailable { .. })
    ));

    let other = dir(&fixture.root.join("other-work"));
    let projection_path = fixture
        .home
        .join(PROJECTION_CACHE_DIR)
        .join(format!("{SESSION}.json"));
    let mut projection: Value =
        serde_json::from_str(&std::fs::read_to_string(&projection_path).unwrap()).unwrap();
    projection["record"]["identity"]["cwd"] = json!(other.display().to_string());
    projection["record"]["rows"]["workingDirectory"]["val"] = json!(other.display().to_string());
    write(&projection_path, &projection.to_string());
    assert!(matches!(
        adapter.plan(&base_request(SessionSelection::Resume {
            session_id: SESSION.into(),
        })),
        Err(DshNativeError::CwdMismatch { .. })
    ));
}

#[test]
fn unsupported_projection_version_is_refused_before_launch() {
    let fixture = fixture();
    let adapter = DshNativeAdapter::new(fixture.config.clone()).unwrap();
    let projection_path = fixture
        .home
        .join(PROJECTION_CACHE_DIR)
        .join(format!("{SESSION}.json"));
    let mut projection: Value =
        serde_json::from_str(&std::fs::read_to_string(&projection_path).unwrap()).unwrap();
    projection["version"] = json!(99);
    write(&projection_path, &projection.to_string());
    assert!(matches!(
        adapter.plan(&base_request(SessionSelection::Resume {
            session_id: SESSION.into(),
        })),
        Err(DshNativeError::UnsupportedProjectionVersion { .. })
    ));
}

#[test]
fn unsafe_session_ids_and_patch_roots_are_refused() {
    let fixture = fixture();
    let adapter = DshNativeAdapter::new(fixture.config.clone()).unwrap();
    assert!(matches!(
        adapter.plan(&base_request(SessionSelection::Resume {
            session_id: "../evil".into(),
        })),
        Err(DshNativeError::InvalidSessionId { .. })
    ));
    let outside = fixture.root.join("outside.patch.yml");
    write(&outside, "[]\n");
    let mut request = base_request(SessionSelection::New);
    request.patches.push(outside);
    assert!(matches!(
        adapter.plan(&request),
        Err(DshNativeError::PatchDenied { .. })
    ));
    let mut missing = base_request(SessionSelection::New);
    missing.patches.push(fixture.root.join("patches").join("missing.yml"));
    assert!(matches!(
        adapter.plan(&missing),
        Err(DshNativeError::PatchMissing { .. })
    ));
}

#[test]
fn rights_are_not_expanded_by_the_adapter() {
    let fixture = fixture();
    let adapter = DshNativeAdapter::new(fixture.config.clone()).unwrap();
    let mut request = base_request(SessionSelection::New);
    request.rights.preset = PermissionPreset::DangerFullAccess;
    assert!(matches!(
        adapter.plan(&request),
        Err(DshNativeError::PermissionDenied { .. })
    ));
    let mut request = base_request(SessionSelection::New);
    request.rights.additional_dirs = vec![fixture.root.join("other-work")];
    assert!(matches!(
        adapter.plan(&request),
        Err(DshNativeError::AdditionalDirDenied { .. })
    ));
}

#[test]
fn live_stream_reaches_completed_only_with_final_and_observed_exit() {
    let fixture = fixture();
    let adapter = DshNativeAdapter::new(fixture.config.clone()).unwrap();
    let plan = adapter
        .plan(&base_request(SessionSelection::Resume {
            session_id: SESSION.into(),
        }))
        .unwrap();
    let mut main = adapter.attach(plan).unwrap();
    main.authorize_input().expect("resume custody is current");
    for line in live_session_log(&fixture.work.display().to_string()) {
        main.observe_line(&line).unwrap();
    }
    let outcome = main.finish(ExitObservation::success());
    assert_eq!(outcome.state, TurnStateKind::Completed);
    assert!(outcome.useful());
    assert_eq!(outcome.text, "done");
    assert_eq!(outcome.session_id.as_deref(), Some(SESSION));
    assert_eq!(outcome.usage.input_tokens, 10);
    assert_eq!(outcome.usage.output_tokens, 5);
    assert_eq!(outcome.usage.cache_read_tokens, Some(2));
    assert_eq!(main.live().tool_calls().len(), 1);
    assert_eq!(main.live().tool_results().len(), 1);
    assert_eq!(main.live().thinking_bytes(), 13);
    assert_eq!(main.live().post_final_events(), 0);
}

#[test]
fn a_completed_final_without_an_observed_exit_is_only_partial() {
    let fixture = fixture();
    let adapter = DshNativeAdapter::new(fixture.config.clone()).unwrap();
    let mut main = adapter
        .attach(
            adapter
                .plan(&base_request(SessionSelection::Resume {
                    session_id: SESSION.into(),
                }))
                .unwrap(),
        )
        .unwrap();
    for line in live_session_log(&fixture.work.display().to_string()) {
        main.observe_line(&line).unwrap();
    }
    let outcome = main.finish(ExitObservation::unknown());
    assert_eq!(outcome.state, TurnStateKind::Partial);
    assert!(!outcome.useful());
    assert!(outcome.detail.contains("exit was not observed"));
}

#[test]
fn no_final_is_unknown_not_success() {
    let fixture = fixture();
    let adapter = DshNativeAdapter::new(fixture.config.clone()).unwrap();
    let mut main = adapter
        .attach(
            adapter
                .plan(&base_request(SessionSelection::Resume {
                    session_id: SESSION.into(),
                }))
                .unwrap(),
        )
        .unwrap();
    main.observe_line(&line(json!({"type":"session","sessionId":SESSION,"cwd":fixture.work.display().to_string()}))).unwrap();
    main.observe_line(&line(json!({"type":"text","text":"uncommitted"}))).unwrap();
    let outcome = main.finish(ExitObservation::success());
    assert_eq!(outcome.state, TurnStateKind::Partial);
    assert!(!outcome.useful());
    assert!(outcome.detail.contains("final event was not observed"));
}

#[test]
fn a_foreign_or_rebound_session_is_refused() {
    let fixture = fixture();
    let adapter = DshNativeAdapter::new(fixture.config.clone()).unwrap();
    let plan = adapter
        .plan(&base_request(SessionSelection::Resume {
            session_id: SESSION.into(),
        }))
        .unwrap();
    let mut main = adapter.attach(plan).unwrap();
    let error = main
        .observe_line(&line(json!({"type":"session","sessionId":"session-other","cwd":fixture.work.display().to_string()})))
        .unwrap_err();
    assert!(matches!(error, DshNativeError::SessionMismatch { .. }));

    drop(main);
    let mut main = adapter
        .attach(
            adapter
                .plan(&base_request(SessionSelection::Resume {
                    session_id: SESSION.into(),
                }))
                .unwrap(),
        )
        .unwrap();
    let error = main
        .observe_line(&line(json!({"type":"session","sessionId":SESSION,"cwd":fixture.root.join("other-work").display().to_string()})))
        .unwrap_err();
    assert!(matches!(error, DshNativeError::CwdMismatch { .. }));
}

#[test]
fn one_cwd_is_not_one_session_and_a_second_writer_is_refused() {
    let fixture = fixture();
    let adapter = DshNativeAdapter::new(fixture.config.clone()).unwrap();
    let plan_a = adapter.plan(&base_request(SessionSelection::New)).unwrap();
    let plan_b = adapter.plan(&base_request(SessionSelection::New)).unwrap();
    let mut main_a = adapter.attach(plan_a.clone()).unwrap();
    let mut main_b = adapter.attach(plan_b).unwrap();
    main_a
        .observe_line(&line(json!({"type":"session","sessionId":"session-a","cwd":fixture.work.display().to_string()})))
        .unwrap();
    main_a.authorize_input().unwrap();
    let error = main_b
        .observe_line(&line(json!({"type":"session","sessionId":"session-a","cwd":fixture.work.display().to_string()})))
        .unwrap_err();
    assert!(matches!(error, DshNativeError::CustodyRefused { .. }));

    let plan_c = adapter.plan(&base_request(SessionSelection::New)).unwrap();
    let mut main_c = adapter.attach(plan_c).unwrap();
    main_c
        .observe_line(&line(json!({"type":"session","sessionId":"session-b","cwd":fixture.work.display().to_string()})))
        .unwrap();
    main_c.authorize_input().unwrap();
    assert_eq!(adapter.custody_len(), 2);
}

#[test]
fn a_second_terminal_token_is_refused_until_the_owner_releases() {
    let fixture = fixture();
    let adapter = DshNativeAdapter::new(fixture.config.clone()).unwrap();
    let plan = adapter
        .plan(&base_request(SessionSelection::Resume {
            session_id: SESSION.into(),
        }))
        .unwrap();
    let first = adapter.attach(plan.clone()).unwrap();
    let mut foreign = plan.clone();
    foreign.claim.terminal_token = "term-b".into();
    foreign.claim.instance_id = "other-instance".into();
    assert!(matches!(
        adapter.attach(foreign.clone()),
        Err(DshNativeError::CustodyRefused { .. })
    ));
    drop(first);
    assert_eq!(adapter.custody_len(), 0);
    let second = adapter.attach(foreign).unwrap();
    second.authorize_input().unwrap();
}

#[test]
fn a_renderer_reattach_updates_only_the_renderer_token() {
    let fixture = fixture();
    let adapter = DshNativeAdapter::new(fixture.config.clone()).unwrap();
    let plan = adapter
        .plan(&base_request(SessionSelection::Resume {
            session_id: SESSION.into(),
        }))
        .unwrap();
    let first = adapter.attach(plan.clone()).unwrap();
    let mut reattach = plan.clone();
    reattach.claim.renderer_token = Some("render-b".into());
    let second = adapter.attach(reattach).unwrap();
    second.authorize_input().unwrap();
    assert!(matches!(
        first.authorize_input(),
        Err(DshNativeError::CustodyRefused { .. })
    ));
    drop(first);
    second.authorize_input().unwrap();
    assert_eq!(adapter.custody_len(), 1);
}

#[test]
fn cancel_is_requested_then_applied_from_an_observed_exit() {
    let fixture = fixture();
    let adapter = DshNativeAdapter::new(fixture.config.clone()).unwrap();
    let mut main = adapter
        .attach(
            adapter
                .plan(&base_request(SessionSelection::Resume {
                    session_id: SESSION.into(),
                }))
                .unwrap(),
        )
        .unwrap();
    main.observe_line(&line(json!({"type":"session","sessionId":SESSION,"cwd":fixture.work.display().to_string()}))).unwrap();
    main.observe_line(&line(json!({"type":"status","phase":"turn_start","turn":1}))).unwrap();
    assert_eq!(main.request_cancel(), CancelDecision::Requested { after_events: 2 });
    assert_eq!(main.request_cancel(), CancelDecision::AlreadyRequested);
    let outcome = main.finish(ExitObservation::new(130));
    assert!(matches!(outcome.cancel, CancelState::Applied { exit_code: Some(130) }));
    assert_eq!(outcome.state, TurnStateKind::Unknown);
}

#[test]
fn history_projection_and_durable_log_keep_model_effort_permissions_and_receipts() {
    let fixture = fixture();
    let adapter = DshNativeAdapter::new(fixture.config.clone()).unwrap();
    let projection = adapter.projection(SESSION).unwrap();
    assert_eq!(projection.session_id, SESSION);
    assert_eq!(projection.title.as_deref(), Some("Fixture title"));
    assert_eq!(
        projection.model.as_ref().map(|model| model.model.as_str()),
        Some("deepseek-flash")
    );
    assert_eq!(
        projection.permissions.as_ref().and_then(|value| value.preset.as_deref()),
        Some("workspace-write")
    );
    assert!(projection.log_path.is_some());
    let list = adapter.list_sessions().unwrap();
    assert_eq!(list.sessions.len(), 1);
    assert_eq!(list.sessions[0].session_id, SESSION);

    let log = adapter.read_plain_log(SESSION).unwrap().unwrap();
    let snapshot = adapter.parse_session_log(&log);
    assert_eq!(snapshot.identity.as_ref().unwrap().session_id, SESSION);
    assert_eq!(snapshot.model.as_ref().unwrap().provider, "deepseek-official");
    assert_eq!(snapshot.model.as_ref().unwrap().model, "deepseek-flash");
    assert_eq!(snapshot.effort, Some(Effort::High));
    assert_eq!(snapshot.max_tokens, Some(256000));
    assert_eq!(
        snapshot.permissions.as_ref().and_then(|value| value.approval.as_deref()),
        Some("never")
    );
    assert_eq!(snapshot.title.as_deref(), Some("Fixture title"));
    assert_eq!(snapshot.tool_names, vec!["read", "pwsh"]);
    assert_eq!(snapshot.usage.input_tokens, 10);
    assert_eq!(snapshot.usage.output_tokens, 5);
    assert_eq!(snapshot.usage.samples, 1);
    assert_eq!(snapshot.usage.complete, true);
    assert_eq!(snapshot.jobs.len(), 1);
    assert_eq!(snapshot.jobs[0].status.as_deref(), Some("completed"));
    assert_eq!(snapshot.turn.last_turn_end, Some(TurnReason::Completed));
    assert_eq!(snapshot.turn.open, Some(false));
    assert_eq!(
        snapshot.log_delivery.as_ref().and_then(|receipt| receipt.through_seq),
        Some(19)
    );
    assert_eq!(snapshot.unknown_event_types.get("future/unknown"), Some(&1));
    assert_eq!(snapshot.duplicate_events, 1);
    assert_eq!(snapshot.out_of_order_events, 1);
    assert_eq!(snapshot.malformed_lines, 1);
    assert!(snapshot.transcript.iter().any(|item| matches!(
        item,
        TranscriptItem::User { text, .. } if text == "hello"
    )));
    assert!(snapshot.transcript.iter().any(|item| matches!(
        item,
        TranscriptItem::Assistant { text, .. } if text == "hi there"
    )));
    assert!(snapshot.transcript.iter().any(|item| matches!(
        item,
        TranscriptItem::Tool { tool, text, .. } if tool == "read" && text == "file contents"
    )));
    assert!(snapshot.transcript.iter().any(|item| matches!(
        item,
        TranscriptItem::SystemOmitted { .. }
    )));
    assert!(!snapshot.transcript.iter().any(|item| matches!(
        item,
        TranscriptItem::Assistant { text, .. } if text.contains("secret")
    )));
}

#[test]
fn capabilities_show_real_surfaces_and_limits_instead_of_fake_ones() {
    let fixture = fixture();
    let adapter = DshNativeAdapter::new(fixture.config.clone()).unwrap();
    let projection = adapter.projection(SESSION).unwrap();
    let log = adapter.read_plain_log(SESSION).unwrap().unwrap();
    let snapshot = adapter.parse_session_log(&log);
    let report = adapter.capabilities(Some(&projection), Some(&snapshot));
    assert_eq!(report.model.state, "observed");
    assert_eq!(report.model.value.as_deref(), Some("deepseek-official/deepseek-flash"));
    assert_eq!(report.effort.state, "observed");
    assert_eq!(report.effort.value.as_deref(), Some("high"));
    assert!(!report.cancel.per_prompt);
    assert!(report.cancel.process_termination);
    assert_eq!(report.common_tools.state, "pending_dependency");
    assert_eq!(report.memory_context.state, "unsupported_without_native_plugin");
    assert!(report
        .surfaces
        .iter()
        .any(|surface| surface.name == "interactive_tui" && surface.support == "unavailable"));
    assert!(report
        .limits
        .iter()
        .any(|limit| limit.contains("effort")));
    let unknown = adapter.capabilities(None, None);
    assert_eq!(unknown.effort.state, "unknown");
}

#[test]
fn version_and_bounded_decoder_plan_are_explicit() {
    let fixture = fixture();
    let adapter = DshNativeAdapter::new(fixture.config.clone()).unwrap();
    adapter.verify_version("0.2.2-rc.1\n").unwrap();
    assert!(matches!(
        adapter.verify_version("0.2.1"),
        Err(DshNativeError::UnsupportedVersion { .. })
    ));

    let reader = NativeHomeReader::new(fixture.home.clone()).unwrap();
    let zstd_dir = fixture
        .home
        .join("sessions")
        .join("--zstd--")
        .join("session-zstd");
    dir(&zstd_dir);
    write(&zstd_dir.join(SESSION_LOG_FILENAME), "dummy");
    let node = fixture.root.join("node.exe");
    write(&node, "dummy");
    let command = reader.node_zstd_command(&node, "session-zstd").unwrap();
    assert_eq!(command.program, node);
    assert_eq!(command.args[0], "--input-type=module");
    assert_eq!(command.args[1], "-e");
    assert!(command.args[2].contains("zstdDecompressSync"));
    assert!(command.args[3].ends_with("session.v4.jsonl.zstd"));
    assert!(command.display.contains("<dsh-zstd-decoder>"));
    assert!(matches!(
        reader.read_plain_log("session-zstd"),
        Err(DshNativeError::DecoderRequired { .. })
    ));
}

#[test]
#[ignore = "requires the owner-supplied native home/node/session paths"]
fn real_native_session_log_decodes_to_model_effort_and_permissions() {
    let home = std::env::var("DSH_D3_HOME").expect("DSH_D3_HOME");
    let node = std::env::var("DSH_D3_NODE").expect("DSH_D3_NODE");
    let session = std::env::var("DSH_D3_SESSION").expect("DSH_D3_SESSION");
    let reader = NativeHomeReader::new(home).unwrap();
    let command = reader
        .node_zstd_command(Path::new(&node), &session)
        .unwrap();
    let output = Command::new(&command.program)
        .args(&command.args)
        .current_dir(&command.cwd)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "decoder failed: {:?}",
        String::from_utf8_lossy(&output.stderr)
    );
    let jsonl = String::from_utf8(output.stdout).unwrap();
    let snapshot = parse_jsonl(&jsonl);
    assert_eq!(
        snapshot.model.as_ref().map(|model| model.provider.as_str()),
        Some("deepseek-official")
    );
    assert_eq!(
        snapshot.model.as_ref().map(|model| model.model.as_str()),
        Some("deepseek-flash")
    );
    assert_eq!(snapshot.effort, Some(Effort::High));
    assert_eq!(snapshot.max_tokens, Some(256000));
    assert_eq!(
        snapshot.permissions.as_ref().and_then(|value| value.approval.as_deref()),
        Some("never")
    );
    assert!(snapshot.usage.samples > 0);
    assert!(snapshot.tool_names.iter().any(|tool| tool == "pwsh"));
    assert!(snapshot.identity.is_some());
}

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
#[test]
fn a_fake_native_jsonl_peer_process_feeds_the_parser() {
    let fixture = fixture();
    let adapter = DshNativeAdapter::new(fixture.config.clone()).unwrap();
    let peer = fixture.root.join("fake-peer.cmd");
    let mut body = String::from("@echo off\r\n");
    for line in live_session_log(&fixture.work.display().to_string()) {
        body.push_str(&format!("echo {line}\r\n"));
    }
    write(&peer, &body);
    let output = Command::new("cmd")
        .arg("/C")
        .arg(&peer)
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW: no visible shell
        .stdout(Stdio::piped())
        .output()
        .unwrap();
    assert!(output.status.success(), "fake peer failed: {:?}", output.status);
    let mut main = adapter
        .attach(
            adapter
                .plan(&base_request(SessionSelection::Resume {
                    session_id: SESSION.into(),
                }))
                .unwrap(),
        )
        .unwrap();
    let reader = BufReader::new(output.stdout.as_slice());
    for line in reader.lines() {
        let line = line.unwrap();
        if line.trim().is_empty() {
            continue;
        }
        main.observe_line(&line).unwrap();
    }
    let outcome = main.finish(ExitObservation::success());
    assert_eq!(outcome.state, TurnStateKind::Completed);
    assert_eq!(outcome.text, "done");
}

