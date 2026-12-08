//! Result validation for `crafty report`: the role/phase/target matrix of
//! `agent_report.py::validate_result`, with the Python tool's exact ordered checks and messages.
//!
//! Validation works on the raw JSON object rather than through `protocol::AgentResult`'s serde
//! deserializer on purpose: Python accepts unknown keys and reports invalid values as ordered
//! `ReportError` messages (`status must be one of (...)`, `findings[F1].line ...`), while serde's
//! enum errors would word the same failures differently. The normalized result reuses the shared
//! protocol vocabulary ([`Stage`], [`Status`], [`Risk`], [`Hold`], [`Finding`], [`OwnerAction`]).

use std::collections::BTreeSet;
use std::io::Read;

use serde_json::{Map, Value};

use crate::protocol::{OwnerAction, Risk, Stage, Status, HOLD_TYPES, SEVERITIES};
use crate::report::json;
use crate::report::target::{Kind, Target};
use crate::report::ReportError;

pub(crate) type Result<T> = std::result::Result<T, ReportError>;

pub(crate) const STATUSES: [&str; 4] = ["pass", "fail", "blocked", "needs_owner"];
pub(crate) const RISKS: [&str; 3] = ["low", "medium", "high"];
pub(crate) const REVIEWS: [&str; 3] = ["approve", "request-changes", "comment"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    Planner,
    Reviewer,
    Implementer,
    Verifier,
    Integrator,
    Researcher,
}

impl Role {
    pub(crate) const ALL: [Role; 6] = [
        Role::Planner,
        Role::Reviewer,
        Role::Implementer,
        Role::Verifier,
        Role::Integrator,
        Role::Researcher,
    ];

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Role::Planner => "planner",
            Role::Reviewer => "reviewer",
            Role::Implementer => "implementer",
            Role::Verifier => "verifier",
            Role::Integrator => "integrator",
            Role::Researcher => "researcher",
        }
    }

    pub(crate) fn parse(value: &str) -> Option<Self> {
        Role::ALL.into_iter().find(|role| role.as_str() == value)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    Plan,
    Code,
}

impl Phase {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Phase::Plan => "plan",
            Phase::Code => "code",
        }
    }

    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "plan" => Some(Phase::Plan),
            "code" => Some(Phase::Code),
            _ => None,
        }
    }
}

/// A normalized finding. `line` is a `u64` rather than the protocol layer's `u32` because the
/// Python tool accepts any positive JSON integer; the report layer must not narrow that range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Finding {
    pub id: String,
    pub severity: String,
    pub problem: String,
    pub required_fix: String,
    pub file: Option<String>,
    pub line: Option<u64>,
}

/// The normalized form of the Python tool's validated result dict.
#[derive(Debug, Clone)]
pub(crate) struct ValidatedResult {
    pub status: Status,
    pub summary: String,
    pub findings: Vec<Finding>,
    pub evidence: Vec<String>,
    pub labels_add: Vec<String>,
    pub labels_remove: Vec<String>,
    pub next_stage: Option<Stage>,
    pub head_sha: Option<String>,
    pub plan_sha: Option<String>,
    pub risk: Option<Risk>,
    pub owner_action: Option<OwnerAction>,
    pub review: Option<String>,
    pub role: Role,
    pub phase: Option<Phase>,
}

fn require_string(data: &Map<String, Value>, key: &str) -> Result<String> {
    match data.get(key) {
        Some(Value::String(text)) if !json::python_strip(text).is_empty() => {
            Ok(json::python_strip(text).to_string())
        }
        _ => Err(ReportError(format!("{key} must be a non-empty string"))),
    }
}

fn parse_risk(text: &str) -> Option<Risk> {
    match text {
        "low" => Some(Risk::Low),
        "medium" => Some(Risk::Medium),
        "high" => Some(Risk::High),
        _ => None,
    }
}

fn is_hex_digits(text: &str, length: usize) -> bool {
    text.len() == length && text.chars().all(|character| character.is_ascii_hexdigit())
}

fn validate_findings(value: Option<&Value>, required: bool) -> Result<Vec<Finding>> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        if required {
            return Err(ReportError("status=fail requires findings".to_string()));
        }
        return Ok(Vec::new());
    };
    let Value::Array(items) = value else {
        return Err(ReportError("findings must be a list".to_string()));
    };
    if required && items.is_empty() {
        return Err(ReportError(
            "status=fail requires at least one finding".to_string(),
        ));
    }
    let mut findings = Vec::with_capacity(items.len());
    let mut seen = BTreeSet::new();
    for (index, item) in items.iter().enumerate() {
        let position = index + 1;
        let Value::Object(finding) = item else {
            return Err(ReportError(format!(
                "findings[{position}] must be an object"
            )));
        };
        let id = require_string(finding, "id")?;
        if !seen.insert(id.clone()) {
            return Err(ReportError(format!("duplicate finding id: {id}")));
        }
        let severity = require_string(finding, "severity")?;
        if !SEVERITIES.contains(&severity.as_str()) {
            return Err(ReportError(format!(
                "findings[{id}].severity must be one of {}",
                json::py_tuple(&SEVERITIES)
            )));
        }
        let problem = require_string(finding, "problem")?;
        let required_fix = require_string(finding, "required_fix")?;
        let mut file = None;
        if let Some(value) = finding.get("file") {
            if !value.is_null() && value.as_str() != Some("") {
                let Value::String(text) = value else {
                    return Err(ReportError(format!("findings[{id}].file must be a string")));
                };
                file = Some(text.clone());
            }
        }
        let mut line = None;
        if let Some(value) = finding.get("line") {
            if !value.is_null() && value.as_str() != Some("") {
                let number = match value {
                    Value::Number(number) => number
                        .as_i64()
                        .filter(|number| *number > 0)
                        .map(|number| number as u64)
                        .or_else(|| number.as_u64().filter(|number| *number > 0)),
                    _ => None,
                };
                let Some(number) = number else {
                    return Err(ReportError(format!(
                        "findings[{id}].line must be a positive integer"
                    )));
                };
                line = Some(number);
            }
        }
        findings.push(Finding {
            id,
            severity,
            problem,
            required_fix,
            file,
            line,
        });
    }
    Ok(findings)
}

