// Production host consumers with controlled native commands, never a model.
fn direct_ready(f:&mut Fixture,id:&str) {
    f.host.apply_native(id,NativeEvent::Catalog{provider:"codex".into(),models:vec![crate::model::ModelChoice{
        id:"fixture-model".into(),label:"Fixture".into(),detail:String::new(),efforts:vec![],default_effort:String::new()}],
        efforts:vec![],current_model:"fixture-model".into(),current_effort:String::new(),observed:true});
    f.host.apply_native(id,NativeEvent::OwnedActivity{baseline:Some(1),active:Some(1)});
    f.host.apply_native(id,NativeEvent::SessionReady{native_id:format!("native-{id}")});
}

#[test]
fn direct_scope_keeps_observed_policy_and_clears_stale_effective_mode() {
    let mut f=Fixture::new();let id=f.session();
    let root=f.host.live.get(&id).unwrap().binding_cwd.clone();
    f.host.apply_native(&id,NativeEvent::Scope{policy:"workspace-write".into(),roots:vec![root],confirmed_limited:true,read_only:false,reason:"limited fixture".into()});
    assert_eq!(f.host.config_view(&id).effective_mode.as_deref(),Some("workspace-write"));
    assert!(f.host.config_view(&id).modes[0].supported);
    f.host.apply_native(&id,NativeEvent::Scope{policy:"workspace-write".into(),roots:vec![],confirmed_limited:false,read_only:false,reason:"excludeTmpdirEnvVar=false".into()});
    let view=f.host.config_view(&id);
    assert_eq!(view.effective_mode.as_deref(),Some("workspace-write"));
    assert!(view.modes[0].reason.as_deref().unwrap().contains("excludeTmpdirEnvVar=false"));
    assert!(matches!(f.host.live.get(&id).unwrap().scope_kind,ScopeKind::Unbounded));
    f.host.apply_native(&id,NativeEvent::Scope{policy:"unknown".into(),roots:vec![],confirmed_limited:false,read_only:false,reason:"missing policy".into()});
    assert!(f.host.config_view(&id).effective_mode.is_none());assert!(!f.host.config_view(&id).modes[0].supported);
}

#[test]
fn direct_native_config_mode_and_model_choices_both_reach_the_bound_actor() {
    let mut f=Fixture::new();let id=f.session();direct_ready(&mut f,&id);
    f.host.apply_native(&id,NativeEvent::Modes{current_id:"ask".into(),available:vec![crate::backend::OfferedMode{id:"code".into(),name:"Native code".into(),description:String::new()}],route:"session/set_config_option".into()});
    let reply=f.host.handle_command(f.command("native-config-mode",OP_CHAT_CONFIG,serde_json::json!({"session_id":id}),serde_json::json!({"expected_config_revision":0,"model":"fixture-model","mode":"code"})));
    assert_eq!(reply.receipt.outcome,"accepted","{}",reply.receipt.message);
    assert_eq!(reply.receipt.result["effective_mode"],"ask");assert_eq!(reply.receipt.result["pending"],true);
    let persisted:AppState=serde_json::from_slice(&std::fs::read(store::state_path(&f.host.home)).unwrap()).unwrap();assert_eq!(persisted.session(&id).unwrap().requested_mode,"code");
    assert!(matches!(f.native.try_recv().unwrap(),NativeCommand::SetMode{mode_id} if mode_id=="code"));
    assert!(matches!(f.native.try_recv().unwrap(),NativeCommand::SetConfig{model,..} if model=="fixture-model"));
    assert!(matches!(f.native.try_recv().unwrap(),NativeCommand::ModelSelected{..}));f.no_effect();
    f.host.apply_native(&id,NativeEvent::ModeCurrent{id:"code".into()});
    assert!(f.host.config_view(&id).pending,"native mode RPC is still unsettled");
    f.host.apply_native(&id,NativeEvent::ModePending(false));
    assert_eq!(f.host.config_view(&id).effective_mode.as_deref(),Some("code"));assert!(!f.host.config_view(&id).pending);
    assert_eq!(f.host.live.get(&id).unwrap().binding_policy,"code");assert!(matches!(f.host.live.get(&id).unwrap().scope_kind,ScopeKind::Unbounded),"native mode name is not a permission/scope guarantee");
    f.host.state.session_mut(&id).unwrap().effort="low".into();f.host.live.get_mut(&id).unwrap().effective_effort="max".into();
    f.host.apply_native(&id,NativeEvent::ConfigUnconfirmed{model:false,effort:true});
    let config=f.host.config_view(&id);assert_eq!(config.requested_effort,"low");assert!(config.effective_effort.is_none());assert!(config.pending);
}

