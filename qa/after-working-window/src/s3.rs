//! S3 routing and the receipt/application split.
//!
//! A dependent recipient is selected by the issued assignment id. Title,
//! directory, focus and the producer parent are not addresses. Late ACK,
//! observation and an unknown receipt are not application.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Party {
    pub work_id: String,
    pub assignment_id: String,
    pub attempt_id: String,
    pub recipient_id: String,
    pub parent_recipient_id: String,
    pub directory: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabFace {
    pub assignment_id: String,
    pub turn_open: bool,
    pub permission_pending: bool,
    pub draft: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResultRef {
    pub id: String,
    pub origin_assignment_id: String,
    pub revision: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
    pub result_id: String,
    pub recipient_assignment_id: String,
    pub revision: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Leg {
    Dependent { assignment_id: String, recipient_id: String },
    ParentReturn { recipient_id: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RouteError {
    MissingDependency,
    Ambiguous,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fact {
    NotStarted,
    Pending,
    Unknown,
    ReadReceived,
    Observed,
    Applied,
    Held,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WriterLimit<'a> {
    Owned { holder: &'a str },
    ExternalUncontrolled { path: &'a str },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectClaim {
    pub work_revoked: bool,
    pub basis_revision: u64,
    pub effect_revision: u64,
    pub continuation_finished: bool,
    pub late_ack: bool,
}

pub fn route_dependent(dependency_recipient_assignment: &str, candidates: &[Party]) -> Result<Party, RouteError> {
    let mut found = candidates.iter().filter(|party| party.assignment_id == dependency_recipient_assignment);
    let Some(first) = found.next() else { return Err(RouteError::MissingDependency); };
    if found.next().is_some() { return Err(RouteError::Ambiguous); }
    Ok(first.clone())
}

pub fn parent_return(producer: &Party) -> Leg {
    Leg::ParentReturn { recipient_id: producer.parent_recipient_id.clone() }
}

pub fn dependent_leg(recipient: &Party) -> Leg {
    Leg::Dependent { assignment_id: recipient.assignment_id.clone(), recipient_id: recipient.recipient_id.clone() }
}

/// Inbox delivery touches only the named assignment. Other tabs keep their
/// turn, permission and draft.
pub fn deliver(tabs: &[TabFace], target_assignment: &str, result: &ResultRef) -> (Vec<TabFace>, Vec<Receipt>) {
    let tabs = tabs.to_vec();
    let mut receipts = Vec::new();
    if tabs.iter().any(|tab| tab.assignment_id == target_assignment) {
        receipts.push(Receipt {
            result_id: result.id.clone(),
            recipient_assignment_id: target_assignment.to_string(),
            revision: result.revision,
            sha256: result.sha256.clone(),
        });
    }
    (tabs, receipts)
}

pub fn is_application(fact: Fact) -> bool {
    matches!(fact, Fact::Applied)
}

pub fn first_send_allowed(fact: Fact) -> bool {
    matches!(fact, Fact::NotStarted | Fact::Pending)
}

pub fn automatic_retry_allowed(_fact: Fact) -> bool {
    false
}

pub fn effect_applied(claim: &EffectClaim) -> bool {
    if claim.work_revoked || claim.late_ack || claim.basis_revision != claim.effect_revision {
        return false;
    }
    claim.continuation_finished
}

pub fn write_conflict(first_writes: bool, second_writes: bool, same_resource: bool) -> bool {
    first_writes && second_writes && same_resource
}

pub fn access_conflict(first: Access, second: Access, same_resource: bool) -> bool {
    write_conflict(first == Access::Write, second == Access::Write, same_resource)
}

pub fn classify_writer<'a>(known_holder: Option<&'a str>, path: &'a str) -> WriterLimit<'a> {
    match known_holder {
        Some(holder) if !holder.is_empty() => WriterLimit::Owned { holder },
        _ => WriterLimit::ExternalUncontrolled { path },
    }
}

pub fn other_work_continues(revoked_work: &str, other_work: &str, other_open: bool) -> bool {
    revoked_work != other_work && other_open
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredCorrection {
    pub recipient_id: String,
    pub revision: u64,
    pub task: String,
    pub applied: bool,
}

pub fn applicable(stored: &StoredCorrection, recipient_id: &str, revision: u64, task: &str) -> bool {
    stored.applied && stored.recipient_id == recipient_id && stored.revision == revision && stored.task == task
}

#[cfg(test)]
mod tests {
    use super::*;

    fn party(assignment: &str, recipient: &str, parent: &str, title: &str) -> Party {
        Party {
            work_id: "work-tab1".into(),
            assignment_id: assignment.into(),
            attempt_id: format!("attempt-{assignment}"),
            recipient_id: recipient.into(),
            parent_recipient_id: parent.into(),
            directory: "C:/synthetic/same-project".into(),
            title: title.into(),
        }
    }

    fn topology() -> (Party, Vec<Party>, TabFace, TabFace) {
        let producer = party("asg-x", "actor-x", "actor-tab1", "проверить результат");
        let y = Party { work_id: "work-tab1-y".into(), ..party("asg-y", "actor-y", "actor-tab1", "проверить результат") };
        let tab2 = Party { work_id: "work-tab2".into(), ..party("asg-tab2", "actor-tab2", "actor-tab2-parent", "проверить результат") };
        let focus = TabFace { assignment_id: "asg-tab2".into(), turn_open: true, permission_pending: true, draft: "черновик вкладки 2".into() };
        let y_tab = TabFace { assignment_id: "asg-y".into(), turn_open: false, permission_pending: false, draft: String::new() };
        (producer, vec![tab2, y], focus, y_tab)
    }

    #[test]
    fn equal_names_and_focus_do_not_select_the_dependent_recipient() {
        let (producer, candidates, focus, y_tab) = topology();
        let routed = route_dependent("asg-y", &candidates).unwrap();
        assert_eq!(routed.assignment_id, "asg-y");
        assert_eq!(routed.recipient_id, "actor-y");
        assert_ne!(routed.assignment_id, focus.assignment_id);
        assert_eq!(candidates.iter().filter(|party| party.title == "проверить результат" && party.directory == producer.directory).count(), 2);
        assert_ne!(parent_return(&producer), dependent_leg(&routed));
        let result = ResultRef { id: "res-1".into(), origin_assignment_id: producer.assignment_id, revision: 1, sha256: "abc".into() };
        let before = vec![focus.clone(), y_tab];
        let (after, receipts) = deliver(&before, "asg-y", &result);
        assert_eq!(after[0], before[0]);
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].recipient_assignment_id, "asg-y");
        assert!(deliver(&before, "asg-tab2", &result).1.iter().all(|receipt| receipt.recipient_assignment_id != "asg-y"));
    }

    #[test]
    fn missing_dependency_is_not_replaced_by_the_parent_or_the_focused_tab() {
        let (producer, candidates, _, _) = topology();
        assert_eq!(route_dependent("asg-missing", &candidates), Err(RouteError::MissingDependency));
        assert_eq!(parent_return(&producer), Leg::ParentReturn { recipient_id: "actor-tab1".into() });
    }

    #[test]
    fn late_ack_observation_and_unknown_are_not_application() {
        assert_ne!(Fact::NotStarted, Fact::Unknown);
        assert!(first_send_allowed(Fact::NotStarted));
        assert!(first_send_allowed(Fact::Pending));
        assert!(!first_send_allowed(Fact::Unknown));
        assert!(!automatic_retry_allowed(Fact::Unknown));
        assert!(!automatic_retry_allowed(Fact::Pending));
        assert!(!is_application(Fact::Observed));
        assert!(!is_application(Fact::ReadReceived));
        assert!(is_application(Fact::Applied));
        assert!(!effect_applied(&EffectClaim { work_revoked: true, basis_revision: 1, effect_revision: 1, continuation_finished: true, late_ack: true }));
        assert!(!effect_applied(&EffectClaim { work_revoked: false, basis_revision: 1, effect_revision: 1, continuation_finished: false, late_ack: false }));
        assert!(!effect_applied(&EffectClaim { work_revoked: false, basis_revision: 2, effect_revision: 1, continuation_finished: true, late_ack: false }));
        assert!(effect_applied(&EffectClaim { work_revoked: false, basis_revision: 1, effect_revision: 1, continuation_finished: true, late_ack: false }));
    }

    #[test]
    fn one_directory_does_not_conflict_and_a_second_work_continues() {
        assert!(!access_conflict(Access::Read, Access::Read, true));
        assert!(!write_conflict(true, true, false));
        assert!(write_conflict(true, true, true));
        assert!(other_work_continues("work-c", "work-d", true));
        assert!(!other_work_continues("work-c", "work-c", true));
        assert_eq!(classify_writer(None, "C:/synthetic/outside.txt"), WriterLimit::ExternalUncontrolled { path: "C:/synthetic/outside.txt" });
        assert_eq!(classify_writer(Some("owner-a"), "C:/synthetic/file.txt"), WriterLimit::Owned { holder: "owner-a" });
    }

    #[test]
    fn same_recipient_keeps_r1_and_a_fresh_r2_does_not_apply_the_old_task() {
        let stored = StoredCorrection { recipient_id: "C".into(), revision: 1, task: "r1 scope".into(), applied: true };
        assert!(applicable(&stored, "C", 1, "r1 scope"));
        assert!(!applicable(&stored, "C", 2, "r1 scope"));
        assert!(!applicable(&stored, "C", 2, "narrowed"));
        assert!(!applicable(&stored, "D", 1, "r1 scope"));
        let fresh = StoredCorrection { recipient_id: "C".into(), revision: 2, task: "narrowed".into(), applied: false };
        assert!(!applicable(&fresh, "C", 2, "narrowed"));
        assert!(applicable(&stored, "C", 1, "r1 scope"));
    }
}