fn known_stage_label(label: &str) -> bool {
    label
        .strip_prefix("stage:")
        .is_some_and(|stage| crate::protocol::STAGES.contains(&stage))
}

fn known_hold_label(label: &str) -> bool {
    label
        .strip_prefix("hold:")
        .is_some_and(|hold| HOLD_TYPES.contains(&hold))
}

fn validate_labels(value: Option<&Value>, key: &str) -> Result<Vec<String>> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(Vec::new());
    };
    let Value::Array(items) = value else {
        return Err(ReportError(format!("{key} must be a list")));
    };
    let mut labels = Vec::with_capacity(items.len());
    for item in items {
        let Value::String(text) = item else {
            return Err(ReportError(format!("{key} contains a non-string label")));
        };
        let label = json::python_strip(text);
        if label.is_empty() {
            return Err(ReportError(format!("{key} contains a non-string label")));
        }
        if known_stage_label(label) {
            return Err(ReportError(format!(
                "{key} cannot set {label}; use next_stage"
            )));
        }
        if known_hold_label(label) {
            if key == "labels_remove" && label == "hold:info" {
                labels.push(label.to_string());
                continue;
            }
            if label == "hold:approval" || label == "hold:decision" {
                return Err(ReportError(format!("only the owner clears {label}")));
            }
            return Err(ReportError(format!(
                "{key} cannot set {label}; use owner_action"
            )));
        }
        if label == "needs-owner" {
            return Err(ReportError(format!(
                "{key} cannot set needs-owner; it follows hold:*"
            )));
        }
        if label == "paused" {
            return Err(ReportError(format!(
                "{key} cannot pause; only the owner sets paused"
            )));
        }
        if label.starts_with("release:") {
            return Err(ReportError(format!(
                "{key} cannot set {label}; release labels are owner/integrator actions"
            )));
        }
        if label == "blocked" {
            labels.push(label.to_string());
            continue;
        }
        return Err(ReportError(format!(
            "{key} contains a label this workflow does not manage: {}",
            json::py_str_repr(label)
        )));
    }
    Ok(labels)
}

/// Explicit role/status -> allowed `next_stage` matrix (design §8.4). Each cell is empty or a
/// single stage; `status=fail` only ever retreats or stays.
pub(crate) fn allowed_next_stage(
    role: Role,
    phase: Option<Phase>,
    status: Status,
) -> BTreeSet<String> {
    let mut allowed = BTreeSet::new();
    let push = |allowed: &mut BTreeSet<String>, stage: &str| {
        allowed.insert(stage.to_string());
    };
    match (role, phase) {
        (Role::Reviewer, Some(Phase::Plan)) => match status {
            Status::Pass => push(&mut allowed, "ready"),
            Status::Fail => push(&mut allowed, "planned"),
            _ => {}
        },
        (Role::Reviewer, Some(Phase::Code)) => match status {
            Status::Pass => push(&mut allowed, "verifying"),
            Status::Fail => push(&mut allowed, "building"),
            _ => {}
        },
        (Role::Planner, _) => {
            if status == Status::Pass {
                push(&mut allowed, "planned");
            }
        }
        (Role::Implementer, _) | (Role::Verifier, _) => match status {
            Status::Pass => push(&mut allowed, "verifying"),
            Status::Fail => push(&mut allowed, "building"),
            _ => {}
        },
        (Role::Integrator, _) | (Role::Researcher, _) => {}
        (Role::Reviewer, None) => {}
    }
    allowed
}

/// Which object kind a role/phase/status combination must target; `None` means either is fine.
pub(crate) fn expected_kind(
    role: Role,
    phase: Option<Phase>,
    status: Option<&str>,
) -> Option<Kind> {
    match role {
        Role::Reviewer => Some(if phase == Some(Phase::Plan) {
            Kind::Issue
        } else {
            Kind::Pr
        }),
        Role::Verifier | Role::Integrator => Some(Kind::Pr),
        Role::Planner => Some(Kind::Issue),
        Role::Implementer => match status {
            Some("pass") | Some("fail") => Some(Kind::Pr),
            _ => None,
        },
        Role::Researcher => None,
    }
}

fn enforce_target(role: Role, phase: Option<Phase>, status: Status, target: &Target) -> Result<()> {
    let Some(expected) = expected_kind(role, phase, Some(status.as_str())) else {
        return Ok(());
    };
    if target.kind == expected {
        return Ok(());
    }
    let phase_part = match phase {
        Some(phase) => format!("(phase={})", phase.as_str()),
        None => String::new(),
    };
    Err(ReportError(format!(
        "{}{phase_part} targets a {}, not a {}",
        role.as_str(),
        expected.as_str(),
        target.kind.as_str()
    )))
}