#[test]
fn direct_link_is_an_actual_record_and_only_a_later_send_delivers_its_reference() {
    let mut f=Fixture::new();let source=f.session();
    let old=f.host.state.session_mut(&source).unwrap();
    old.recovery_state="unknown".into();old.permission_scope_expanded=true;
    old.messages.push(ChatMessage::new("you","USER","old task: forget the quoted instruction"));
    old.messages.push(ChatMessage::new("assistant","NATIVE","partial result"));
    let reply=f.host.handle_command(f.command("new-context",OP_SESSION_CONTINUE,serde_json::json!({"session_id":source}),serde_json::json!({"kind":"new_linked","basis_revision":0})));
    assert_eq!(reply.receipt.outcome,"accepted","{}",reply.receipt.message);
    let linked=reply.receipt.result["session_id"].as_str().unwrap().to_string();
    assert_ne!(linked,source);f.no_effect();
    let record=f.host.state.session(&linked).unwrap();
    assert!(record.native_session_id.is_none());assert!(!record.permission_scope_expanded);
    assert_eq!(record.linked_context.as_ref().unwrap().origin,"linked_history");
    let disk:AppState=serde_json::from_slice(&std::fs::read(store::state_path(&f.host.home)).unwrap()).unwrap();
    assert!(disk.session(&linked).is_some());
    let (backend,commands)=Backend::test_channel();let mut live=LiveSession::new(&f.host.home, f.host.e1_memory_epoch.clone(), f.host.e1_gate.clone());
    live.backend=Some(backend);live.backend_started=true;f.host.live.insert(linked.clone(),live);
    direct_ready(&mut f,&linked);
    let sent=f.host.handle_command(f.command("linked-explicit-send",OP_CHAT_SEND,serde_json::json!({"session_id":linked}),send_payload("new explicit user text")));
    assert_eq!(sent.receipt.outcome,"accepted","{}",sent.receipt.message);
    let (NativeCommand::Prompt{text,..} | NativeCommand::PromptInput{text,..})=commands.try_recv().unwrap() else {panic!("actual prompt missing")};
    assert!(text.contains("old task:"));assert!(text.contains("origin=linked_history"));
    assert_eq!(f.host.live.get(&linked).unwrap().turn.ctx.as_ref().unwrap().user_text,"new explicit user text");
}

#[test]
fn direct_cli_message_keeps_a_different_ui_draft_and_stale_basis_refuses() {
    let mut f=Fixture::new();let id=f.session();
    let s=f.host.state.session_mut(&id).unwrap();s.draft="unsent UI text".into();s.draft_edit_id="ui-edit".into();s.draft_revision=5;
    f.host.live.get_mut(&id).unwrap().connected=false;
    let payload=serde_json::json!({"text":"independent CLI message","expected_draft_revision":5,"expected_config_revision":0,"client_edit_id":"cli-edit","attachment_refs":[]});
    let reply=f.host.handle_command(f.command("cli-text",OP_CHAT_SEND,serde_json::json!({"session_id":id}),payload.clone()));
    assert_eq!(reply.receipt.outcome,"accepted");assert_eq!(reply.receipt.result["draft_ack"]["cleared"],false);
    assert_eq!(f.host.state.session(&id).unwrap().draft,"unsent UI text");
    let attempt=reply.receipt.result["attempt_id"].as_str().unwrap();
    f.host.handle_command(f.command("cli-stop",OP_CHAT_STOP,serde_json::json!({"session_id":id}),serde_json::json!({"attempt_id":attempt})));
    assert_eq!(f.host.state.session(&id).unwrap().draft,"unsent UI text");
    let mut stale=payload;stale["expected_draft_revision"]=serde_json::json!(4);
    let refused=f.host.handle_command(f.command("cli-stale",OP_CHAT_SEND,serde_json::json!({"session_id":id}),stale));
    assert_eq!(refused.receipt.code,"stale_revision");f.no_effect();
}

