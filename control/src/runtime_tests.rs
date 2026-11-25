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

#[test]
fn addressed_runtime_cannot_substitute_another_primary_or_reenter_the_private_harness() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let profiles = temp.path().join("inert-owned-fixtures");
    std::fs::create_dir(&project).unwrap(); std::fs::create_dir(&profiles).unwrap();
    let executable = profiles.join("not-an-executable.fixture");
    let patch = profiles.join("not-a-profile.fixture");
    std::fs::write(&executable,b"inert fixture, never executed").unwrap();
    std::fs::write(&patch,b"inert fixture, never read as native configuration").unwrap();
    let mut owner = Owner::open(&temp.path().join("authority")).unwrap();
    let request = StartRequest {
        project:"owned fixture".into(),cwd:project.clone(),scope:"addressed-return-v1: frozen primary".into(),
        allowed_task:"bounded task".into(),destination:"dsh".into(),primary:"codex".into(),max_assignments:1,
        continuation:true,authority:"trusted-user:test".into(),requested_model:None,requested_effort:None,
        worker_filesystem:FilesystemRights::WorkspaceWrite,logical_session_id:"session-a".into(),native_thread_id:"thread-a".into(),
        producer:"host".into(),zones:vec![],session_trust:false,explicit_authorization:true,
    };
    let view = owner.issue_work(&request).unwrap();
    let config = RuntimeConfig {
        codex:CodexConfig {exe:executable.clone(),home:profiles.clone(),cwd:project.clone(),model:None,effort:None,sandbox:"read-only".into(),approval_policy:"on-request".into()},
        dsh:DshConfig {cmd:executable,home:profiles,cwd:project,additional_dirs:vec![],native_patch:patch.clone(),local_patch:patch,permission_mode:"workspace-write".into(),approval_policy:"never".into()},
        timeout:Duration::from_secs(10),primary_extra:String::new(),expected_tokens:vec![],proof_dir:temp.path().join("proof"),general:true,
        addressed:Some(AddressedPrimary {logical_session_id:"session-a".into(),provider:"codex".into(),native_thread_id:"thread-a".into(),producer:"host".into()}),stop:None,
    };
    let runtime = Runtime::new(&mut owner,&view.work.id,config.clone()).unwrap();
    assert!(runtime.codex.is_none() && runtime.state.worker.is_none());
    drop(runtime);
    let mut wrong = config.clone(); wrong.addressed.as_mut().unwrap().native_thread_id = "another-thread".into();
    assert!(matches!(Runtime::new(&mut owner,&view.work.id,wrong),Err(RuntimeError::Preflight(message)) if message.contains("frozen authorized primary")));
    let mut private = config; private.addressed = None;
    assert!(matches!(Runtime::new(&mut owner,&view.work.id,private),Err(RuntimeError::Preflight(message)) if message.contains("fresh private primary")));
    assert!(owner.inspect(&view.work.id).unwrap().attempts.is_empty());
    assert!(owner.inspect(&view.work.id).unwrap().bindings.is_empty());
}

// ---- addressed recipient rule (pure, no native process) ----

