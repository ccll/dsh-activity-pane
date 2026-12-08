//! Label planning for `crafty report`: the current-label guards, stage transitions, hold rules
//! and removals of `agent_report.py::label_plan`.

use std::collections::BTreeSet;

use crate::protocol::{Status, HOLD_TYPES, STAGES};
use crate::report::json;
use crate::report::validate::ValidatedResult;
use crate::report::ReportError;

pub(crate) type Result<T> = std::result::Result<T, ReportError>;

fn is_known_hold(label: &str) -> bool {
    label
        .strip_prefix("hold:")
        .is_some_and(|hold| HOLD_TYPES.contains(&hold))
}

fn is_terminal(label: &str) -> bool {
    label == "stage:done" || label == "stage:merge-pending"
}

fn label_set(labels: &[String]) -> BTreeSet<String> {
    labels.iter().cloned().collect()
}

fn sorted_list(set: &BTreeSet<String>) -> Vec<String> {
    set.iter().cloned().collect()
}

fn claims_hold_or_blocked_removal(labels: &BTreeSet<String>) -> bool {
    labels
        .iter()
        .any(|label| is_known_hold(label) || label == "blocked" || label == "needs-owner")
}

fn has(label_set: &BTreeSet<String>, label: &str) -> bool {
    label_set.contains(label)
}