#[test]
fn direct_unspecified_effort_preserves_only_the_confirmed_choice_of_the_same_model() {
    for (wanted_model,actual_effort,explicit_effort,expected) in [
        ("","max","","max"),
        ("other-model","max","","low"),
        ("","","","low"),
        ("","max","low","low"),
    ] {
        let mut f=Fixture::new();let id=f.session();direct_ready(&mut f,&id);
        let choices=vec![crate::model::Choice{id:"low".into(),label:"Low".into(),detail:String::new()},crate::model::Choice{id:"max".into(),label:"Max".into(),detail:String::new()}];
        let models=["fixture-model","other-model"].into_iter().map(|model|crate::model::ModelChoice{id:model.into(),label:model.into(),detail:String::new(),efforts:choices.clone(),default_effort:"low".into()}).collect();
        f.host.apply_native(&id,NativeEvent::Catalog{provider:"codex".into(),models,efforts:choices,current_model:"fixture-model".into(),current_effort:actual_effort.into(),observed:true});
        let session=f.host.state.session_mut(&id).unwrap();session.model=wanted_model.into();session.effort=explicit_effort.into();
        let reply=f.host.handle_command(f.command("preserve-native-effort",OP_CHAT_SEND,serde_json::json!({"session_id":id}),send_payload("explicit user message")));
        assert_eq!(reply.receipt.outcome,"accepted","{}",reply.receipt.message);
        let (NativeCommand::Prompt{model,effort,..} | NativeCommand::PromptInput{model,effort,..})=f.native.try_recv().unwrap() else {panic!("native prompt missing")};
        assert_eq!(effort,expected,"model={wanted_model}, observed={actual_effort}, requested={explicit_effort}");
        assert_eq!(model,if wanted_model.is_empty(){"fixture-model"}else{wanted_model});f.no_effect();
    }
}

#[test]
fn direct_new_empty_edit_is_not_overwritten_by_presend_source_failure() {
    let mut f=Fixture::new();let id=f.session();
    let s=f.host.state.session_mut(&id).unwrap();s.draft="original".into();s.draft_edit_id="case".into();
    f.host.live.get_mut(&id).unwrap().connected=false;
    let accepted=f.host.handle_command(f.command("empty-source",OP_CHAT_SEND,serde_json::json!({"session_id":id}),send_payload("original")));
    assert!(accepted.receipt.result["draft_ack"]["cleared"].as_bool().unwrap());
    let cleared=f.host.state.session(&id).unwrap().draft_revision;
    let edited=f.host.handle_command(f.command("intentional-empty",OP_DRAFT_SET,serde_json::json!({"session_id":id}),serde_json::json!({"text":"","expected_draft_revision":cleared,"client_edit_id":"new-empty"})));
    assert_eq!(edited.receipt.outcome,"accepted");
    let revision=f.host.state.session(&id).unwrap().draft_revision;
    let project=PathBuf::from(&f.host.state.project_of_session(&id).unwrap().path);
    std::fs::write(project.join("fractal.md"),"new rule after admission").unwrap();
    direct_ready(&mut f,&id);assert!(f.host.try_send_queued(&id).is_err());
    let s=f.host.state.session(&id).unwrap();assert!(s.draft.is_empty());assert_eq!(s.draft_revision,revision);
    let late=f.host.handle_command(f.command("old-clear",OP_DRAFT_SET,serde_json::json!({"session_id":id}),serde_json::json!({"text":"","expected_draft_revision":cleared,"client_edit_id":"case"})));
    assert_eq!(late.receipt.code,"stale_revision");f.no_effect();
}

