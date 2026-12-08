//! Shared protocol vocabulary: one definition for the facts the Python tools used to copy.
//!
//! The values and rules match `crafty/templates/tools/{agent_report,workflow_check,auto_merge}.py`
//! so the Phase C differential harness can compare outputs byte for byte. Rules that need the host
//! or a role/phase context (target kind, allowed `next_stage` per role, the implementer's evidence
//! rule, owner-only label clearing) stay in the `report` command (Phase C); [`AgentResult::validate`]
//! implements every rule that depends on the result alone and documents the deferral.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const STAGES: [&str; 7] = [
    "backlog",
    "planned",
    "ready",
    "building",
    "verifying",
    "merge-pending",
    "done",
];

pub const HOLD_TYPES: [&str; 3] = ["info", "approval", "decision"];
pub const SEVERITIES: [&str; 4] = ["low", "medium", "high", "blocker"];
pub const REVIEWS: [&str; 3] = ["approve", "request-changes", "comment"];
pub const PLAN_SECTION_MARKER: &str = "<!-- crafty:section plan -->";
pub const SECTION_MARKER_PREFIX: &str = "<!-- crafty:section";
pub const GATE_MARKER_PREFIX: &str = "<!-- crafty:gate ";
pub const AGENT_MARKER_PREFIX: &str = "<!-- agent:";
pub const APPROVAL_MARKER_PREFIX: &str = "<!-- crafty:approval ";

