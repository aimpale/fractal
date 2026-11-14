//! Host-side facts for an addressed return. Route admission itself lives in
//! `fractal_control::route`. This module only classifies restart and tool
//! chronology, which the host store and the turn recorder consume.

use crate::backend::ToolEvidence;
use crate::handoff::ToolRecord;
use crate::model::{WorkRecord, MODE_ADDRESSED_RETURN_V1};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestartDisposition {
    /// Result is durable and the return was not sent. Keep the same primary.
    KeepPending,
    /// The attempt or the return may already have been sent. Do not retry.
    UnknownNoRetry,
}

pub fn restart_disposition(work: &WorkRecord) -> RestartDisposition {
    if work.terminal_at_ms.is_some() || work.revoke_adopted_at_ms.is_some() {
        return RestartDisposition::UnknownNoRetry;
    }
    if work.mode == MODE_ADDRESSED_RETURN_V1
        && work.delivery_state == "pending"
        && !work.result_id.is_empty()
        && !work.return_attempt.is_empty()
    {
        // A return attempt id was stored only after the possibly-sent marker.
        return RestartDisposition::UnknownNoRetry;
    }
    if work.mode == MODE_ADDRESSED_RETURN_V1
        && work.delivery_state == "pending"
        && !work.result_id.is_empty()
        && work.return_attempt.is_empty()
    {
        return RestartDisposition::KeepPending;
    }
    RestartDisposition::UnknownNoRetry
}

/// 0 running, 1 failure, 2 remedy, 3 verification. A later phase is appended
/// so a failure is not replaced by the remedy or the verification.
pub fn tool_phase(record: &ToolRecord) -> u8 {
    let status = record.status.as_str();
    if status == "remedy" {
        return 2;
    }
    if record.evidence.as_ref().is_some_and(|e| !e.success) || matches!(status, "failed" | "error") {
        return 1;
    }
    if record.evidence.as_ref().is_some_and(|e| e.success)
        || matches!(status, "completed" | "done" | "verified" | "verification")
    {
        return 3;
    }
    0
}

pub fn remember_tool(tools: &mut Vec<ToolRecord>, record: ToolRecord) {
    let phase = tool_phase(&record);
    if let Some(pos) = tools.iter().rposition(|t| t.call_id == record.call_id) {
        let previous = tool_phase(&tools[pos]);
        if phase > previous && previous >= 1 {
            tools.push(record);
        } else if phase >= previous {
            tools[pos] = record;
        }
        return;
    }
    tools.push(record);
}

pub fn evidence(command: &str, success: bool, exit_code: Option<i32>, output: &str) -> ToolEvidence {
    ToolEvidence {
        command: command.into(),
        success,
        exit_code,
        output: output.into(),
        source: "test".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Session, WorkRecord};

    #[test]
    fn mode_constant_matches_the_control_contract() {
        assert_eq!(MODE_ADDRESSED_RETURN_V1, fractal_control::route::MODE_ADDRESSED);
    }

    #[test]
    fn a_new_session_does_not_start_trusted() {
        let session = Session::new("codex", "new");
        assert!(!session.session_trust);
        assert_eq!(session.mode, crate::model::MODE_CHAT);
    }

    #[test]
    fn pending_addressed_result_is_kept_and_a_sent_return_is_not_retried() {
        let mut pending = WorkRecord {
            mode: MODE_ADDRESSED_RETURN_V1.into(),
            delivery_state: "pending".into(),
            result_id: "res-1".into(),
            ..WorkRecord::default()
        };
        assert_eq!(restart_disposition(&pending), RestartDisposition::KeepPending);
        pending.return_attempt = "return-ntf-1".into();
        assert_eq!(restart_disposition(&pending), RestartDisposition::UnknownNoRetry);
        pending.return_attempt.clear();
        pending.delivery_state = "sending".into();
        assert_eq!(restart_disposition(&pending), RestartDisposition::UnknownNoRetry);
    }

    #[test]
    fn tool_chronology_keeps_failure_then_remedy_then_verification() {
        let mut tools = Vec::new();
        remember_tool(&mut tools, ToolRecord {
            call_id: "c1".into(), name: "cmd".into(), status: "failed".into(), detail: "rc 7".into(),
            evidence: Some(evidence("cmd", false, Some(7), "fail")),
        });
        remember_tool(&mut tools, ToolRecord {
            call_id: "c1".into(), name: "cmd".into(), status: "running".into(), detail: "late".into(),
            evidence: None,
        });
        remember_tool(&mut tools, ToolRecord {
            call_id: "c1".into(), name: "cmd".into(), status: "remedy".into(), detail: "fix".into(),
            evidence: None,
        });
        remember_tool(&mut tools, ToolRecord {
            call_id: "c1".into(), name: "cmd".into(), status: "verification".into(), detail: "ok".into(),
            evidence: Some(evidence("cmd", true, Some(0), "ok")),
        });
        assert_eq!(tools.len(), 3);
        assert_eq!(tools[0].status, "failed");
        assert_eq!(tools[1].status, "remedy");
        assert_eq!(tools[2].status, "verification");
        assert!(tools[0].evidence.as_ref().is_some_and(|e| !e.success));
        assert!(tools[2].evidence.as_ref().is_some_and(|e| e.success));
    }
}
