use super::*;

/// Input belongs to the session that acquired this bridge, even after tab changes.
pub(super) struct EmergencyTerminal {
    pub(super) session: String,
    pub(super) binding: TerminalBinding,
    pub(super) epoch: u64,
    pub(super) phase: EmergencyPhase,
    pub(super) lease_token: String,
    pub(super) requested_at: Instant,
}

pub(super) enum EmergencyPhase {
    Opening { request: String, cwd: String, history: bool },
    External(std::process::Child),
    ReturnNeeded,
    Returning(String),
    Checking(String),
}

impl Ui {
    pub(super) fn emergency_status(&self) -> Option<&'static str> {
        let route = self.emergency.as_ref()?;
        if self.state.active_session.as_deref() != Some(&route.session) { return None; }
        Some(match route.phase {
            EmergencyPhase::Opening { .. } => "Ожидаю разрешения host на передачу ввода аварийному CLI.",
            EmergencyPhase::External(_) => "Ввод этой вкладки у аварийного Codex. Для возврата завершите CLI в его окне.",
            EmergencyPhase::Returning(_) => "Ожидаю подтверждения host о возврате ввода исходной вкладке.",
            EmergencyPhase::ReturnNeeded => "Возврат ввода не подтверждён. Нажмите «Вернуть управление» для повторной проверки.",
            EmergencyPhase::Checking(_) => "Проверяю право ввода GUI в исходной вкладке.",
        })
    }

    pub(super) fn open_emergency(&mut self) {
        let Some(session) = self.active_id() else {
            self.status = "Сначала откройте сессию".into();
            return;
        };
        if self.emergency.is_some() || self.pending_emergency.is_some() {
            self.status = "Аварийный терминал уже открыт или ожидает подтверждения".into();
            return;
        }
        if self.terminal().is_some() || self.pending_terminal_open.is_some()
            || self.pending_terminal_remote.is_some() || self.pending_terminal_return.is_some()
        {
            self.status = "Сначала завершите переход hosted terminal".into();
            return;
        }
        match self.command(OP_SESSION_INSPECT, serde_json::json!({"session_id": session}), serde_json::json!({})) {
            Ok(id) => {
                self.pending_emergency = Some((id, Instant::now()));
                self.status = "Аварийный терминал: проверяю исходную вкладку".into();
            }
            Err(error) => self.status = format!("Аварийный терминал недоступен: {}", short_chars(&error, 300)),
        }
    }

    pub(super) fn emergency_inspected(&mut self, command: &CommandEnvelope, host: &desk::HostReply,
        view: Option<&fractal_execution::presentation::SessionView>) {
        if let Some(route) = &mut self.emergency {
            if matches!(&route.phase, EmergencyPhase::Checking(id) if *id == command.request_id) {
                let restored = command.target.get("session_id").and_then(Value::as_str) == Some(&route.session)
                    && host.request_id == command.request_id && host.op == command.op && host.outcome == "accepted"
                    && command.expected_epoch == Some(self.client.host_epoch)
                    && view.is_some_and(|v| v.summary.id == route.session && v.terminal.available
                        && v.terminal.endpoint == route.binding.endpoint && v.terminal.lease == "gui");
                if restored {
                    self.emergency = None;
                    self.status = "Host подтвердил ввод GUI в исходной вкладке".into();
                } else {
                    route.phase = EmergencyPhase::ReturnNeeded;
                    self.status = "Исходный endpoint и право ввода GUI не подтверждены".into();
                }
                return;
            }
        }
        if self.pending_emergency.as_ref().map(|(id, _)| id) != Some(&command.request_id) { return; }
        self.pending_emergency = None;
        let session = command.target.get("session_id").and_then(Value::as_str);
        let Some(view) = view.filter(|v| session == Some(&v.summary.id)
            && self.active_id().as_deref() == session
            && command.expected_epoch == Some(self.client.host_epoch)
            && command.request_id == host.request_id && host.op == command.op) else {
            self.status = "Исходная вкладка или её маршрут не подтверждены".into();
            return;
        };
        let term = &view.terminal;
        if !term.available || term.endpoint.is_empty() || view.summary.provider != "codex" {
            self.status = format!("Аварийный терминал недоступен: {}", term.reason);
            return;
        }
        if term.history && term.thread_id.is_empty() {
            self.status = "У сессии с историей отсутствует подтверждённый native thread".into();
            return;
        }
        if term.lease != "gui" || term.hosted_alive {
            self.status = "Право ввода исходной вкладки уже у другого терминала".into();
            return;
        }
        if view.runtime.busy || self.state.session(&view.summary.id).is_some_and(|s| s.in_flight.is_some()) {
            self.status = "Аварийный терминал ждёт завершения текущего хода".into();
            return;
        }
        let binding = TerminalBinding { endpoint: term.endpoint.clone(), thread_id: term.thread_id.clone() };
        match self.command(OP_TERMINAL_LEASE, serde_json::json!({"session_id": view.summary.id}),
            terminal_lease_payload("terminal", &binding, "")) {
            Ok(request) => {
                self.emergency = Some(EmergencyTerminal {
                    session: view.summary.id.clone(), binding, epoch: self.client.host_epoch,
                    phase: EmergencyPhase::Opening { request, cwd: term.cwd.clone(), history: term.history },
                    lease_token: String::new(), requested_at: Instant::now(),
                });
                self.status = "Ожидаю разрешение на передачу ввода аварийному CLI".into();
            }
            Err(error) => self.status = format!("Передача ввода недоступна: {}", short_chars(&error, 300)),
        }
    }

    pub(super) fn emergency_lease_reply(&mut self, command: &CommandEnvelope, host: &desk::HostReply) -> bool {
        let Some(route) = self.emergency.as_ref() else { return false; };
        let (id, opening) = match &route.phase {
            EmergencyPhase::Opening { request, .. } => (request, true),
            EmergencyPhase::Returning(request) => (request, false),
            _ => return false,
        };
        if id != &command.request_id { return false; }
        let addressed = command.expected_epoch == Some(route.epoch) && self.client.host_epoch == route.epoch
            && host.request_id == *id && host.op == command.op
            && command.target.get("session_id").and_then(Value::as_str) == Some(&route.session)
            && host.result.get("session_id").and_then(Value::as_str) == Some(&route.session)
            && host.result.get("host_epoch").and_then(Value::as_u64) == Some(route.epoch);
        let grant = host.result.get("lease_token").and_then(Value::as_str).filter(|v| !v.is_empty());
        let matched = addressed && grant.is_some() && if opening {
            terminal_lease_matches(host, "terminal", &route.binding)
        } else {
            terminal_gui_receipt_matches(host, &route.binding)
        };
        if !matched {
            if opening && host.outcome == "rejected" && command.target.get("session_id").and_then(Value::as_str) == Some(&route.session)
                && command.expected_epoch == Some(route.epoch) && self.client.host_epoch == route.epoch && host.request_id == *id && host.op == command.op
            {
                self.emergency = None;
            } else if let Some(route) = self.emergency.as_mut() {
                route.phase = EmergencyPhase::ReturnNeeded;
            }
            self.status = format!("Передача ввода не подтверждена: {}", short_chars(&host.message, 240));
            return true;
        }
        if !opening {
            self.emergency = None;
            self.status = "Host подтвердил возврат ввода исходной вкладке".into();
            return true;
        }
        let route = self.emergency.as_mut().expect("matched emergency route");
        route.lease_token = grant.unwrap().to_owned();
        let phase = std::mem::replace(&mut route.phase, EmergencyPhase::ReturnNeeded);
        let EmergencyPhase::Opening { cwd, history, .. } = phase else { unreachable!() };
        if self.state.active_session.as_deref() != Some(&route.session) {
            self.reclaim_emergency();
            return true;
        }
        let thread = history.then_some(route.binding.thread_id.as_str());
        let profile = std::env::var("FRACTAL_CODEX_HOME").ok();
        match terminal::spawn_codex_console(&route.binding.endpoint, thread, &cwd, profile.as_deref()) {
            Ok(child) => {
                route.phase = EmergencyPhase::External(child);
                self.status = "Аварийный терминал открыт во внешнем окне".into();
            }
            Err(error) => {
                self.reclaim_emergency();
                self.status = format!("Аварийный терминал не запущен: {}. {}", short_chars(&error, 240), self.status);
            }
        }
        true
    }

    pub(super) fn poll_emergency(&mut self) {
        if self.pending_emergency.as_ref().is_some_and(|(_, at)| at.elapsed() >= TERMINAL_OPEN_READY_TIMEOUT) {
            self.pending_emergency = None;
            self.status = "Host не подтвердил доступность аварийного терминала".into();
        }
        if let Some(route) = &mut self.emergency {
            if matches!(route.phase, EmergencyPhase::Opening { .. } | EmergencyPhase::Returning(_) | EmergencyPhase::Checking(_))
                && route.requested_at.elapsed() >= TERMINAL_OPEN_READY_TIMEOUT {
                route.phase = EmergencyPhase::ReturnNeeded;
                self.status = "Host не подтвердил передачу ввода. Доступна проверка исходной вкладки.".into();
            }
        }
        if let Some(EmergencyTerminal { phase: EmergencyPhase::External(child), .. }) = &mut self.emergency {
            match child.try_wait() {
                Ok(Some(_)) => self.reclaim_emergency(),
                Ok(None) => {}
                Err(error) => self.status = format!("Завершение аварийного CLI не подтверждено: {error}"),
            }
        }
    }

    pub(super) fn reclaim_emergency(&mut self) {
        let Some(route) = self.emergency.as_mut() else { return; };
        match &mut route.phase {
            EmergencyPhase::External(child) => match child.try_wait() {
                Ok(None) => {
                    self.status = "Аварийный CLI ещё работает. Выйдите в его окне через /exit или Ctrl+C.".into();
                    return;
                }
                Err(error) => { self.status = format!("Завершение аварийного CLI не подтверждено: {error}"); return; }
                Ok(Some(_)) => route.phase = EmergencyPhase::ReturnNeeded,
            },
            EmergencyPhase::ReturnNeeded => {}
            _ => return,
        }
        route.requested_at = Instant::now();
        let session = route.session.clone();
        if route.epoch != self.client.host_epoch || route.lease_token.is_empty() {
            // A lost grant or a restarted host cannot authorize a lease write.
            match self.command(OP_SESSION_INSPECT, serde_json::json!({"session_id": session}), serde_json::json!({})) {
                Ok(id) => {
                    self.emergency.as_mut().expect("original emergency route").phase = EmergencyPhase::Checking(id);
                    self.status = "Проверяю право ввода исходной вкладки".into();
                }
                Err(error) => self.status = format!("Маршрут возврата недоступен: {}", short_chars(&error, 300)),
            }
            return;
        }
        // The user may have changed native threads inside the external client.
        // Match the stable endpoint and exact host-issued token at handback.
        let payload = serde_json::json!({"owner":"gui","endpoint":route.binding.endpoint,"lease_token":route.lease_token});
        match self.command(OP_TERMINAL_LEASE, serde_json::json!({"session_id": session}), payload) {
            Ok(id) => {
                self.emergency.as_mut().expect("original emergency route").phase = EmergencyPhase::Returning(id);
                self.status = "Ожидаю подтверждения возврата ввода исходной вкладке".into();
            }
            Err(error) => self.status = format!("Возврат ввода не подтверждён: {}", short_chars(&error, 300)),
        }
    }
}
