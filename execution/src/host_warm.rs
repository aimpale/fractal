//! Finite prepare-only actors, owned by the same host as logical sessions.
use super::*;

impl Host {
    pub(super) fn prepare_provider(&mut self,provider:&str,cwd:&str)->Result<(),String> {
        // A route that is not connected is reported through `omitted` without
        // creating a native actor or starting a process.
        if let Some(reason)=crate::backend::native_route_unavailable(provider){return Err(reason);}
        // Headless dsh reports its native session only after the task's first
        // input, so there is nothing to warm or bind before then. A prepare
        // actor would take a budget slot and hold a process with no work, even
        // when an executable happens to be installed.
        if provider.eq_ignore_ascii_case("dsh"){return Err("starts on explicit input; no prewarm actor".into());}
        self.expire_idle_actors(Instant::now());
        let (executable,profile)=crate::backend::provider_identity(provider);
        if !Path::new(&executable).is_file(){return Err("executable_missing; auth unknown".into());}
        if self.warm.get(provider).is_some_and(|w|w.cwd==cwd&&w.executable==executable&&w.profile==profile){return Ok(());}
        self.warm.remove(provider);
        let used=self.warm.len()+self.live.values().filter(|l|l.backend.is_some()).count();
        if used>=MAX_ORDINARY_ACTORS{return Err("actor budget is reserved; no model or session created".into());}
        let (tx,events)=crate::backend::event_channel();
        let backend=(self.backend_factory)(self.home.clone(),tx);
        if !backend.send(NativeCommand::Prepare{provider:provider.into(),cwd:normalize_windows_path(Path::new(cwd)).to_string_lossy().into_owned()}) {
            return Err("preparation command not admitted".into());
        }
        self.warm.insert(provider.into(),PreparedActor{backend,events,cwd:cwd.into(),executable,profile,created:Instant::now(),phase:"spawning".into(),native_epoch:0,catalog:CatalogView::default(),capabilities:serde_json::Value::Null});
        Ok(())
    }

    pub(super) fn poll_warm(&mut self)->bool {
        let mut changed=false;let mut failed=Vec::new();
        for (provider,warm) in &mut self.warm {
            for _ in 0..64 {
                let Ok(event)=warm.events.try_recv() else {break;};changed=true;
                match event {
                    NativeEvent::Prepared{stage,..}=>warm.phase=stage,
                    NativeEvent::ConnectionEpoch(epoch)=>warm.native_epoch=epoch,
                    NativeEvent::Capabilities{capabilities,..}=>warm.capabilities=capabilities,
                    NativeEvent::Catalog{models,efforts,provider,..}=>{warm.catalog.models=models;warm.catalog.efforts=efforts;warm.catalog.provider_reported=provider;}
                    NativeEvent::Binding{executable,profile}=>{warm.executable=executable;warm.profile=profile;}
                    NativeEvent::Error(_)|NativeEvent::Disconnected(_)=>{failed.push(provider.clone());break;}
                    _=>{},
                }
            }
            // This lane has no model attempt and never retains native text.
            let _=warm.backend.poll_diagnostics();
        }
        for provider in failed {
            self.warm.remove(&provider);
            self.notice(format!("{provider} preparation failed; session/auth readiness unconfirmed; no model turn created"));
        }
        changed
    }
}