fn addressed_fixture() -> (AddressedPrimary, NativeBinding, Work, Revision, Grant) {
    let work = Work {
        id: "work-recipient".into(),
        project: "synthetic-project".into(),
        scope: "addressed-return-v1".into(),
        created_at_ms: 1,
        revoked_at_ms: None,
        revoke_reason: None,
    };
    let revision = Revision {
        work_id: work.id.clone(),
        revision: 2,
        created_at_ms: 1,
        authority: "test:trusted".into(),
        state: revision_state::OPEN.into(),
    };
    let grant = Grant {
        id: "grant-recipient".into(),
        work_id: work.id.clone(),
        revision: 2,
        destination: "dsh".into(),
        scope: "addressed-return-v1".into(),
        allowed_task: "exact task".into(),
        allowed_task_hash: sha256_hex(b"exact task"),
        max_assignments: 1,
        used_assignments: 0,
        continuation: true,
        created_at_ms: 1,
        revoked_at_ms: None,
        authority: "test:trusted".into(),
        execution_policy: ExecutionPolicy {
            project_root: "C:/synthetic/project".into(),
            filesystem: FilesystemRights::WorkspaceWrite,
        },
    };
    let binding = NativeBinding {
        id: "bind-recipient".into(),
        work_id: work.id.clone(),
        revision: 2,
        adapter: "codex-app-server".into(),
        adapter_version: "0.167.2".into(),
        connection_id: "conn-b".into(),
        thread_id: "thread-b".into(),
        model_reported: None,
        effort_reported: None,
        cwd: "C:/synthetic/project".into(),
        created_at_ms: 1,
    };
    let primary = AddressedPrimary {
        logical_session_id: "session-b".into(),
        provider: "codex".into(),
        native_thread_id: "thread-b".into(),
        producer: "host".into(),
    };
    (primary, binding, work, revision, grant)
}

#[test]
fn addressed_recipient_is_the_frozen_primary_and_its_bound_thread() {
    let (primary, binding, work, revision, grant) = addressed_fixture();
    let row = addressed_recipient(&primary, Some(&binding), &work, &revision, &grant).unwrap();
    assert_eq!(row.recipient_id, "session-b");
    assert_eq!(row.logical_session_id, "session-b");
    assert_eq!(row.target_connection, "conn-b");
    assert_eq!(row.target_thread, "thread-b");
    assert_eq!(row.recipient_work_id, work.id);
    assert_eq!(row.recipient_revision, 2);
    assert_eq!(row.grant_id, grant.id);
    assert!(row.continuation, "a model effect needs the current grant");
    assert_eq!(row.visibility, delivery_visibility::RESULT);
}

#[test]
fn addressed_recipient_refuses_a_foreign_thread_or_missing_binding() {
    let (primary, binding, work, revision, grant) = addressed_fixture();
    let mut foreign = binding.clone();
    foreign.thread_id = "thread-focused-tab".into();
    assert!(addressed_recipient(&primary, Some(&foreign), &work, &revision, &grant).is_none(),
        "a focused tab's thread is not the frozen recipient thread");
    let mut empty_conn = binding.clone();
    empty_conn.connection_id.clear();
    assert!(addressed_recipient(&primary, Some(&empty_conn), &work, &revision, &grant).is_none());
    assert!(addressed_recipient(&primary, None, &work, &revision, &grant).is_none());
    let mut unnamed = primary.clone();
    unnamed.logical_session_id.clear();
    assert!(addressed_recipient(&unnamed, Some(&binding), &work, &revision, &grant).is_none());
}