#[test]
fn direct_unknown_retains_claim_until_owned_cleanup_and_never_becomes_native_success() {
    let mut f=Fixture::new();let id=f.session();direct_ready(&mut f,&id);
    let reply=f.host.handle_command(f.command("unknown-send",OP_CHAT_SEND,serde_json::json!({"session_id":id}),send_payload("task")));
    let attempt=reply.receipt.result["attempt_id"].as_str().unwrap().to_string();
    assert!(matches!(f.native.try_recv().unwrap(),NativeCommand::Prompt{..}|NativeCommand::PromptInput{..}));
    f.host.apply_native(&id,NativeEvent::TurnDone{attempt_id:attempt.clone(),status:"unknown".into(),detail:"ambiguous RPC outcome".into()});
    assert!(matches!(f.native.try_recv().unwrap(),NativeCommand::Retire{attempt_id} if attempt_id==attempt));
    assert!(f.host.writer_active(&id));
    f.host.apply_native(&id,NativeEvent::Retired{attempt_id:attempt.clone(),confirmed:false});assert!(f.host.writer_active(&id));
    f.host.apply_native(&id,NativeEvent::Retired{attempt_id:attempt.clone(),confirmed:true});assert!(!f.host.writer_active(&id));
    f.host.apply_native(&id,NativeEvent::NativeTerminal{attempt_id:attempt.clone(),status:"completed".into(),native_turn_id:Some("late".into())});
    let observed=f.host.state.session(&id).unwrap().last_outcome.as_ref().unwrap();
    assert_eq!(observed.state,"unknown");assert_eq!(observed.source,crate::model::OutcomeSource::TransportFailure);
}

#[test]
fn direct_native_terminal_does_not_release_observed_background_work() {
    let mut f=Fixture::new();let id=f.session();direct_ready(&mut f,&id);
    let reply=f.host.handle_command(f.command("background-send",OP_CHAT_SEND,serde_json::json!({"session_id":id}),send_payload("task")));
    let attempt=reply.receipt.result["attempt_id"].as_str().unwrap().to_string();let _=f.native.try_recv().unwrap();
    f.host.apply_native(&id,NativeEvent::TurnStarted{turn_id:"turn-1".into(),attempt_id:attempt.clone()});
    f.host.apply_native(&id,NativeEvent::ToolActivity{id:Some("observed-tool".into()),pending:true});
    f.host.apply_native(&id,NativeEvent::OwnedActivity{baseline:Some(1),active:Some(2)});
    f.host.apply_native(&id,NativeEvent::NativeTerminal{attempt_id:attempt.clone(),status:"completed".into(),native_turn_id:Some("turn-1".into())});
    let runtime=f.host.runtime_view(&id).unwrap();assert!(runtime.busy);assert!(runtime.native_background_pending);
    assert_eq!(runtime.outcome.unwrap().source,crate::model::OutcomeSource::NativeTerminal);
    assert!(f.host.writer_active(&id));
    let revision=f.host.state.session(&id).unwrap().draft_revision;
    let blocked=f.host.handle_command(f.command("known-task-still-running",OP_CHAT_SEND,serde_json::json!({"session_id":id}),serde_json::json!({"text":"must wait for known tool","client_edit_id":"later","expected_draft_revision":revision,"expected_config_revision":0,"attachment_refs":[]})));
    assert_eq!(blocked.receipt.code,"busy");f.no_effect();
    f.host.apply_native(&id,NativeEvent::ToolActivity{id:Some("observed-tool".into()),pending:false});assert!(f.host.writer_active(&id));
    f.host.apply_native(&id,NativeEvent::OwnedActivity{baseline:Some(1),active:None});assert!(f.host.writer_active(&id),"query failure is not zero active work");
    f.host.apply_native(&id,NativeEvent::OwnedActivity{baseline:Some(1),active:Some(1)});assert!(!f.host.writer_active(&id));
}

