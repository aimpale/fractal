//! Revoke admission over real owned SQL authority, with no native process.
use super::*;

#[test]
fn adopting_historical_revoke_does_not_revoke_another_runtime_but_its_own_marker_does() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("authority");
    let project = dir.path().join("project");
    let profiles = dir.path().join("synthetic-profiles");
    let bin = dir.path().join("synthetic-bin");
    for path in [&home, &project, &profiles, &bin] {
        std::fs::create_dir(path).unwrap();
    }
    let project = std::fs::canonicalize(project).unwrap();
    // Runtime::new validates paths. These inert files are never executed/read as
    // native profiles; this test never calls Runtime::run or spawn_and_bind.
    let fake_executable = bin.join("not-an-executable.fixture");
    let fake_patch = profiles.join("not-a-native-profile.fixture");
    std::fs::write(&fake_executable, b"inert test fixture").unwrap();
    std::fs::write(&fake_patch, b"inert test fixture").unwrap();
    let request = |label: &str| StartRequest {
        project: label.into(),
        cwd: project.clone(),
        scope: "one exact whole task".into(),
        allowed_task: format!("exact authorized task for {label}"),
        destination: "dsh".into(),
        primary: "codex".into(),
        max_assignments: 1,
        continuation: true,
        authority: "trusted-user:synthetic-runtime-test".into(),
        requested_model: None,
        requested_effort: None,
        worker_filesystem: FilesystemRights::WorkspaceWrite,
        logical_session_id: String::new(),
        native_thread_id: String::new(),
        producer: String::new(),
        zones: Vec::new(),
        session_trust: false,
        explicit_authorization: false,
    };
    let mut owner = Owner::open(&home).unwrap();
    let historical = owner.issue_work(&request("historical-a")).unwrap();
    let active = owner.issue_work(&request("active-b")).unwrap();
    assert_ne!(historical.work.id, active.work.id);
    let config = RuntimeConfig {
        codex: CodexConfig {
            exe: fake_executable.clone(), home: profiles.clone(), cwd: project.clone(),
            model: None, effort: None, sandbox: "read-only".into(),
            approval_policy: "on-request".into(),
        },
        dsh: DshConfig {
            cmd: fake_executable, home: profiles, cwd: project,
            additional_dirs: vec![], native_patch: fake_patch.clone(), local_patch: fake_patch,
            permission_mode: "workspace-write".into(), approval_policy: "never".into(),
        },
        timeout: Duration::from_secs(60), primary_extra: String::new(), expected_tokens: vec![],
        proof_dir: home.join("proof"), general: true, addressed: None, stop: None,
    };
    let mut runtime = Runtime::new(&mut owner, &active.work.id, config).unwrap();
    assert!(runtime.codex.is_none() && runtime.state.worker.is_none());
    // The no-return poll has no new native effect to authorize. A live worker
    // may replace its project entries, so this poll must not re-walk its tree.
    let project_path = runtime.config.dsh.cwd.clone();
    let temporarily_moved = project_path.with_extension("moving-fixture");
    std::fs::rename(&project_path, &temporarily_moved).unwrap();
    assert!(runtime.maybe_deliver().is_ok(), "a no-notification poll inspected a mutating worker project");
    assert!(runtime.state.return_request_id.is_none());
    std::fs::rename(&temporarily_moved, &project_path).unwrap();
    Owner::write_revoke_marker(&home, &historical.work.id, "revoke historical work only", "trusted-user:test").unwrap();
    runtime.check_revoke();
    assert!(runtime.owner.store().load_work(&historical.work.id).unwrap().unwrap().revoked_at_ms.is_some());
    assert!(runtime.owner.store().load_work(&active.work.id).unwrap().unwrap().revoked_at_ms.is_none());
    assert!(runtime.owner.store().load_grant(&active.grant.id).unwrap().unwrap().revoked_at_ms.is_none());
    assert!(!runtime.state.revoked, "an applied marker for A revoked runtime B");
    assert!(!runtime.state.stop_requested && !runtime.state.kill_primary_requested);
    assert!(runtime.state.fatal.is_none());
    assert!(runtime.check_effect().is_ok(), "historical A removed current B's authority");

    Owner::write_revoke_marker(&home, &active.work.id, "revoke this exact work", "trusted-user:test").unwrap();
    runtime.check_revoke();
    assert!(runtime.state.revoked, "current durable work revocation was not adopted");
    assert!(runtime.owner.store().load_work(&active.work.id).unwrap().unwrap().revoked_at_ms.is_some());
    assert!(runtime.owner.store().load_grant(&active.grant.id).unwrap().unwrap().revoked_at_ms.is_some());
    assert!(runtime.check_effect().is_err());
    assert!(!runtime.state.stop_requested, "whole-work revoke was rewritten as a user Stop");
    assert!(runtime.codex.is_none() && runtime.state.worker.is_none());
    runtime.check_revoke();
    assert!(runtime.state.revoked);
}
