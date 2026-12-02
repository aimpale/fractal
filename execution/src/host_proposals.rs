use super::*;
use crate::model::DelegationProposal;
use crate::proposal::ProposalCall;

impl Host {
    fn proposal_grant(&self, session_id: &str) -> Option<(String, u64, String)> {
        self.state.works.iter()
            .filter(|work| work.session_id == session_id && work.mode == MODE_ADDRESSED_RETURN_V1)
            .max_by_key(|work| work.created_at_ms)
            .map(|work| (work.work_id.clone(), work.revision, work.grant_id.clone()))
    }

    fn save_proposal(&mut self, session_id: &str, proposal: DelegationProposal) -> Result<(), String> {
        let session = self.state.session_mut(session_id).ok_or("session missing")?;
        let previous = session.delegation_proposal.replace(proposal);
        if let Err(error) = self.save_state() {
            self.state.session_mut(session_id).unwrap().delegation_proposal = previous;
            return Err(error);
        }
        self.dirty = true;
        Ok(())
    }

    pub(super) fn record_proposal(&mut self, session_id: &str, call: &ProposalCall) -> Result<(), String> {
        let session = self.state.session(session_id).ok_or("session missing")?;
        let project = self.state.project_of_session(session_id)
            .ok_or("Поручение dsh требует вкладки зарегистрированного проекта.")?;
        let sent = session.last_sent.as_ref().ok_or("no current native attempt")?;
        let owns_call = self.live.get(session_id).is_some_and(|live| {
            live.connected && live.binding_provider == "codex" && live.binding_native == call.thread_id
                && live.turn.attempt_id.as_deref() == Some(&call.attempt_id)
        });
        if !owns_call || session.provider != "codex" || session.is_work()
            || session.native_session_id.as_deref() != Some(&call.thread_id)
            || sent.attempt_id != call.attempt_id || sent.native_thread_id != call.thread_id
            || sent.native_turn_id != call.turn_id
        {
            return Err("Предложение не соответствует текущему ходу Codex.".into());
        }

        let canonical = std::fs::canonicalize(&project.path).map_err(|error| error.to_string())?;
        let root = normalize_windows_path(&canonical).display().to_string();
        let fingerprint = sha256(&serde_json::json!([
            session_id, session.context_generation, call.thread_id, call.turn_id, call.call_id,
            call.goal, call.criteria
        ]).to_string());
        let prior_grant = self.proposal_grant(session_id);
        if let Some(old) = &session.delegation_proposal {
            if old.id == fingerprint { return Ok(()); }
            let still_current = old.context_generation == session.context_generation
                && old.config_revision == session.config_revision
                && old.project_id == project.id && old.prior_grant == prior_grant
                && session.native_session_id.as_deref() == Some(&old.native_thread_id);
            if matches!(old.status.as_str(), "issuing" | "unknown")
                || (old.status == "pending" && still_current) || old.native_turn_id == call.turn_id
            {
                return Err("В этой вкладке уже есть незавершённое предложение либо этот ход уже предложил работу.".into());
            }
        }

        let proposal = DelegationProposal {
            id: fingerprint,
            status: "pending".into(),
            goal: call.goal.clone(),
            criteria: call.criteria.clone(),
            project_id: project.id.clone(),
            project_root: root,
            native_thread_id: call.thread_id.clone(),
            native_turn_id: call.turn_id.clone(),
            call_id: call.call_id.clone(),
            attempt_id: call.attempt_id.clone(),
            context_generation: session.context_generation,
            config_revision: session.config_revision,
            prior_grant,
            work_id: None,
            grant_id: None,
        };
        self.save_proposal(session_id, proposal)
    }