/// T1: the addressed finalize branch is the only production seam that was
/// missing the durable return notification.  The worker is an inert `.cmd`
/// batch file that ignores every argument and exits 0; this is neither dsh nor
/// a model, and the native channel stays fake.
#[cfg(windows)]
#[test]
fn addressed_finalize_commits_one_result_with_its_pending_notification() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("authority");
    let project = temp.path().join("project");
    let profiles = temp.path().join("profiles");
    for path in [&home, &project, &profiles] {
        std::fs::create_dir(path).unwrap();
    }
    let project = std::fs::canonicalize(project).unwrap();
    let fake_worker = profiles.join("fake-dsh.cmd");
    std::fs::write(&fake_worker, "@echo off\r\nexit /b 0\r\n").unwrap();
    let native_patch = profiles.join("native.yml");
    let local_patch = profiles.join("local.yml");
    std::fs::write(&native_patch, "inert fixture").unwrap();
    std::fs::write(&local_patch, "inert fixture").unwrap();
    let fake_executable = profiles.join("not-an-executable.fixture");
    std::fs::write(&fake_executable, "inert fixture").unwrap();
    let addressed = AddressedPrimary {
        logical_session_id: "session-a".into(),
        provider: "codex".into(),
        native_thread_id: "thread-a".into(),
        producer: "host".into(),
    };
    let config = RuntimeConfig {
        codex: CodexConfig {
            exe: fake_executable,
            home: profiles.clone(),
            cwd: project.clone(),
            model: None,
            effort: None,
            sandbox: "read-only".into(),
            approval_policy: "on-request".into(),
        },
        dsh: DshConfig {
            cmd: fake_worker,
            home: profiles,
            cwd: project.clone(),
            additional_dirs: vec![],
            native_patch,
            local_patch,
            permission_mode: "workspace-write".into(),
            approval_policy: "never".into(),
        },
        timeout: Duration::from_secs(10),
        primary_extra: String::new(),
        expected_tokens: vec![],
        proof_dir: temp.path().join("proof"),
        general: true,
        addressed: Some(addressed.clone()),
        stop: None,
    };
    let request = StartRequest {
        project: "owned fixture".into(),
        cwd: project,
        scope: "addressed-return-v1: frozen primary".into(),
        allowed_task: "bounded addressed task".into(),
        destination: "dsh".into(),
        primary: "codex".into(),
        max_assignments: 1,
        continuation: true,
        authority: "trusted-user:test".into(),
        requested_model: None,
        requested_effort: None,
        worker_filesystem: FilesystemRights::WorkspaceWrite,
        logical_session_id: "session-a".into(),
        native_thread_id: "thread-a".into(),
        producer: "host".into(),
        zones: vec![],
        session_trust: false,
        explicit_authorization: true,
    };
    let mut owner = Owner::open(&home).unwrap();
    let view = owner.issue_work(&request).unwrap();
    let work_id = view.work.id.clone();
    let mut runtime = Runtime::new(&mut owner, &work_id, config).unwrap();
    runtime.bind_existing_primary(&addressed).unwrap();
    runtime.accept_host_delegation().unwrap();

    let worker = DshWorker::spawn(&runtime.config.dsh).unwrap();
    runtime.state.worker = Some(worker);
    runtime.state.worker_collected.text = "checked addressed result".into();
    runtime.state.worker_collected.final_reason = Some("completed".into());
    runtime.state.worker_collected.events = 1;
    runtime.finalize_worker(WorkerEnd::Natural);

    let notification_id = runtime
        .state
        .notification_id
        .clone()
        .expect("the addressed branch must carry the pending notification id");
    let result_id = runtime.state.result_id.clone().expect("addressed result id");
    let notification = runtime
        .owner
        .store()
        .load_notification(&notification_id)
        .unwrap()
        .expect("pending notification row");
    assert_eq!(notification.state, notification_state::PENDING);
    assert_eq!(notification.target_connection, "logical:session-a");
    assert_eq!(notification.target_thread, "thread-a");
    assert_eq!(notification.result_id, result_id);

    let inspected = runtime.owner.inspect(&work_id).unwrap();
    assert_eq!(inspected.results.len(), 1);
    assert_eq!(inspected.notifications.len(), 1);
    assert_eq!(inspected.addressed_deliveries.len(), 1);
    assert_eq!(inspected.results[0].id, result_id);
    assert_eq!(inspected.addressed_deliveries[0].result_id, result_id);
    assert_eq!(inspected.addressed_deliveries[0].state, delivery_state::PENDING);
    assert!(inspected.addressed_deliveries[0].received_at_ms.is_none(),
        "read/visibility state is not the return receipt");
    drop(inspected);

    // A second observation is not a second result, notification or delivery.
    runtime.finalize_worker(WorkerEnd::Natural);
    let after = runtime.owner.inspect(&work_id).unwrap();
    assert_eq!(after.results.len(), 1);
    assert_eq!(after.notifications.len(), 1);
    assert_eq!(after.addressed_deliveries.len(), 1);
    assert_eq!(runtime.state.result_id.as_deref(), Some(result_id.as_str()));
    assert_eq!(runtime.state.notification_id.as_deref(), Some(notification_id.as_str()));
}