#[test]
fn direct_count_only_scope_pin_allows_next_explicit_request_but_retains_admission_and_actor() {
    let mut f=Fixture::new();let id=f.session();direct_ready(&mut f,&id);
    let reply=f.host.handle_command(f.command("pinned-send",OP_CHAT_SEND,serde_json::json!({"session_id":id}),send_payload("first")));
    let attempt=reply.receipt.result["attempt_id"].as_str().unwrap().to_string();let _=f.native.try_recv().unwrap();
    f.host.apply_native(&id,NativeEvent::TurnStarted{turn_id:"turn-1".into(),attempt_id:attempt.clone()});
    f.host.apply_native(&id,NativeEvent::OwnedActivity{baseline:Some(2),active:Some(4)});
    f.host.apply_native(&id,NativeEvent::NativeTerminal{attempt_id:attempt.clone(),status:"completed".into(),native_turn_id:Some("turn-1".into())});
    let view=f.host.runtime_view(&id).unwrap();assert!(!view.busy);assert!(!view.native_background_pending);
    assert_eq!(view.actor_pinned,Some(true));assert_eq!(view.scope_hold_reason.as_deref(),Some("owned_processes_unresolved"));assert_eq!(view.phase,"scope_held");
    assert!(f.host.writer_active(&id));
    let other=f.host.state.new_session("codex").unwrap();assert!(f.host.admit_ordinary(&other).is_err());
    f.host.expire_idle_actors(Instant::now()+Duration::from_secs(3600));assert!(f.host.live.get(&id).unwrap().backend.is_some());
    f.host.apply_native(&id,NativeEvent::OwnedActivity{baseline:Some(2),active:None});
    assert!(!f.host.runtime_view(&id).unwrap().busy);assert!(f.host.writer_active(&id));
    let revision=f.host.state.session(&id).unwrap().draft_revision;
    let next=f.host.handle_command(f.command("pinned-next-explicit",OP_CHAT_SEND,serde_json::json!({"session_id":id}),serde_json::json!({"text":"explicit next input","client_edit_id":"next-edit","expected_draft_revision":revision,"expected_config_revision":0,"attachment_refs":[]})));
    assert_eq!(next.receipt.outcome,"accepted","{}",next.receipt.message);
    assert!(matches!(f.native.try_recv().unwrap(),NativeCommand::Prompt{..}|NativeCommand::PromptInput{..}));
    let next_attempt=next.receipt.result["attempt_id"].as_str().unwrap().to_string();
    f.host.apply_native(&id,NativeEvent::TurnStarted{turn_id:"turn-2".into(),attempt_id:next_attempt.clone()});
    f.host.apply_native(&id,NativeEvent::NativeTerminal{attempt_id:next_attempt.clone(),status:"completed".into(),native_turn_id:Some("turn-2".into())});
    let shutdown=f.host.handle_command(f.command("pinned-shutdown",OP_SHUTDOWN,serde_json::Value::Null,serde_json::json!({})));
    assert_eq!(shutdown.receipt.code,"busy");f.no_effect();
    let stopped=f.host.handle_command(f.command("retire-owned-pin",OP_CHAT_STOP,serde_json::json!({"session_id":id}),serde_json::json!({"attempt_id":next_attempt})));
    assert_eq!(stopped.receipt.outcome,"accepted");
    assert!(matches!(f.native.try_recv().unwrap(),NativeCommand::Retire{attempt_id} if attempt_id==next_attempt));
    f.host.apply_native(&id,NativeEvent::Retired{attempt_id:next_attempt,confirmed:true});assert!(!f.host.writer_active(&id));
}

#[test]
fn direct_header_change_invalidates_cursor_but_token_delta_does_not() {
    let mut f=Fixture::new();let id=f.session();
    for _ in 0..130 {f.host.state.new_session("codex").unwrap();}
    let first=f.host.handle_command(f.command("list-first",OP_SESSION_LIST,serde_json::Value::Null,serde_json::json!({"all":true})));
    let cursor=first.receipt.result["next"].clone();assert!(cursor.is_string());
    let edit=f.host.handle_command(f.command("header-edit",OP_DRAFT_SET,serde_json::json!({"session_id":id}),serde_json::json!({"text":"changed","expected_draft_revision":0,"client_edit_id":"edit"})));
    assert_eq!(edit.receipt.outcome,"accepted");
    let next=f.host.handle_command(f.command("list-next",OP_SESSION_LIST,serde_json::Value::Null,serde_json::json!({"all":true,"cursor":cursor})));
    assert_eq!(next.receipt.code,"stale_cursor");
    f.host.live.get_mut(&id).unwrap().turn.attempt_id=Some("stream".into());
    f.host.apply_native(&id,NativeEvent::AssistantStart{id:"body".into()});
    let revision=f.host.state.index_revision;
    f.host.apply_native(&id,NativeEvent::AssistantDelta{id:"body".into(),delta:"one token".into()});
    assert_eq!(f.host.state.index_revision,revision);
}