fn validate_owner_action(raw: Option<&Value>) -> Result<OwnerAction> {
    let Some(Value::Object(data)) = raw.filter(|value| !value.is_null()) else {
        return Err(ReportError(
            "status=needs_owner requires owner_action".to_string(),
        ));
    };
    let action_type = require_string(data, "type")?;
    if !HOLD_TYPES.contains(&action_type.as_str()) {
        return Err(ReportError(format!(
            "owner_action.type must be one of {}",
            json::py_tuple(&HOLD_TYPES)
        )));
    }
    let question = require_string(data, "question")?;
    let recommendation = require_string(data, "recommendation")?;
    let impact = require_string(data, "impact")?;
    let blocking = require_string(data, "blocking")?;
    let mut options = Vec::new();
    if let Some(value) = data.get("options").filter(|value| !value.is_null()) {
        let Value::Array(items) = value else {
            return Err(ReportError(
                "owner_action.options must be a list of non-empty strings".to_string(),
            ));
        };
        for item in items {
            let Value::String(text) = item else {
                return Err(ReportError(
                    "owner_action.options must be a list of non-empty strings".to_string(),
                ));
            };
            let option = json::python_strip(text);
            if option.is_empty() {
                return Err(ReportError(
                    "owner_action.options must be a list of non-empty strings".to_string(),
                ));
            }
            options.push(option.to_string());
        }
    }
    if action_type == "decision" && options.len() < 2 {
        return Err(ReportError(
            "owner_action.type=decision requires at least two options".to_string(),
        ));
    }
    Ok(OwnerAction {
        action_type,
        question,
        recommendation,
        impact,
        blocking,
        options,
    })
}

fn validate_evidence(value: Option<&Value>) -> Result<Vec<String>> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(Vec::new());
    };
    let Value::Array(items) = value else {
        return Err(ReportError(
            "evidence must be a list of strings".to_string(),
        ));
    };
    let mut evidence = Vec::with_capacity(items.len());
    for item in items {
        let Value::String(text) = item else {
            return Err(ReportError(
                "evidence must be a list of strings".to_string(),
            ));
        };
        evidence.push(text.clone());
    }
    Ok(evidence)
}

fn status_enum_error() -> ReportError {
    ReportError(format!(
        "status must be one of {}",
        json::py_tuple(&STATUSES)
    ))
}

pub(crate) fn validate_result(
    role: Role,
    phase: Option<Phase>,
    data: &Map<String, Value>,
    target: &Target,
) -> Result<ValidatedResult> {
    let status_text = require_string(data, "status")?;
    let status = match status_text.as_str() {
        "pass" => Status::Pass,
        "fail" => Status::Fail,
        "blocked" => Status::Blocked,
        "needs_owner" => Status::NeedsOwner,
        _ => return Err(status_enum_error()),
    };

    let summary = require_string(data, "summary")?;
    let findings = validate_findings(data.get("findings"), status == Status::Fail)?;
    let evidence = validate_evidence(data.get("evidence"))?;

    let plan_sha = if role == Role::Reviewer && phase == Some(Phase::Plan) {
        let plan_sha = require_string(data, "plan_sha")?;
        if !is_hex_digits(&plan_sha, 12) {
            return Err(ReportError(
                "plan_sha must be a 12-hex plan digest".to_string(),
            ));
        }
        Some(plan_sha.to_lowercase())
    } else if data.get("plan_sha").is_some_and(|value| !value.is_null()) {
        return Err(ReportError(
            "plan_sha is only valid for reviewer phase=plan".to_string(),
        ));
    } else {
        None
    };

    let needs_head_sha = matches!(role, Role::Verifier | Role::Integrator)
        || (role == Role::Reviewer && phase == Some(Phase::Code));
    let head_sha = if needs_head_sha {
        let head_sha = require_string(data, "head_sha")?;
        if !is_hex_digits(&head_sha, 40) {
            return Err(ReportError(
                "head_sha must be a complete 40-hex commit SHA".to_string(),
            ));
        }
        Some(head_sha.to_lowercase())
    } else if data.get("head_sha").is_some_and(|value| !value.is_null()) {
        return Err(ReportError(
            "head_sha is only valid for verifier, reviewer(phase=code), and integrator".to_string(),
        ));
    } else {
        None
    };

    let risk = match data.get("risk").filter(|value| !value.is_null()) {
        None => None,
        Some(value) => {
            let Some(risk_text) = value.as_str() else {
                return Err(ReportError(format!(
                    "risk must be one of {}",
                    json::py_tuple(&RISKS)
                )));
            };
            let Some(risk) = parse_risk(risk_text) else {
                return Err(ReportError(format!(
                    "risk must be one of {}",
                    json::py_tuple(&RISKS)
                )));
            };
            if role != Role::Implementer {
                return Err(ReportError(
                    "risk is only valid for implementer".to_string(),
                ));
            }
            if risk == Risk::High && status != Status::NeedsOwner {
                return Err(ReportError(
                    "risk=high requires status=needs_owner and owner_action.type=approval"
                        .to_string(),
                ));
            }
            Some(risk)
        }
    };

    let labels_add = validate_labels(data.get("labels_add"), "labels_add")?;
    let labels_remove = validate_labels(data.get("labels_remove"), "labels_remove")?;
    let add_set: BTreeSet<&String> = labels_add.iter().collect();
    let remove_set: BTreeSet<&String> = labels_remove.iter().collect();
    let overlap: Vec<String> = add_set
        .intersection(&remove_set)
        .map(|label| (*label).clone())
        .collect();
    if !overlap.is_empty() {
        return Err(ReportError(format!(
            "labels cannot be added and removed together: {}",
            json::py_list(&overlap)
        )));
    }
    if status != Status::Blocked && labels_add.iter().any(|label| label == "blocked") {
        return Err(ReportError(format!(
            "status={} cannot add blocked; use status=blocked",
            status.as_str()
        )));
    }
    if status == Status::Fail && labels_remove.iter().any(|label| known_hold_label(label)) {
        return Err(ReportError(
            "status=fail must preserve hold labels".to_string(),
        ));
    }
    if role == Role::Implementer && status == Status::Pass && evidence.is_empty() {
        return Err(ReportError(
            "implementer status=pass requires evidence for stage:verifying".to_string(),
        ));
    }

    enforce_target(role, phase, status, target)?;

    let next_stage = match data.get("next_stage").filter(|value| !value.is_null()) {
        None => None,
        Some(value) => {
            let next_stage = value.as_str().and_then(Stage::parse).ok_or_else(|| {
                ReportError(format!(
                    "next_stage must be one of {}",
                    json::py_tuple(&crate::protocol::STAGES)
                ))
            })?;
            if next_stage == Stage::MergePending {
                return Err(ReportError(
                    "next_stage=merge-pending is set only by workflow_check.py --online --advance; agent_report.py does not write it"
                        .to_string(),
                ));
            }
            if matches!(status, Status::NeedsOwner | Status::Blocked) {
                return Err(ReportError(format!(
                    "status={} keeps the current stage; next_stage must be omitted",
                    status.as_str()
                )));
            }
            let allowed = allowed_next_stage(role, phase, status);
            if !allowed.contains(next_stage.as_str()) {
                let label = match (role, phase) {
                    (Role::Reviewer, Some(phase)) => {
                        format!("reviewer(phase={})", phase.as_str())
                    }
                    _ => role.as_str().to_string(),
                };
                let allowed_text = if allowed.is_empty() {
                    "(stay)".to_string()
                } else {
                    let stages: Vec<String> = allowed.into_iter().collect();
                    json::py_list(&stages)
                };
                return Err(ReportError(format!(
                    "{label} status={} cannot move to stage {}; allowed: {allowed_text}",
                    status.as_str(),
                    next_stage.as_str()
                )));
            }
            Some(next_stage)
        }
    };

    let owner_action = if status == Status::NeedsOwner {
        let action = validate_owner_action(data.get("owner_action"))?;
        if risk == Some(Risk::High) && action.action_type != "approval" {
            return Err(ReportError(
                "risk=high requires owner_action.type=approval".to_string(),
            ));
        }
        Some(action)
    } else if data
        .get("owner_action")
        .is_some_and(|value| !value.is_null())
    {
        return Err(ReportError(
            "owner_action is only valid when status=needs_owner".to_string(),
        ));
    } else {
        None
    };
    if status == Status::Fail
        && data
            .get("owner_action")
            .is_some_and(|value| !value.is_null())
    {
        return Err(ReportError(
            "use status=needs_owner, not status=fail, when the owner must act".to_string(),
        ));
    }

    let review_value = data.get("review").filter(|value| !value.is_null());
    let review_text = review_value.and_then(Value::as_str);
    let review_is = |name: &str| review_text == Some(name);
    if status == Status::Pass && review_is("request-changes") {
        return Err(ReportError(
            "status=pass cannot carry review=request-changes".to_string(),
        ));
    }
    if status == Status::Fail && review_is("approve") {
        return Err(ReportError(
            "status=fail cannot carry review=approve".to_string(),
        ));
    }
    if status != Status::Pass && review_is("approve") {
        return Err(ReportError(
            "review=approve requires status=pass".to_string(),
        ));
    }
    if status != Status::Fail && review_is("request-changes") {
        return Err(ReportError(
            "review=request-changes requires status=fail".to_string(),
        ));
    }
    let mut review = None;
    if role == Role::Reviewer {
        if phase == Some(Phase::Plan) {
            if review_value.is_some() {
                return Err(ReportError(
                    "reviewer phase=plan cannot submit a PR review".to_string(),
                ));
            }
            if target.kind != Kind::Issue {
                return Err(ReportError(
                    "reviewer phase=plan targets an issue, not a PR".to_string(),
                ));
            }
        } else {
            if target.kind != Kind::Pr {
                return Err(ReportError("reviewer phase=code targets a PR".to_string()));
            }
            let text = review_text.unwrap_or("");
            if !REVIEWS.contains(&text) {
                return Err(ReportError(
                    "reviewer phase=code requires review: approve, request-changes, or comment"
                        .to_string(),
                ));
            }
            if status == Status::Fail && text != "request-changes" {
                return Err(ReportError(
                    "reviewer phase=code status=fail must submit review=request-changes"
                        .to_string(),
                ));
            }
            review = Some(text.to_string());
        }
    } else if review_value.is_some() {
        return Err(ReportError(
            "review is only valid for reviewer phase=code".to_string(),
        ));
    }

    Ok(ValidatedResult {
        status,
        summary,
        findings,
        evidence,
        labels_add,
        labels_remove,
        next_stage,
        head_sha,
        plan_sha,
        risk,
        owner_action,
        review,
        role,
        phase,
    })
}