/// Plan the labels to add and remove. `current_labels` is `None` in dry-run when the caller did not
/// pass `--current-labels`; `Some(empty)` means "the object currently has no labels".
pub(crate) fn label_plan(
    result: &ValidatedResult,
    current_labels: Option<&BTreeSet<String>>,
    apply: bool,
) -> Result<(Vec<String>, Vec<String>)> {
    let mut add = label_set(&result.labels_add);
    let mut remove = label_set(&result.labels_remove);

    if current_labels.is_none()
        && (result.next_stage.is_some()
            || matches!(result.status, Status::NeedsOwner | Status::Blocked)
            || claims_hold_or_blocked_removal(&remove))
    {
        return Err(ReportError(
            "dry-run stage/hold changes require --current-labels (empty string = none)".to_string(),
        ));
    }

    if apply && result.next_stage.is_some() {
        if let Some(current) = current_labels {
            if has(current, "stage:done") || has(current, "stage:merge-pending") {
                return Err(ReportError(
                    "terminal stage cannot be changed by agent_report; use the checker/merge event"
                        .to_string(),
                ));
            }
        }
    }

    let current_holds: BTreeSet<String> = current_labels
        .map(|labels| {
            labels
                .iter()
                .filter(|label| label.starts_with("hold:"))
                .cloned()
                .collect()
        })
        .unwrap_or_default();

    if result.next_stage == Some(crate::protocol::Stage::Ready) && !current_holds.is_empty() {
        return Err(ReportError(
            "Plan gate cannot advance while a hold label is present".to_string(),
        ));
    }
    if result.role == crate::report::validate::Role::Reviewer
        && result.phase == Some(crate::report::validate::Phase::Plan)
        && result.status == Status::Pass
        && result.next_stage == Some(crate::protocol::Stage::Ready)
    {
        if let Some(current) = current_labels {
            if !has(current, "stage:planned") {
                return Err(ReportError(
                    "Plan gate pass->ready requires current stage:planned".to_string(),
                ));
            }
        }
    }
    if result.role == crate::report::validate::Role::Planner
        && result.status == Status::Pass
        && result.next_stage == Some(crate::protocol::Stage::Planned)
    {
        if let Some(current) = current_labels {
            if !(has(current, "stage:backlog") || has(current, "stage:planned")) {
                return Err(ReportError(
                    "planner can set planned only from backlog/planned; ready->planned is a reviewer/owner retreat"
                        .to_string(),
                ));
            }
        }
    }
    if result.role == crate::report::validate::Role::Reviewer
        && result.status == Status::Fail
        && result.next_stage == Some(crate::protocol::Stage::Planned)
    {
        if let Some(current) = current_labels {
            if !(has(current, "stage:planned") || has(current, "stage:ready")) {
                return Err(ReportError(
                    "plan-review fail can retreat only from planned/ready to planned".to_string(),
                ));
            }
        }
    }
    if result.next_stage == Some(crate::protocol::Stage::Verifying) {
        let Some(current) = current_labels else {
            return Err(ReportError(
                "pass->verifying requires --current-labels (or --apply); an omitted stage is not assumed"
                    .to_string(),
            ));
        };
        if !(has(current, "stage:building") || has(current, "stage:verifying")) {
            return Err(ReportError(
                "pass->verifying requires the object to already be in stage:building or stage:verifying; first building is an owner/dispatch action"
                    .to_string(),
            ));
        }
    }
    if result.status == Status::Fail && result.next_stage == Some(crate::protocol::Stage::Building)
    {
        let Some(current) = current_labels else {
            return Err(ReportError(
                "fail->building requires current labels; pass --current-labels (empty string for none) or use --apply"
                    .to_string(),
            ));
        };
        if !(has(current, "stage:verifying") || has(current, "stage:building")) {
            return Err(ReportError(
                "fail->building requires the object to already be in stage:building or stage:verifying; first building is an owner/dispatch action"
                    .to_string(),
            ));
        }
    }

    if let Some(next_stage) = result.next_stage {
        add.insert(next_stage.label());
        let target = next_stage.label();
        for stage in STAGES {
            let label = format!("stage:{stage}");
            if label != target && !is_terminal(&label) {
                remove.insert(label);
            }
        }
        if let Some(current) = current_labels {
            for label in current {
                if label.starts_with("stage:") && label != &target && !is_terminal(label) {
                    remove.insert(label.clone());
                }
            }
        }
    }

    if result.status == Status::Blocked {
        add.insert("blocked".to_string());
    }

    let hold_removals: BTreeSet<&String> =
        remove.iter().filter(|label| is_known_hold(label)).collect();
    if hold_removals
        .iter()
        .any(|label| label.as_str() == "hold:approval" || label.as_str() == "hold:decision")
    {
        return Err(ReportError(
            "only the owner clears hold:approval / hold:decision".to_string(),
        ));
    }
    if hold_removals
        .iter()
        .any(|label| label.as_str() == "hold:info")
    {
        if result.status == Status::NeedsOwner {
            return Err(ReportError(
                "agent cannot replace hold:info with hold:approval/decision; owner must clear it"
                    .to_string(),
            ));
        }
        let remaining: BTreeSet<&String> = current_holds
            .iter()
            .filter(|label| label.as_str() != "hold:info")
            .collect();
        if remaining.is_empty() {
            remove.insert("needs-owner".to_string());
        }
    }

    if let Some(current) = current_labels {
        if current.iter().any(|label| is_terminal(label))
            && (add.contains("blocked") || add.contains("needs-owner"))
        {
            return Err(ReportError(
                "cannot add blocked/needs-owner to a terminal object".to_string(),
            ));
        }
    }
    if result.status == Status::NeedsOwner {
        if let Some(current) = current_labels {
            if current.iter().any(|label| is_terminal(label)) {
                return Err(ReportError(
                    "cannot add a hold to a terminal object".to_string(),
                ));
            }
        }
        let action = result
            .owner_action
            .as_ref()
            .expect("needs_owner results always carry an owner_action");
        let desired = format!("hold:{}", action.action_type);
        if !current_holds.is_empty() {
            let mut expected = BTreeSet::new();
            expected.insert(desired.clone());
            if current_holds != expected {
                let existing = sorted_list(&current_holds);
                return Err(ReportError(format!(
                    "agent cannot replace {} with {desired}; owner must clear the existing hold",
                    json::py_list(&existing)
                )));
            }
        }
        add.insert(desired);
        add.insert("needs-owner".to_string());
    }

    let overlap: BTreeSet<String> = add.intersection(&remove).cloned().collect();
    if !overlap.is_empty() {
        return Err(ReportError(format!(
            "label plan adds and removes the same labels: {}",
            json::py_list(&sorted_list(&overlap))
        )));
    }

    Ok((sorted_list(&add), sorted_list(&remove)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::target::{Host, Kind, Target};
    use crate::report::validate::{parse_result_json, validate_result, Phase, Role};

    fn target(kind: Kind) -> Target {
        Target {
            host: Host::Github,
            repo: "owner/repo".to_string(),
            number: 12,
            kind,
            url: None,
        }
    }

    fn result(role: Role, phase: Option<Phase>, raw: &str, kind: Kind) -> ValidatedResult {
        let data = parse_result_json(raw).expect("valid JSON");
        validate_result(role, phase, &data, &target(kind)).expect("valid result")
    }

    fn labels(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|item| (*item).to_string()).collect()
    }

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

    fn plan(
        role: Role,
        phase: Option<Phase>,
        raw: &str,
        kind: Kind,
        current: Option<&BTreeSet<String>>,
        apply: bool,
    ) -> Result<(Vec<String>, Vec<String>)> {
        label_plan(&result(role, phase, raw, kind), current, apply)
    }

    fn error_of(
        role: Role,
        phase: Option<Phase>,
        raw: &str,
        kind: Kind,
        current: Option<&BTreeSet<String>>,
        apply: bool,
    ) -> String {
        plan(role, phase, raw, kind, current, apply)
            .expect_err("must be rejected")
            .0
    }

    #[test]
    fn planner_pass_moves_to_planned() {
        let current = labels(&["stage:backlog"]);
        let (add, remove) = plan(
            Role::Planner,
            None,
            r#"{"status":"pass","summary":"s","next_stage":"planned","evidence":["x"]}"#,
            Kind::Issue,
            Some(&current),
            false,
        )
        .expect("plan");
        assert_eq!(add, vec!["stage:planned"]);
        assert_eq!(
            remove,
            vec![
                "stage:backlog",
                "stage:building",
                "stage:ready",
                "stage:verifying"
            ]
        );
    }

    #[test]
    fn reviewer_plan_pass_requires_planned_stage() {
        let raw =
            r#"{"status":"pass","summary":"s","next_stage":"ready","plan_sha":"a122b3646223"}"#;
        let current = labels(&["stage:planned"]);
        let (add, remove) = plan(
            Role::Reviewer,
            Some(Phase::Plan),
            raw,
            Kind::Issue,
            Some(&current),
            false,
        )
        .expect("plan");
        assert_eq!(add, vec!["stage:ready"]);
        assert_eq!(
            remove,
            vec![
                "stage:backlog",
                "stage:building",
                "stage:planned",
                "stage:verifying"
            ]
        );
        let backlog = labels(&["stage:backlog"]);
        assert_eq!(
            error_of(
                Role::Reviewer,
                Some(Phase::Plan),
                raw,
                Kind::Issue,
                Some(&backlog),
                false
            ),
            "Plan gate pass->ready requires current stage:planned"
        );
        let hold = labels(&["stage:planned", "hold:info"]);
        assert_eq!(
            error_of(
                Role::Reviewer,
                Some(Phase::Plan),
                raw,
                Kind::Issue,
                Some(&hold),
                false
            ),
            "Plan gate cannot advance while a hold label is present"
        );
    }

    #[test]
    fn stage_changes_need_current_labels_in_dry_run() {
        assert_eq!(
            error_of(
                Role::Verifier,
                None,
                &format!(
                    r#"{{"status":"pass","summary":"s","next_stage":"verifying","head_sha":"{HEAD}"}}"#
                ),
                Kind::Pr,
                None,
                false
            ),
            "dry-run stage/hold changes require --current-labels (empty string = none)"
        );
        // Empty current labels are allowed but fail the source-stage guard, not the missing flag.
        let empty = BTreeSet::new();
        assert_eq!(
            error_of(
                Role::Verifier,
                None,
                &format!(r#"{{"status":"pass","summary":"s","next_stage":"verifying","head_sha":"{HEAD}"}}"#),
                Kind::Pr,
                Some(&empty),
                false
            ),
            "pass->verifying requires the object to already be in stage:building or stage:verifying; first building is an owner/dispatch action"
        );
    }

    #[test]
    fn fail_can_only_retreat_to_building_from_building_or_verifying() {
        let raw = format!(
            r#"{{"status":"fail","summary":"s","next_stage":"building","head_sha":"{HEAD}","findings":[{{"id":"V1","severity":"blocker","problem":"p","required_fix":"f"}}]}}"#
        );
        let current = labels(&["stage:verifying"]);
        let (add, remove) =
            plan(Role::Verifier, None, &raw, Kind::Pr, Some(&current), false).expect("plan");
        assert_eq!(add, vec!["stage:building"]);
        assert_eq!(
            remove,
            vec![
                "stage:backlog",
                "stage:planned",
                "stage:ready",
                "stage:verifying"
            ]
        );
        let ready = labels(&["stage:ready"]);
        assert_eq!(
            error_of(Role::Verifier, None, &raw, Kind::Pr, Some(&ready), false),
            "fail->building requires the object to already be in stage:building or stage:verifying; first building is an owner/dispatch action"
        );
    }

    #[test]
    fn needs_owner_adds_hold_and_needs_owner() {
        let raw = r#"{"status":"needs_owner","summary":"s","owner_action":{"type":"approval","question":"q","recommendation":"r","impact":"i","blocking":"b"}}"#;
        let empty = BTreeSet::new();
        let (add, remove) = plan(
            Role::Implementer,
            None,
            raw,
            Kind::Issue,
            Some(&empty),
            false,
        )
        .expect("plan");
        assert_eq!(add, vec!["hold:approval", "needs-owner"]);
        assert!(remove.is_empty());
        // A fresh needs_owner report on an issue with no labels still needs --current-labels in
        // dry-run because a hold is a stage/hold change.
        assert_eq!(
            error_of(Role::Implementer, None, raw, Kind::Issue, None, false),
            "dry-run stage/hold changes require --current-labels (empty string = none)"
        );
    }

    #[test]
    fn hold_transitions_are_owner_only() {
        let raw = r#"{"status":"needs_owner","summary":"s","owner_action":{"type":"approval","question":"q","recommendation":"r","impact":"i","blocking":"b"}}"#;
        let info = labels(&["hold:info"]);
        assert_eq!(
            error_of(Role::Implementer, None, raw, Kind::Issue, Some(&info), false),
            "agent cannot replace ['hold:info'] with hold:approval; owner must clear the existing hold"
        );
        let custom = labels(&["hold:custom"]);
        assert_eq!(
            error_of(Role::Implementer, None, raw, Kind::Issue, Some(&custom), false),
            "agent cannot replace ['hold:custom'] with hold:approval; owner must clear the existing hold"
        );
        let same = labels(&["hold:approval"]);
        let (add, _) = plan(
            Role::Implementer,
            None,
            raw,
            Kind::Issue,
            Some(&same),
            false,
        )
        .expect("same hold may be re-added");
        assert_eq!(add, vec!["hold:approval", "needs-owner"]);

        let raw_info = r#"{"status":"needs_owner","summary":"s","owner_action":{"type":"info","question":"q","recommendation":"r","impact":"i","blocking":"b"},"labels_remove":["hold:info"]}"#;
        assert_eq!(
            error_of(
                Role::Implementer,
                None,
                raw_info,
                Kind::Issue,
                Some(&info),
                false
            ),
            "agent cannot replace hold:info with hold:approval/decision; owner must clear it"
        );
    }

    #[test]
    fn agent_may_clear_hold_info_and_derives_needs_owner_removal() {
        let raw = r#"{"status":"pass","summary":"s","next_stage":"verifying","evidence":["x"],"labels_remove":["hold:info"]}"#;
        let current = labels(&["stage:building", "hold:info", "needs-owner"]);
        let (add, remove) = plan(
            Role::Implementer,
            None,
            raw,
            Kind::Pr,
            Some(&current),
            false,
        )
        .expect("plan");
        assert_eq!(add, vec!["stage:verifying"]);
        assert!(remove.contains(&"hold:info".to_string()));
        assert!(remove.contains(&"needs-owner".to_string()));
        // Another hold remains, so needs-owner is not derived as removed.
        let current = labels(&["stage:building", "hold:info", "hold:approval"]);
        let (_, remove) = plan(
            Role::Implementer,
            None,
            raw,
            Kind::Pr,
            Some(&current),
            false,
        )
        .expect("plan");
        assert!(!remove.contains(&"needs-owner".to_string()));
        assert!(remove.contains(&"hold:info".to_string()));
    }

    #[test]
    fn terminal_objects_are_guarded() {
        let raw = r#"{"status":"pass","summary":"s","next_stage":"planned","evidence":["x"]}"#;
        let done = labels(&["stage:done"]);
        assert_eq!(
            error_of(Role::Planner, None, raw, Kind::Issue, Some(&done), true),
            "terminal stage cannot be changed by agent_report; use the checker/merge event"
        );
        let blocked = r#"{"status":"blocked","summary":"s","labels_add":["blocked"]}"#;
        assert_eq!(
            error_of(
                Role::Planner,
                None,
                blocked,
                Kind::Issue,
                Some(&done),
                false
            ),
            "cannot add blocked/needs-owner to a terminal object"
        );
        let owner = r#"{"status":"needs_owner","summary":"s","owner_action":{"type":"info","question":"q","recommendation":"r","impact":"i","blocking":"b"}}"#;
        assert_eq!(
            error_of(
                Role::Implementer,
                None,
                owner,
                Kind::Issue,
                Some(&done),
                false
            ),
            "cannot add a hold to a terminal object"
        );
    }

    #[test]
    fn blocked_adds_the_blocked_label() {
        let raw = r#"{"status":"blocked","summary":"s","labels_add":["blocked"]}"#;
        let current = labels(&["stage:backlog"]);
        let (add, remove) =
            plan(Role::Planner, None, raw, Kind::Issue, Some(&current), false).expect("plan");
        assert_eq!(add, vec!["blocked"]);
        assert!(remove.is_empty());
        let raw = r#"{"status":"blocked","summary":"s"}"#;
        let (add, _) = plan(Role::Planner, None, raw, Kind::Issue, Some(&current), false)
            .expect("blocked without explicit label still plans it");
        assert_eq!(add, vec!["blocked"]);
    }

    #[test]
    fn unknown_current_stage_labels_are_removed() {
        let current = labels(&["stage:planned", "stage:custom"]);
        let raw =
            r#"{"status":"pass","summary":"s","next_stage":"ready","plan_sha":"a122b3646223"}"#;
        let (_, remove) = plan(
            Role::Reviewer,
            Some(Phase::Plan),
            raw,
            Kind::Issue,
            Some(&current),
            false,
        )
        .expect("plan");
        assert!(remove.contains(&"stage:custom".to_string()));
    }

    #[test]
    fn duplicate_add_and_remove_is_rejected() {
        let data = r#"{"status":"blocked","summary":"s","labels_add":["blocked"],"labels_remove":["blocked"]}"#;
        // Validation rejects this first, so exercise label_plan with a crafted result instead.
        let mut result = result(
            Role::Planner,
            None,
            r#"{"status":"blocked","summary":"s","labels_add":["blocked"]}"#,
            Kind::Issue,
        );
        result.labels_remove = vec!["blocked".to_string()];
        let error = label_plan(&result, Some(&BTreeSet::new()), false).expect_err("overlap");
        assert_eq!(
            error.0,
            "label plan adds and removes the same labels: ['blocked']"
        );
        let _ = data;
    }

    #[test]
    fn terminal_stages_are_never_removed_or_re_added() {
        let current = labels(&["stage:verifying"]);
        let raw = format!(
            r#"{{"status":"pass","summary":"s","next_stage":"verifying","head_sha":"{HEAD}"}}"#
        );
        let (add, remove) =
            plan(Role::Verifier, None, &raw, Kind::Pr, Some(&current), false).expect("plan");
        assert_eq!(add, vec!["stage:verifying"]);
        assert!(!remove.iter().any(|label| is_terminal(label)));
    }
}