/// `Python str.isspace()` also treats the ASCII separators U+001C–U+001F as whitespace, which
/// `char::is_whitespace()` (Unicode `White_Space`) does not. `plan_digest` must reproduce Python's
/// `str.rstrip()` exactly, so the extra four characters are added here.
fn python_isspace(character: char) -> bool {
    ('\u{1c}'..='\u{1f}').contains(&character) || character.is_whitespace()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Stage {
    Backlog,
    Planned,
    Ready,
    Building,
    Verifying,
    MergePending,
    Done,
}

impl Stage {
    pub fn as_str(self) -> &'static str {
        match self {
            Stage::Backlog => "backlog",
            Stage::Planned => "planned",
            Stage::Ready => "ready",
            Stage::Building => "building",
            Stage::Verifying => "verifying",
            Stage::MergePending => "merge-pending",
            Stage::Done => "done",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        STAGES.iter().position(|name| *name == value).map(|index| {
            [
                Stage::Backlog,
                Stage::Planned,
                Stage::Ready,
                Stage::Building,
                Stage::Verifying,
                Stage::MergePending,
                Stage::Done,
            ][index]
        })
    }

    pub fn label(self) -> String {
        format!("stage:{}", self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hold {
    Info,
    Approval,
    Decision,
}

impl Hold {
    pub fn as_str(self) -> &'static str {
        match self {
            Hold::Info => "info",
            Hold::Approval => "approval",
            Hold::Decision => "decision",
        }
    }

    pub fn label(self) -> String {
        format!("hold:{}", self.as_str())
    }

    /// The owner-only holds: an agent may clear `hold:info`, never approval or decision.
    pub fn owner_only(self) -> bool {
        matches!(self, Hold::Approval | Hold::Decision)
    }

    /// What an agent may clear without the owner (mirror of `agent_report.validate_labels`).
    pub fn agent_clearable(self) -> bool {
        !self.owner_only()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GateKind {
    PlanReview,
    CodeReview,
    Verification,
    Integration,
}

impl GateKind {
    pub fn as_str(self) -> &'static str {
        match self {
            GateKind::PlanReview => "plan-review",
            GateKind::CodeReview => "code-review",
            GateKind::Verification => "verification",
            GateKind::Integration => "integration",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Risk {
    Low,
    Medium,
    High,
}

impl Risk {
    pub fn as_str(self) -> &'static str {
        match self {
            Risk::Low => "low",
            Risk::Medium => "medium",
            Risk::High => "high",
        }
    }
}

/// Host comments are ordered by `created_at` and then id. `auto_merge` documented this as "the
/// same comparator `workflow_check` uses"; with one crate there is only one implementation.
pub fn comment_order(created_at: &str, id: i64) -> (String, i64) {
    (created_at.to_string(), id)
}

pub fn sort_comment_refs(mut items: Vec<(&str, i64)>) -> Vec<(&str, i64)> {
    items.sort_by_key(|left| comment_order(left.0, left.1));
    items
}

/// `plan_digest` exactly as the Python tools defined it: take the `plan` section when present,
/// normalize CRLF/CR, right-strip every line the way Python's `str.rstrip()` does, strip
/// surrounding newlines, sha256, first 12 hex.
pub fn plan_digest(plan_text: &str) -> String {
    let mut text = plan_text;
    if let Some(position) = text.find(PLAN_SECTION_MARKER) {
        let start = position + PLAN_SECTION_MARKER.len();
        let rest = &text[start..];
        let end = rest
            .find(SECTION_MARKER_PREFIX)
            .map(|offset| start + offset)
            .unwrap_or(text.len());
        text = &text[start..end];
    }
    let normalized = text
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .split('\n')
        .map(|line| line.trim_end_matches(python_isspace))
        .collect::<Vec<_>>()
        .join("\n");
    let normalized = normalized.trim_matches('\n');
    let digest = Sha256::digest(normalized.as_bytes());
    format!("{digest:x}")[..12].to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Pass,
    Fail,
    Blocked,
    NeedsOwner,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Pass => "pass",
            Status::Fail => "fail",
            Status::Blocked => "blocked",
            Status::NeedsOwner => "needs_owner",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Finding {
    pub id: String,
    pub severity: String,
    pub problem: String,
    pub required_fix: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnerAction {
    #[serde(rename = "type")]
    pub action_type: String,
    pub question: String,
    pub recommendation: String,
    pub impact: String,
    pub blocking: String,
    #[serde(default)]
    pub options: Vec<String>,
}

/// One agent result, validated strictly. Optional keys are the ones the Python report layer
/// accepted; unknown keys are rejected so a drifted agent contract fails loudly.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentResult {
    pub status: Status,
    pub summary: String,
    #[serde(default)]
    pub evidence: Vec<String>,
    #[serde(default)]
    pub findings: Vec<Finding>,
    #[serde(default)]
    pub next_stage: Option<Stage>,
    #[serde(default)]
    pub plan_sha: Option<String>,
    #[serde(default)]
    pub head_sha: Option<String>,
    #[serde(default)]
    pub review: Option<String>,
    #[serde(default)]
    pub risk: Option<Risk>,
    #[serde(default)]
    pub owner_action: Option<OwnerAction>,
    #[serde(default)]
    pub labels_add: Vec<String>,
    #[serde(default)]
    pub labels_remove: Vec<String>,
    #[serde(default)]
    pub run_id: Option<String>,
    #[serde(default)]
    pub timestamp: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationError(pub String);

impl ValidationError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

fn require_non_empty(value: &str, what: &str) -> Result<(), ValidationError> {
    if value.trim().is_empty() {
        return Err(ValidationError::new(format!(
            "{what} must be a non-empty string"
        )));
    }
    Ok(())
}

fn validate_findings(findings: &[Finding], required: bool) -> Result<(), ValidationError> {
    if required && findings.is_empty() {
        return Err(ValidationError::new("status=fail requires findings"));
    }
    let mut seen = std::collections::HashSet::new();
    for finding in findings {
        require_non_empty(&finding.id, "finding id")?;
        if !seen.insert(finding.id.as_str()) {
            return Err(ValidationError::new(format!(
                "duplicate finding id: {}",
                finding.id
            )));
        }
        if !SEVERITIES.contains(&finding.severity.as_str()) {
            return Err(ValidationError::new(format!(
                "findings[{}].severity must be one of {SEVERITIES:?}",
                finding.id
            )));
        }
        require_non_empty(&finding.problem, "finding problem")?;
        require_non_empty(&finding.required_fix, "finding required_fix")?;
        if let Some(file) = &finding.file {
            require_non_empty(file, "finding file")?;
        }
        if let Some(line) = finding.line {
            if line == 0 {
                return Err(ValidationError::new(format!(
                    "findings[{}].line must be a positive integer",
                    finding.id
                )));
            }
        }
    }
    Ok(())
}

fn validate_owner_action(raw: &OwnerAction) -> Result<(), ValidationError> {
    if !HOLD_TYPES.contains(&raw.action_type.as_str()) {
        return Err(ValidationError::new(format!(
            "owner_action.type must be one of {HOLD_TYPES:?}"
        )));
    }
    require_non_empty(&raw.question, "owner_action.question")?;
    require_non_empty(&raw.recommendation, "owner_action.recommendation")?;
    require_non_empty(&raw.impact, "owner_action.impact")?;
    require_non_empty(&raw.blocking, "owner_action.blocking")?;
    if raw.options.iter().any(|option| option.trim().is_empty()) {
        return Err(ValidationError::new(
            "owner_action.options must be a list of non-empty strings",
        ));
    }
    if raw.action_type == "decision" && raw.options.len() < 2 {
        return Err(ValidationError::new(
            "owner_action.type=decision requires at least two options",
        ));
    }
    Ok(())
}

fn validate_labels(labels: &[String], key: &str) -> Result<(), ValidationError> {
    for label in labels {
        require_non_empty(label, key)?;
        if label.starts_with("stage:") {
            return Err(ValidationError::new(format!(
                "{key} cannot set {label}; use next_stage"
            )));
        }
        if label.starts_with("hold:") {
            if key == "labels_remove" && label == "hold:info" {
                continue;
            }
            return Err(ValidationError::new(format!(
                "{key} cannot set {label}; only the owner clears approval/decision holds"
            )));
        }
        if label == "needs-owner" {
            return Err(ValidationError::new(format!(
                "{key} cannot set needs-owner; it follows hold:*"
            )));
        }
        if label == "paused" {
            return Err(ValidationError::new(format!(
                "{key} cannot set paused; only the owner does"
            )));
        }
        if label.starts_with("release:") {
            return Err(ValidationError::new(format!(
                "{key} cannot set {label}; release labels are owner/integrator actions"
            )));
        }
        if label != "blocked" {
            return Err(ValidationError::new(format!(
                "{key} contains a label this workflow does not manage: {label:?}"
            )));
        }
    }
    Ok(())
}

impl AgentResult {
    /// Every rule that depends on the result alone. Deferred to the `report` command (Phase C,
    /// needs role/phase/target context): `plan_sha`/`head_sha` validity per role, the
    /// `allowed_next_stage` matrix, `risk` being implementer-only, code-review `review` rules,
    /// implementer pass requiring evidence, and target kind. The deferral is explicit in the PR and
    /// in the 3.0 ADR; nothing here silently accepts a contract the Python layer rejects.
    pub fn validate(&self) -> Result<(), ValidationError> {
        require_non_empty(&self.summary, "summary")?;
        validate_findings(&self.findings, self.status == Status::Fail)?;

        if let Some(plan_sha) = &self.plan_sha {
            if plan_sha.len() != 12 || !plan_sha.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(ValidationError::new(
                    "plan_sha must be a 12-hex plan digest",
                ));
            }
        }
        if let Some(head_sha) = &self.head_sha {
            if head_sha.len() != 40 || !head_sha.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(ValidationError::new(
                    "head_sha must be a complete 40-hex commit SHA",
                ));
            }
        }

        match self.status {
            Status::NeedsOwner => {
                let action = self.owner_action.as_ref().ok_or_else(|| {
                    ValidationError::new("status=needs_owner requires owner_action")
                })?;
                validate_owner_action(action)?;
            }
            _ => {
                if self.owner_action.is_some() {
                    return Err(ValidationError::new(
                        "owner_action is only valid when status=needs_owner",
                    ));
                }
            }
        }
        if self.status == Status::Fail && self.owner_action.is_some() {
            return Err(ValidationError::new(
                "use status=needs_owner, not status=fail, when the owner must act",
            ));
        }

        if let Some(risk) = self.risk {
            if risk == Risk::High {
                let approved = self.status == Status::NeedsOwner
                    && self
                        .owner_action
                        .as_ref()
                        .is_some_and(|action| action.action_type == "approval");
                if !approved {
                    return Err(ValidationError::new(
                        "risk=high requires status=needs_owner and owner_action.type=approval",
                    ));
                }
            }
        }

        validate_labels(&self.labels_add, "labels_add")?;
        validate_labels(&self.labels_remove, "labels_remove")?;
        if let Some(overlap) = self
            .labels_add
            .iter()
            .find(|label| self.labels_remove.contains(label))
        {
            return Err(ValidationError::new(format!(
                "labels cannot be added and removed together: {overlap:?}"
            )));
        }
        if self.status != Status::Blocked && self.labels_add.iter().any(|label| label == "blocked")
        {
            return Err(ValidationError::new(format!(
                "status={:?} cannot add blocked; use status=blocked",
                self.status
            )));
        }
        if self.status == Status::Fail
            && self
                .labels_remove
                .iter()
                .any(|label| label.starts_with("hold:"))
        {
            return Err(ValidationError::new(
                "status=fail must preserve hold labels",
            ));
        }

        if let Some(stage) = self.next_stage {
            if stage == Stage::MergePending {
                return Err(ValidationError::new(
                    "next_stage=merge-pending is set only by workflow_check.py --online --advance",
                ));
            }
            if matches!(self.status, Status::NeedsOwner | Status::Blocked) {
                return Err(ValidationError::new(format!(
                    "status={:?} keeps the current stage; next_stage must be omitted",
                    self.status
                )));
            }
        }

        if let Some(review) = &self.review {
            if !REVIEWS.contains(&review.as_str()) {
                return Err(ValidationError::new(
                    "review must be approve, request-changes or comment",
                ));
            }
            match (self.status, review.as_str()) {
                (Status::Pass, "request-changes") => {
                    return Err(ValidationError::new(
                        "status=pass cannot carry review=request-changes",
                    ));
                }
                (Status::Fail, "approve") => {
                    return Err(ValidationError::new(
                        "status=fail cannot carry review=approve",
                    ));
                }
                (status, "approve") if status != Status::Pass => {
                    return Err(ValidationError::new("review=approve requires status=pass"));
                }
                (status, "request-changes") if status != Status::Fail => {
                    return Err(ValidationError::new(
                        "review=request-changes requires status=fail",
                    ));
                }
                _ => {}
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_round_trip() {
        for name in STAGES {
            let stage = Stage::parse(name).expect("known stage");
            assert_eq!(stage.as_str(), name);
            assert_eq!(
                Stage::parse(stage.label().trim_start_matches("stage:")),
                Some(stage)
            );
        }
        assert!(Stage::parse("merged").is_none());
    }

    #[test]
    fn hold_clear_matrix() {
        assert!(Hold::Info.agent_clearable());
        assert!(!Hold::Approval.agent_clearable());
        assert!(!Hold::Decision.agent_clearable());
        assert!(Hold::Approval.owner_only());
        assert_eq!(Hold::Decision.label(), "hold:decision");
    }

    #[test]
    fn plan_digest_matches_python_vectors() {
        // Vectors generated from the Python implementation this port replaces.
        assert_eq!(plan_digest(""), "e3b0c44298fc");
        assert_eq!(plan_digest("a\r\n b \n"), plan_digest("a\n b"));
        assert_ne!(plan_digest("a\n b"), plan_digest("a\n c"));
        assert_eq!(
            plan_digest("<!-- crafty:section plan -->\na\n<!-- crafty:section acceptance -->\nb"),
            plan_digest("a")
        );
        assert_eq!(plan_digest("\n\nline  \n\n"), plan_digest("line"));
        // Python's str.rstrip() strips the ASCII separators U+001C–U+001F (char::is_whitespace
        // does not); these vectors pin the difference.
        assert_eq!(plan_digest("a\x1c"), "ca978112ca1b");
        assert_eq!(plan_digest("a\x1f"), "ca978112ca1b");
        assert_eq!(plan_digest("a\x0b"), "ca978112ca1b");
        assert_eq!(plan_digest("a\x1e\n\x1f"), "ca978112ca1b");
        assert_eq!(plan_digest("x\u{a0}"), "2d711642b726");
        assert_eq!(plan_digest("y \t"), "a1fce4363854");
        assert_eq!(plan_digest("z\r\n"), "594e519ae499");
    }

    #[test]
    fn comment_order_is_created_at_then_id() {
        let sorted = sort_comment_refs(vec![
            ("2026-01-01T00:00:02Z", 1),
            ("2026-01-01T00:00:01Z", 9),
            ("2026-01-01T00:00:01Z", 3),
        ]);
        assert_eq!(sorted[0], ("2026-01-01T00:00:01Z", 3));
        assert_eq!(sorted[1], ("2026-01-01T00:00:01Z", 9));
        assert_eq!(sorted[2], ("2026-01-01T00:00:02Z", 1));
    }

    fn result(status: Status) -> AgentResult {
        AgentResult {
            status,
            summary: "done".into(),
            evidence: vec![],
            findings: vec![],
            next_stage: None,
            plan_sha: None,
            head_sha: None,
            review: None,
            risk: None,
            owner_action: None,
            labels_add: vec![],
            labels_remove: vec![],
            run_id: None,
            timestamp: None,
        }
    }

    fn finding() -> Finding {
        Finding {
            id: "C1".into(),
            severity: "high".into(),
            problem: "broken".into(),
            required_fix: "fix it".into(),
            file: Some("src/lib.rs".into()),
            line: Some(12),
        }
    }

    fn owner_action(action_type: &str, options: Vec<&str>) -> OwnerAction {
        OwnerAction {
            action_type: action_type.into(),
            question: "which?".into(),
            recommendation: "one".into(),
            impact: "delay".into(),
            blocking: "merge".into(),
            options: options.into_iter().map(str::to_string).collect(),
        }
    }

    #[test]
    fn fail_requires_findings() {
        let error = result(Status::Fail).validate().expect_err("must fail");
        assert!(error.0.contains("findings"));
    }

    #[test]
    fn finding_file_line_and_required_fix_are_checked() {
        let mut value = result(Status::Fail);
        value.findings = vec![finding()];
        assert!(value.validate().is_ok());

        let mut missing_fix = finding();
        missing_fix.required_fix = String::new();
        let mut value = result(Status::Fail);
        value.findings = vec![missing_fix];
        assert!(value.validate().is_err());

        let mut bad_line = finding();
        bad_line.line = Some(0);
        let mut value = result(Status::Fail);
        value.findings = vec![bad_line];
        assert!(value.validate().is_err());

        let mut duplicate = finding();
        duplicate.id = "C1".into();
        let mut value = result(Status::Fail);
        value.findings = vec![finding(), duplicate];
        assert!(value.validate().is_err());
    }

    #[test]
    fn finding_file_and_line_deserialize() {
        let json = r#"{
            "status": "fail",
            "summary": "bad",
            "findings": [{"id":"C1","severity":"high","problem":"p","required_fix":"f",
                           "file":"src/lib.rs","line":12}]
        }"#;
        let parsed: AgentResult =
            serde_json::from_str(json).expect("documented file/line accepted");
        assert_eq!(parsed.findings[0].file.as_deref(), Some("src/lib.rs"));
        assert_eq!(parsed.findings[0].line, Some(12));
        parsed.validate().expect("valid");
    }

    #[test]
    fn needs_owner_requires_complete_action() {
        let mut value = result(Status::NeedsOwner);
        value.owner_action = Some(owner_action("approval", vec![]));
        assert!(value.validate().is_ok());

        value.owner_action = Some(owner_action("decision", vec!["only-one"]));
        assert!(value.validate().is_err());

        value.owner_action = Some(owner_action("bogus", vec![]));
        assert!(value.validate().is_err());

        value.owner_action = None;
        assert!(value.validate().is_err());
    }

    #[test]
    fn high_risk_requires_approval() {
        let mut value = result(Status::NeedsOwner);
        value.owner_action = Some(owner_action("info", vec![]));
        value.risk = Some(Risk::High);
        assert!(value.validate().is_err());

        value.owner_action = Some(owner_action("approval", vec![]));
        assert!(value.validate().is_ok());
    }

    #[test]
    fn sha_shapes_are_checked() {
        let mut value = result(Status::Pass);
        value.plan_sha = Some("xyz".into());
        assert!(value.validate().is_err());
        value.plan_sha = Some("0123456789ab".into());
        value.head_sha = Some("0".repeat(40));
        assert!(value.validate().is_ok());
    }

    #[test]
    fn label_rules_match_the_python_layer() {
        let mut value = result(Status::Pass);
        value.labels_add = vec!["stage:done".into()];
        assert!(value.validate().is_err());

        value.labels_add = vec!["hold:info".into()];
        assert!(value.validate().is_err());

        value.labels_add = vec!["hold:approval".into()];
        assert!(value.validate().is_err());

        value.labels_add = vec!["needs-owner".into()];
        assert!(value.validate().is_err());

        value.labels_add = vec![];
        value.labels_remove = vec!["hold:info".into()];
        assert!(value.validate().is_ok());

        value.labels_remove = vec!["hold:approval".into()];
        assert!(value.validate().is_err());

        value.labels_remove = vec![];
        value.labels_add = vec!["blocked".into()];
        assert!(value.validate().is_err());
        value.status = Status::Blocked;
        assert!(value.validate().is_ok());

        value.labels_add = vec!["unknown-label".into()];
        assert!(value.validate().is_err());
    }

    #[test]
    fn next_stage_merge_pending_is_rejected() {
        let mut value = result(Status::Pass);
        value.next_stage = Some(Stage::MergePending);
        let error = value.validate().expect_err("must fail");
        assert!(error.0.contains("merge-pending"));
    }

    #[test]
    fn review_status_consistency() {
        let mut value = result(Status::Pass);
        value.review = Some("request-changes".into());
        assert!(value.validate().is_err());

        value.status = Status::Fail;
        value.review = Some("approve".into());
        assert!(value.validate().is_err());

        value.status = Status::Pass;
        value.review = Some("approve".into());
        assert!(value.validate().is_ok());

        value.review = Some("comment".into());
        assert!(value.validate().is_ok());

        value.review = Some("bogus".into());
        assert!(value.validate().is_err());
    }

    #[test]
    fn unknown_keys_are_rejected() {
        let json = r#"{"status":"pass","summary":"ok","surprise":true}"#;
        assert!(serde_json::from_str::<AgentResult>(json).is_err());
        let json = r#"{"status":"pass","summary":"ok"}"#;
        assert!(serde_json::from_str::<AgentResult>(json).is_ok());
    }
}