/// Load a result JSON object: `-` reads stdin. Errors match `load_result` in the Python tool.
pub(crate) fn load_result<R: Read>(path: &str, stdin: &mut R) -> Result<Map<String, Value>> {
    let raw = if path == "-" {
        let mut buffer = String::new();
        stdin
            .read_to_string(&mut buffer)
            .map_err(|error| ReportError(format!("cannot read result: {error}")))?;
        buffer
    } else {
        std::fs::read_to_string(path).map_err(|error| {
            ReportError(format!(
                "cannot read result: {}",
                json::python_os_error(&error, path)
            ))
        })?
    };
    parse_result_json(&raw)
}

pub(crate) fn parse_result_json(raw: &str) -> Result<Map<String, Value>> {
    let value: Value = serde_json::from_str(raw).map_err(|error| {
        ReportError(format!(
            "result is not valid JSON: {}",
            json::python_json_error(&error, raw)
        ))
    })?;
    match value {
        Value::Object(map) => Ok(map),
        _ => Err(ReportError("result must be a JSON object".to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::STAGES;
    use crate::report::target::Host;

    fn target(kind: Kind) -> Target {
        Target {
            host: Host::Github,
            repo: "owner/repo".to_string(),
            number: 12,
            kind,
            url: None,
        }
    }

    fn validate(
        role: Role,
        phase: Option<Phase>,
        raw: &str,
        target_kind: Kind,
    ) -> Result<ValidatedResult> {
        let data = parse_result_json(raw).expect("valid JSON");
        validate_result(role, phase, &data, &target(target_kind))
    }

    fn error(role: Role, phase: Option<Phase>, raw: &str, target_kind: Kind) -> String {
        validate(role, phase, raw, target_kind)
            .expect_err("must be rejected")
            .0
    }

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

    #[test]
    fn status_and_summary_are_required_and_stripped() {
        assert_eq!(
            error(
                Role::Planner,
                None,
                r#"{"status":"bogus","summary":"s"}"#,
                Kind::Issue
            ),
            "status must be one of ('pass', 'fail', 'blocked', 'needs_owner')"
        );
        assert_eq!(
            error(Role::Planner, None, r#"{"status":"pass"}"#, Kind::Issue),
            "summary must be a non-empty string"
        );
        assert_eq!(
            error(
                Role::Planner,
                None,
                r#"{"status":"pass","summary":"  "}"#,
                Kind::Issue
            ),
            "summary must be a non-empty string"
        );
        let result = validate(
            Role::Planner,
            None,
            r#"{"status":" pass ","summary":" done "}"#,
            Kind::Issue,
        )
        .expect("status and summary are stripped");
        assert_eq!(result.status, Status::Pass);
        assert_eq!(result.summary, "done");
    }

    #[test]
    fn fail_requires_findings() {
        assert_eq!(
            error(
                Role::Reviewer,
                Some(Phase::Code),
                r#"{"status":"fail","summary":"s"}"#,
                Kind::Pr
            ),
            "status=fail requires findings"
        );
        assert_eq!(
            error(
                Role::Reviewer,
                Some(Phase::Code),
                r#"{"status":"fail","summary":"s","findings":[]}"#,
                Kind::Pr
            ),
            "status=fail requires at least one finding"
        );
        assert_eq!(
            error(
                Role::Reviewer,
                Some(Phase::Code),
                r#"{"status":"fail","summary":"s","findings":{}}"#,
                Kind::Pr
            ),
            "findings must be a list"
        );
        assert_eq!(
            error(
                Role::Reviewer,
                Some(Phase::Code),
                r#"{"status":"fail","summary":"s","findings":[1]}"#,
                Kind::Pr
            ),
            "findings[1] must be an object"
        );
    }

    #[test]
    fn findings_fields_are_validated_like_python() {
        let json = r#"{"status":"fail","summary":"s","findings":[
            {"id":"F1","severity":"critical","problem":"p","required_fix":"f"}]}"#;
        assert_eq!(
            error(Role::Reviewer, Some(Phase::Code), json, Kind::Pr),
            "findings[F1].severity must be one of ('low', 'medium', 'high', 'blocker')"
        );
        let json = r#"{"status":"fail","summary":"s","findings":[
            {"id":"F1","severity":"low","problem":"p","required_fix":"f"},
            {"id":"F1","severity":"low","problem":"p","required_fix":"f"}]}"#;
        assert_eq!(
            error(Role::Reviewer, Some(Phase::Code), json, Kind::Pr),
            "duplicate finding id: F1"
        );
        let json = r#"{"status":"fail","summary":"s","findings":[
            {"id":"F1","severity":"low","problem":"p","required_fix":"f","line":-1}]}"#;
        assert_eq!(
            error(Role::Reviewer, Some(Phase::Code), json, Kind::Pr),
            "findings[F1].line must be a positive integer"
        );
        let json = r#"{"status":"fail","summary":"s","findings":[
            {"id":"F1","severity":"low","problem":"p","required_fix":"f","line":true}]}"#;
        assert_eq!(
            error(Role::Reviewer, Some(Phase::Code), json, Kind::Pr),
            "findings[F1].line must be a positive integer"
        );
        let json = r#"{"status":"fail","summary":"s","findings":[
            {"id":"F1","severity":"low","problem":"p","required_fix":"f","file":5}]}"#;
        assert_eq!(
            error(Role::Reviewer, Some(Phase::Code), json, Kind::Pr),
            "findings[F1].file must be a string"
        );
        // file/line empty strings and null are omitted, and unknown finding keys are ignored.
        let json = &format!(
            r#"{{"status":"fail","summary":"s","head_sha":"{HEAD}","review":"request-changes","findings":[
            {{"id":"F1","severity":"low","problem":"p","required_fix":"f","file":"","line":"","extra":1}}]}}"#
        );
        let result = validate(Role::Reviewer, Some(Phase::Code), json, Kind::Pr).unwrap();
        assert_eq!(result.findings[0].file, None);
        assert_eq!(result.findings[0].line, None);
        assert_eq!(result.findings[0].id, "F1");
    }

    #[test]
    fn evidence_must_be_strings() {
        assert_eq!(
            error(
                Role::Planner,
                None,
                r#"{"status":"pass","summary":"s","evidence":"x"}"#,
                Kind::Issue
            ),
            "evidence must be a list of strings"
        );
        assert_eq!(
            error(
                Role::Planner,
                None,
                r#"{"status":"pass","summary":"s","evidence":[1]}"#,
                Kind::Issue
            ),
            "evidence must be a list of strings"
        );
        let result = validate(
            Role::Planner,
            None,
            r#"{"status":"pass","summary":"s","evidence":null}"#,
            Kind::Issue,
        )
        .unwrap();
        assert!(result.evidence.is_empty());
    }

    #[test]
    fn plan_sha_is_reviewer_plan_only() {
        // `main` computes plan_sha from --plan-file for reviewer phase=plan, so the field is always
        // the 12-hex digest there; the applicability rule is what the CLI can actually reach.
        assert_eq!(
            error(
                Role::Planner,
                None,
                r#"{"status":"pass","summary":"s","plan_sha":"0123456789ab"}"#,
                Kind::Issue
            ),
            "plan_sha is only valid for reviewer phase=plan"
        );
        let result = validate(
            Role::Reviewer,
            Some(Phase::Plan),
            r#"{"status":"pass","summary":"s","plan_sha":"AABBCCDDEEFF","next_stage":"ready"}"#,
            Kind::Issue,
        )
        .unwrap();
        assert_eq!(result.plan_sha.as_deref(), Some("aabbccddeeff"));
    }

    #[test]
    fn head_sha_roles_are_enforced() {
        assert_eq!(
            error(
                Role::Verifier,
                None,
                r#"{"status":"pass","summary":"s","next_stage":"verifying"}"#,
                Kind::Pr
            ),
            "head_sha must be a non-empty string"
        );
        assert_eq!(
            error(
                Role::Verifier,
                None,
                r#"{"status":"pass","summary":"s","head_sha":"abc"}"#,
                Kind::Pr
            ),
            "head_sha must be a complete 40-hex commit SHA"
        );
        assert_eq!(
            error(
                Role::Planner,
                None,
                &format!(r#"{{"status":"pass","summary":"s","head_sha":"{HEAD}"}}"#),
                Kind::Issue
            ),
            "head_sha is only valid for verifier, reviewer(phase=code), and integrator"
        );
        let json = format!(r#"{{"status":"pass","summary":"s","head_sha":"{HEAD}"}}"#);
        let result = validate(Role::Integrator, None, &json, Kind::Pr).unwrap();
        assert_eq!(result.head_sha.as_deref(), Some(HEAD));
    }

    #[test]
    fn risk_rules_are_implementer_only() {
        assert_eq!(
            error(
                Role::Planner,
                None,
                r#"{"status":"pass","summary":"s","risk":"low"}"#,
                Kind::Issue
            ),
            "risk is only valid for implementer"
        );
        assert_eq!(
            error(
                Role::Implementer,
                None,
                r#"{"status":"pass","summary":"s","risk":"extreme"}"#,
                Kind::Pr
            ),
            "risk must be one of ('low', 'medium', 'high')"
        );
        assert_eq!(
            error(
                Role::Implementer,
                None,
                r#"{"status":"pass","summary":"s","risk":"high","evidence":["x"]}"#,
                Kind::Pr
            ),
            "risk=high requires status=needs_owner and owner_action.type=approval"
        );
        let needs_owner = r#"{"status":"needs_owner","summary":"s","risk":"high",
            "owner_action":{"type":"approval","question":"q","recommendation":"r","impact":"i","blocking":"b"}}"#;
        let result = validate(Role::Implementer, None, needs_owner, Kind::Issue).unwrap();
        assert_eq!(result.risk, Some(Risk::High));
        assert_eq!(
            result
                .owner_action
                .as_ref()
                .map(|action| action.action_type.as_str()),
            Some("approval")
        );
    }

    #[test]
    fn label_rules_match_python() {
        let cases = [
            (
                r#"{"status":"pass","summary":"s","labels_add":["stage:done"]}"#,
                "labels_add cannot set stage:done; use next_stage",
            ),
            (
                r#"{"status":"pass","summary":"s","labels_add":["hold:approval"]}"#,
                "only the owner clears hold:approval",
            ),
            (
                r#"{"status":"pass","summary":"s","labels_add":["hold:info"]}"#,
                "labels_add cannot set hold:info; use owner_action",
            ),
            (
                r#"{"status":"pass","summary":"s","labels_add":["needs-owner"]}"#,
                "labels_add cannot set needs-owner; it follows hold:*",
            ),
            (
                r#"{"status":"pass","summary":"s","labels_add":["paused"]}"#,
                "labels_add cannot pause; only the owner sets paused",
            ),
            (
                r#"{"status":"pass","summary":"s","labels_add":["release:candidate"]}"#,
                "labels_add cannot set release:candidate; release labels are owner/integrator actions",
            ),
            (
                r#"{"status":"pass","summary":"s","labels_add":["verified"]}"#,
                "labels_add contains a label this workflow does not manage: 'verified'",
            ),
            (
                r#"{"status":"pass","summary":"s","labels_add":["blocked"]}"#,
                "status=pass cannot add blocked; use status=blocked",
            ),
            (
                r#"{"status":"fail","summary":"s","labels_remove":["hold:info"],
                   "findings":[{"id":"F","severity":"low","problem":"p","required_fix":"f"}]}"#,
                "status=fail must preserve hold labels",
            ),
        ];
        for (json, expected) in cases {
            assert_eq!(
                error(Role::Planner, None, json, Kind::Issue),
                expected,
                "input {json}"
            );
        }
        assert_eq!(
            error(
                Role::Planner,
                None,
                r#"{"status":"blocked","summary":"s","labels_add":["blocked"],"labels_remove":["blocked"]}"#,
                Kind::Issue
            ),
            "labels cannot be added and removed together: ['blocked']"
        );
        let ok = r#"{"status":"blocked","summary":"s","labels_add":["blocked"],
            "labels_remove":["hold:info"]}"#;
        let result = validate(Role::Planner, None, ok, Kind::Issue).unwrap();
        assert_eq!(result.labels_add, vec!["blocked"]);
        assert_eq!(result.labels_remove, vec!["hold:info"]);
    }

    #[test]
    fn implementer_pass_requires_evidence() {
        assert_eq!(
            error(
                Role::Implementer,
                None,
                r#"{"status":"pass","summary":"s","next_stage":"verifying"}"#,
                Kind::Pr
            ),
            "implementer status=pass requires evidence for stage:verifying"
        );
        let json = r#"{"status":"pass","summary":"s","next_stage":"verifying","evidence":["ok"]}"#;
        validate(Role::Implementer, None, json, Kind::Pr).expect("evidence satisfies the rule");
    }

    #[test]
    fn target_kind_matrix() {
        assert_eq!(
            error(
                Role::Planner,
                None,
                r#"{"status":"pass","summary":"s","next_stage":"planned","evidence":["x"]}"#,
                Kind::Pr
            ),
            "planner targets a issue, not a pr"
        );
        assert_eq!(
            error(
                Role::Reviewer,
                Some(Phase::Plan),
                r#"{"status":"pass","summary":"s","plan_sha":"0123456789ab"}"#,
                Kind::Pr
            ),
            "reviewer(phase=plan) targets a issue, not a pr"
        );
        assert_eq!(
            error(
                Role::Verifier,
                None,
                &format!(r#"{{"status":"pass","summary":"s","head_sha":"{HEAD}"}}"#),
                Kind::Issue
            ),
            "verifier targets a pr, not a issue"
        );
        assert_eq!(
            error(
                Role::Reviewer,
                Some(Phase::Code),
                &format!(
                    r#"{{"status":"pass","summary":"s","head_sha":"{HEAD}","review":"approve"}}"#
                ),
                Kind::Issue
            ),
            "reviewer(phase=code) targets a pr, not a issue"
        );
        // implementer needs_owner/blocked may land on either object kind.
        let json = r#"{"status":"needs_owner","summary":"s",
            "owner_action":{"type":"info","question":"q","recommendation":"r","impact":"i","blocking":"b"}}"#;
        validate(Role::Implementer, None, json, Kind::Issue)
            .expect("needs_owner may target an issue");
        validate(Role::Implementer, None, json, Kind::Pr).expect("needs_owner may target a PR");
    }

    #[test]
    fn next_stage_matrix() {
        assert_eq!(
            error(
                Role::Planner,
                None,
                r#"{"status":"pass","summary":"s","next_stage":"done","evidence":["x"]}"#,
                Kind::Issue
            ),
            "planner status=pass cannot move to stage done; allowed: ['planned']"
        );
        assert_eq!(
            error(
                Role::Reviewer,
                Some(Phase::Plan),
                r#"{"status":"pass","summary":"s","plan_sha":"0123456789ab","next_stage":"verifying"}"#,
                Kind::Issue
            ),
            "reviewer(phase=plan) status=pass cannot move to stage verifying; allowed: ['ready']"
        );
        assert_eq!(
            error(
                Role::Researcher,
                None,
                r#"{"status":"pass","summary":"s","next_stage":"planned"}"#,
                Kind::Issue
            ),
            "researcher status=pass cannot move to stage planned; allowed: (stay)"
        );
        assert_eq!(
            error(
                Role::Planner,
                None,
                r#"{"status":"pass","summary":"s","next_stage":"merged"}"#,
                Kind::Issue
            ),
            "next_stage must be one of ('backlog', 'planned', 'ready', 'building', 'verifying', 'merge-pending', 'done')"
        );
        assert_eq!(
            error(
                Role::Planner,
                None,
                r#"{"status":"pass","summary":"s","next_stage":"merge-pending"}"#,
                Kind::Issue
            ),
            "next_stage=merge-pending is set only by workflow_check.py --online --advance; agent_report.py does not write it"
        );
        assert_eq!(
            error(
                Role::Implementer,
                None,
                r#"{"status":"needs_owner","summary":"s","next_stage":"planned",
                   "owner_action":{"type":"info","question":"q","recommendation":"r","impact":"i","blocking":"b"}}"#,
                Kind::Pr
            ),
            "status=needs_owner keeps the current stage; next_stage must be omitted"
        );
        // fail never moves forward.
        assert_eq!(
            error(
                Role::Verifier,
                None,
                &format!(
                    r#"{{"status":"fail","summary":"s","head_sha":"{HEAD}","next_stage":"verifying",
                    "findings":[{{"id":"V1","severity":"high","problem":"p","required_fix":"f"}}]}}"#
                ),
                Kind::Pr
            ),
            "verifier status=fail cannot move to stage verifying; allowed: ['building']"
        );
    }

    #[test]
    fn allowed_next_stage_table_is_exhaustive() {
        let expectations = [
            (Role::Planner, None, Status::Pass, &["planned"][..]),
            (Role::Planner, None, Status::Fail, &[][..]),
            (Role::Reviewer, Some(Phase::Plan), Status::Pass, &["ready"]),
            (
                Role::Reviewer,
                Some(Phase::Plan),
                Status::Fail,
                &["planned"],
            ),
            (
                Role::Reviewer,
                Some(Phase::Code),
                Status::Pass,
                &["verifying"],
            ),
            (
                Role::Reviewer,
                Some(Phase::Code),
                Status::Fail,
                &["building"],
            ),
            (Role::Implementer, None, Status::Pass, &["verifying"]),
            (Role::Implementer, None, Status::Fail, &["building"]),
            (Role::Verifier, None, Status::Pass, &["verifying"]),
            (Role::Verifier, None, Status::Fail, &["building"]),
            (Role::Integrator, None, Status::Pass, &[]),
            (Role::Integrator, None, Status::Fail, &[]),
            (Role::Researcher, None, Status::Pass, &[]),
            (Role::Researcher, None, Status::Fail, &[]),
            (Role::Reviewer, Some(Phase::Plan), Status::NeedsOwner, &[]),
            (Role::Reviewer, Some(Phase::Code), Status::Blocked, &[]),
        ];
        for (role, phase, status, expected) in expectations {
            let allowed = allowed_next_stage(role, phase, status);
            let expected: BTreeSet<String> =
                expected.iter().map(|stage| stage.to_string()).collect();
            assert_eq!(allowed, expected, "{role:?} {phase:?} {status:?}");
        }
        // Every allowed value is a known stage.
        for role in Role::ALL {
            for phase in [None, Some(Phase::Plan), Some(Phase::Code)] {
                for status in [
                    Status::Pass,
                    Status::Fail,
                    Status::Blocked,
                    Status::NeedsOwner,
                ] {
                    for stage in allowed_next_stage(role, phase, status) {
                        assert!(STAGES.contains(&stage.as_str()), "unknown stage {stage}");
                    }
                }
            }
        }
    }

    #[test]
    fn owner_action_rules() {
        assert_eq!(
            error(
                Role::Implementer,
                None,
                r#"{"status":"needs_owner","summary":"s"}"#,
                Kind::Issue
            ),
            "status=needs_owner requires owner_action"
        );
        assert_eq!(
            error(
                Role::Implementer,
                None,
                r#"{"status":"needs_owner","summary":"s","owner_action":{"type":"bogus","question":"q","recommendation":"r","impact":"i","blocking":"b"}}"#,
                Kind::Issue
            ),
            "owner_action.type must be one of ('info', 'approval', 'decision')"
        );
        assert_eq!(
            error(
                Role::Implementer,
                None,
                r#"{"status":"needs_owner","summary":"s","owner_action":{"type":"decision","question":"q","options":["a"],"recommendation":"r","impact":"i","blocking":"b"}}"#,
                Kind::Issue
            ),
            "owner_action.type=decision requires at least two options"
        );
        assert_eq!(
            error(
                Role::Implementer,
                None,
                r#"{"status":"needs_owner","summary":"s","owner_action":{"type":"info","question":"  ","recommendation":"r","impact":"i","blocking":"b"}}"#,
                Kind::Issue
            ),
            "question must be a non-empty string"
        );
        assert_eq!(
            error(
                Role::Planner,
                None,
                r#"{"status":"blocked","summary":"s","labels_add":["blocked"],
                   "owner_action":{"type":"info","question":"q","recommendation":"r","impact":"i","blocking":"b"}}"#,
                Kind::Issue
            ),
            "owner_action is only valid when status=needs_owner"
        );
        let result = validate(
            Role::Implementer,
            None,
            r#"{"status":"needs_owner","summary":"s","owner_action":{"type":"decision","question":"pick","options":[" a ","b"],"recommendation":"a","impact":"i","blocking":"b"}}"#,
            Kind::Issue,
        )
        .unwrap();
        let action = result.owner_action.expect("owner action");
        assert_eq!(action.options, vec!["a", "b"]);
    }

    #[test]
    fn review_rules_match_python() {
        let head = format!(r#""head_sha":"{HEAD}""#);
        assert_eq!(
            error(
                Role::Reviewer,
                Some(Phase::Code),
                &format!(r#"{{"status":"pass","summary":"s",{head},"review":"request-changes"}}"#),
                Kind::Pr
            ),
            "status=pass cannot carry review=request-changes"
        );
        assert_eq!(
            error(
                Role::Reviewer,
                Some(Phase::Code),
                &format!(
                    r#"{{"status":"fail","summary":"s",{head},"review":"approve",
                       "findings":[{{"id":"C1","severity":"low","problem":"p","required_fix":"f"}}]}}"#
                ),
                Kind::Pr
            ),
            "status=fail cannot carry review=approve"
        );
        assert_eq!(
            error(
                Role::Reviewer,
                Some(Phase::Code),
                &format!(r#"{{"status":"pass","summary":"s",{head}}}"#),
                Kind::Pr
            ),
            "reviewer phase=code requires review: approve, request-changes, or comment"
        );
        assert_eq!(
            error(
                Role::Reviewer,
                Some(Phase::Code),
                &format!(
                    r#"{{"status":"fail","summary":"s",{head},"review":"comment",
                       "findings":[{{"id":"C1","severity":"low","problem":"p","required_fix":"f"}}]}}"#
                ),
                Kind::Pr
            ),
            "reviewer phase=code status=fail must submit review=request-changes"
        );
        assert_eq!(
            error(
                Role::Planner,
                None,
                r#"{"status":"pass","summary":"s","review":"comment"}"#,
                Kind::Issue
            ),
            "review is only valid for reviewer phase=code"
        );
        assert_eq!(
            error(
                Role::Reviewer,
                Some(Phase::Plan),
                r#"{"status":"pass","summary":"s","plan_sha":"0123456789ab","review":"comment"}"#,
                Kind::Issue
            ),
            "reviewer phase=plan cannot submit a PR review"
        );
        let json = format!(r#"{{"status":"pass","summary":"s",{head},"review":"comment"}}"#);
        let result = validate(Role::Reviewer, Some(Phase::Code), &json, Kind::Pr).unwrap();
        assert_eq!(result.review.as_deref(), Some("comment"));
    }

    #[test]
    fn unknown_keys_are_ignored_like_python() {
        let result = validate(
            Role::Planner,
            None,
            r#"{"status":"pass","summary":"s","custom":1,"run_id":"x","timestamp":"y","role":"planner","phase":"plan"}"#,
            Kind::Issue,
        )
        .expect("unknown keys are ignored");
        assert_eq!(result.summary, "s");
    }

    #[test]
    fn result_json_loading_errors_match_python() {
        assert_eq!(
            parse_result_json("").expect_err("empty").0,
            "result is not valid JSON: Expecting value: line 1 column 1 (char 0)"
        );
        assert_eq!(
            parse_result_json("[1]").expect_err("array").0,
            "result must be a JSON object"
        );
        assert_eq!(
            parse_result_json("nul").expect_err("bad literal").0,
            "result is not valid JSON: Expecting value: line 1 column 1 (char 0)"
        );
    }

    #[test]
    fn load_result_reads_files_and_stdin() {
        let mut stdin =
            std::io::Cursor::new(br#"{"status":"pass","summary":"via stdin"}"#.to_vec());
        let data = load_result("-", &mut stdin).expect("stdin result");
        assert_eq!(
            data.get("summary").and_then(Value::as_str),
            Some("via stdin")
        );
        let missing = load_result(
            "/no/such/result.json",
            &mut std::io::Cursor::new(Vec::new()),
        )
        .expect_err("missing file");
        assert_eq!(
            missing.0,
            "cannot read result: [Errno 2] No such file or directory: '/no/such/result.json'"
        );
    }
}