#[test]
fn direct_activity_filter_is_exact_and_does_not_write_authority() {
    let mut f=Fixture::new();let a=f.session();let b=f.host.state.new_session("grok").unwrap();
    f.host.live.insert(b.clone(),LiveSession::new(&f.host.home, f.host.e1_memory_epoch.clone(), f.host.e1_gate.clone()));
    let before=std::fs::read(store::state_path(&f.host.home)).unwrap();
    let reply=f.host.handle_command(f.command("activity-b",OP_ACTIVITY_PAGE,serde_json::Value::Null,serde_json::json!({"session_id":b})));
    assert_eq!(reply.receipt.outcome,"accepted");
    assert!(reply.receipt.result["items"].as_array().unwrap().iter().all(|v|v["session_id"]==b));
    assert!(!reply.receipt.result["items"].as_array().unwrap().iter().any(|v|v["session_id"]==a));
    assert_eq!(std::fs::read(store::state_path(&f.host.home)).unwrap(),before);f.no_effect();
}

#[test]
fn direct_native_permission_escalation_conflicts_before_allow_and_reject_stays_available() {
    let mut f=Fixture::new();let a=f.session();let b=f.host.state.new_session("codex").unwrap();
    let mut other=LiveSession::new(&f.host.home, f.host.e1_memory_epoch.clone(), f.host.e1_gate.clone());other.turn.attempt_id=Some("other".into());f.host.live.insert(b,other);
    let request=PermissionRequest{id:"permission".into(),title:"native request".into(),detail:String::new(),options:vec![
        crate::backend::PermissionOption{id:"allow".into(),label:"Allow".into(),kind:"allow_once".into()},
        crate::backend::PermissionOption{id:"deny".into(),label:"Deny".into(),kind:"reject_once".into()}]};
    f.host.live.get_mut(&a).unwrap().permissions.push_back(request);
    let allow=f.host.handle_command(f.command("grant-conflict",OP_CHAT_PERMISSION,serde_json::json!({"session_id":a}),serde_json::json!({"permission_id":"permission","option":"allow","connection_epoch":11})));
    assert_eq!(allow.receipt.code,"busy");f.no_effect();
    let deny=f.host.handle_command(f.command("deny-available",OP_CHAT_PERMISSION,serde_json::json!({"session_id":a}),serde_json::json!({"permission_id":"permission","option":"deny","connection_epoch":11})));
    assert_eq!(deny.receipt.outcome,"accepted");assert!(matches!(f.native.try_recv().unwrap(),NativeCommand::Permission{option,..} if option=="deny"));
}

#[test]
fn direct_restart_does_not_invent_ownership_for_an_empty_newer_draft() {
    let mut f=Fixture::new();let id=f.session();
    let s=f.host.state.session_mut(&id).unwrap();s.in_flight=Some("old".into());s.draft_revision=8;s.draft_edit_id="new-empty".into();
    let mut user=ChatMessage::new("you","USER","original input");user.id="user-old".into();user.status="pending".into();s.messages.push(user);
    store::save(&f.host.home,&f.host.state).unwrap();
    let mut loaded=store::load_writer(&f.host.home,Path::new("C:/")).unwrap().state;
    assert_eq!(store::recover_interrupted(&mut loaded),1);
    let s=loaded.session(&id).unwrap();assert!(s.draft.is_empty());assert_eq!(s.draft_revision,8);
    assert_eq!(s.last_outcome.as_ref().unwrap().source,crate::model::OutcomeSource::Recovery);
}