    pub(super) fn decide_proposal(&mut self, command: &CommandEnvelope) -> CommandReceipt {
        let valid_payload = command.payload.as_object().is_some_and(|fields| {
            fields.len() == 2 && fields.contains_key("proposal_id") && fields.contains_key("decision")
        });
        if !valid_payload {
            return self.reject(command, "invalid_argument", "a proposal decision contains only proposal_id and decision");
        }
        let Some(id) = session_id_from(command) else {
            return self.reject(command, "invalid_argument", "session_id missing");
        };
        let Some(session) = self.state.session(&id).cloned() else {
            return self.reject(command, "not_found", "session missing");
        };
        let Some(mut proposal) = session.delegation_proposal.clone() else {
            return self.reject(command, "not_found", "proposal missing");
        };
        if command.payload["proposal_id"].as_str() != Some(&proposal.id) {
            return self.reject(command, "stale_proposal", "предложение относится к другому адресу");
        }
        let issue = match command.payload["decision"].as_str() {
            Some("issue") => true,
            Some("decline") => false,
            _ => return self.reject(command, "invalid_argument", "decision must be issue or decline"),
        };
        if !self.current_client_valid_for(&id)
            || self.live.get(&id).is_some_and(|live| live.input_lease != "gui" || live.e1_fence.is_closing())
        {
            return self.reject(command, "lease_held", "input ownership changed");
        }

        // If the host stopped after Control wrote its grant, recover the original
        // work ID from its request. A second command ID cannot create a new worker.
        let request_id = format!("proposal-{}", proposal.id);
        if issue && matches!(proposal.status.as_str(), "issued" | "issuing" | "unknown") {
            if let Some(work) = self.state.works.iter().find(|work| work.request_id == request_id && work.session_id == id) {
                if work.revoke_requested_at_ms.is_some() || work.revoke_adopted_at_ms.is_some()
                    || work.native_thread_id != proposal.native_thread_id || work.project_id != proposal.project_id
                    || proposal.work_id.as_ref().is_some_and(|old| old != &work.work_id)
                    || proposal.grant_id.as_ref().is_some_and(|old| old != &work.grant_id)
                {
                    return self.reject(command, "stale_grant", "полномочие исходного поручения изменилось");
                }
                let mut receipt = CommandReceipt::accepted(&command.request_id, &command.op, self.seq, "поручение уже выдано");
                receipt.result = serde_json::json!({"work_id":work.work_id, "grant_id":work.grant_id, "status":"issued"});
                if proposal.status != "issued" {
                    proposal.status = "issued".into();
                    proposal.work_id = Some(work.work_id.clone());
                    proposal.grant_id = Some(work.grant_id.clone());
                    if let Err(error) = self.save_proposal(&id, proposal) {
                        return self.reject(command, "storage_failed", error);
                    }
                }
                return receipt;
            }
        }
        if proposal.status != "pending" {
            return self.reject(command, "proposal_closed", "решение уже принято или выдача ожидает проверки");
        }
        if !issue {
            proposal.status = "declined".into();
            if let Err(error) = self.save_proposal(&id, proposal) {
                return self.reject(command, "storage_failed", error);
            }
            return CommandReceipt::accepted(&command.request_id, &command.op, self.seq.saturating_add(1), "предложение отклонено");
        }

        let current_root = self.state.project_of_session(&id)
            .filter(|project| project.id == proposal.project_id)
            .and_then(|project| std::fs::canonicalize(&project.path).ok())
            .map(|path| normalize_windows_path(&path).display().to_string());
        if session.provider != "codex" || session.is_work()
            || session.context_generation != proposal.context_generation
            || session.config_revision != proposal.config_revision
            || session.native_session_id.as_deref() != Some(&proposal.native_thread_id)
            || current_root.as_deref() != Some(&proposal.project_root)
            || self.proposal_grant(&id) != proposal.prior_grant
        {
            proposal.status = "stale".into();
            if let Err(error) = self.save_proposal(&id, proposal) {
                return self.reject(command, "storage_failed", error);
            }
            return self.reject(command, "stale_proposal", "изменились исходная беседа, проект, конфигурация или разрешение");
        }
        if session.in_flight.is_some() || self.live.get(&id).is_some_and(|live| live.busy()) {
            return self.reject(command, "primary_busy", "дождитесь завершения текущего хода");
        }
        if let Err(error) = self.bind_gui_owner(&id) {
            return self.reject(command, "lease_held", error);
        }

        proposal.status = "issuing".into();
        if let Err(error) = self.save_proposal(&id, proposal.clone()) {
            return self.reject(command, "storage_failed", error);
        }
        let mut start = command.clone();
        start.op = OP_WORK_START.into();
        start.request_id = request_id;
        start.payload = serde_json::json!({
            "from_session": id, "project_id": proposal.project_id, "mode": MODE_ADDRESSED_RETURN_V1,
            "executor": "dsh", "goal": proposal.goal, "criteria": proposal.criteria, "authorize": !session.session_trust
        });
        let mut receipt = self.command_work_start(&start);
        if receipt.outcome == "accepted" {
            proposal.status = "issued".into();
            proposal.work_id = receipt.result["work_id"].as_str().map(str::to_owned);
            proposal.grant_id = receipt.result["grant_id"].as_str().map(str::to_owned);
        } else {
            let uncertain = matches!(receipt.code.as_str(),
                "control_timeout" | "storage_failed" | "control_unavailable" | "stale_admission");
            proposal.status = if uncertain { "unknown" } else { "pending" }.into();
        }
        if let Err(error) = self.save_proposal(&id, proposal) {
            return self.reject(command, "storage_failed", error);
        }
        receipt.request_id = command.request_id.clone();
        receipt.op = command.op.clone();
        receipt
    }
}
