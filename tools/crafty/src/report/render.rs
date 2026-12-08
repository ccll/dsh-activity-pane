//! Comment rendering for `crafty report`: localized headings, the deterministic idempotency
//! marker, gate markers, Markdown sections and the 60 KiB cap — all byte-compatible with
//! `agent_report.py::render_comment` and friends.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use sha2::{Digest, Sha256};

use crate::protocol::{GateKind, Risk, Stage, Status};
use crate::report::json;
use crate::report::validate::{Phase, Role, ValidatedResult};
use crate::report::ReportError;

pub(crate) type Result<T> = std::result::Result<T, ReportError>;

/// The embedded English defaults, identical to `templates/tools/agent_headings.json`. The Python
/// tool embeds the same table; `--headings` replaces individual entries on top of it.
pub(crate) const DEFAULT_HEADINGS: [(&str, &str); 33] = [
    // issue/PR sections
    ("problem", "Problem"),
    ("acceptance", "Acceptance"),
    ("constraints", "Constraints"),
    ("plan", "Plan"),
    ("open-questions", "Open questions"),
    ("spec", "Spec"),
    ("risk", "Risk"),
    ("progress", "Progress"),
    // comment sections
    ("implementation", "Implementation"),
    ("plan-review", "Plan review"),
    ("owner-action", "Owner action"),
    ("research-request", "Research request"),
    ("research", "Research"),
    ("evidence", "Evidence"),
    ("verification", "Verification"),
    ("code-review", "Code review"),
    ("integration", "Integration"),
    ("blocker", "Blocker"),
    ("trial", "Trial"),
    // display labels
    ("findings", "Findings"),
    ("no-findings", "No findings."),
    ("id", "ID"),
    ("severity", "Severity"),
    ("location", "Location"),
    ("problem-col", "Problem"),
    ("required-fix", "Required fix"),
    ("type", "Type"),
    ("question", "Question"),
    ("options", "Options"),
    ("recommendation", "Recommendation"),
    ("impact", "Impact if delayed"),
    ("blocking", "Blocking"),
    ("review", "Review"),
];

pub(crate) fn default_headings() -> BTreeMap<String, String> {
    DEFAULT_HEADINGS
        .iter()
        .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
        .collect()
}

/// Load `--headings`: a JSON object whose keys are known heading ids and whose values are
/// non-empty strings without newlines or HTML comment starts.
pub(crate) fn load_headings(path: Option<&str>) -> Result<BTreeMap<String, String>> {
    let mut headings = default_headings();
    let Some(path) = path.filter(|path| !path.is_empty()) else {
        return Ok(headings);
    };
    let raw = std::fs::read_to_string(path).map_err(|error| {
        ReportError(format!(
            "cannot load --headings: {}",
            json::python_os_error(&error, path)
        ))
    })?;
    let value: serde_json::Value = serde_json::from_str(&raw).map_err(|error| {
        ReportError(format!(
            "cannot load --headings: {}",
            json::python_json_error(&error, &raw)
        ))
    })?;
    let serde_json::Value::Object(entries) = value else {
        return Err(ReportError("--headings must be a JSON object".to_string()));
    };
    for (key, value) in entries {
        if !headings.contains_key(&key) {
            return Err(ReportError(format!(
                "unknown heading key in --headings: {}",
                json::py_str_repr(&key)
            )));
        }
        let serde_json::Value::String(text) = value else {
            return Err(ReportError(format!(
                "heading for {} must be a non-empty string",
                json::py_str_repr(&key)
            )));
        };
        if json::python_strip(&text).is_empty() {
            return Err(ReportError(format!(
                "heading for {} must be a non-empty string",
                json::py_str_repr(&key)
            )));
        }
        if text.contains('\n') || text.contains("<!--") {
            return Err(ReportError(format!(
                "heading for {} cannot contain a newline or HTML comment",
                json::py_str_repr(&key)
            )));
        }
        headings.insert(key, json::python_strip(&text).to_string());
    }
    Ok(headings)
}

fn heading<'a>(headings: &'a BTreeMap<String, String>, key: &str) -> &'a str {
    headings
        .get(key)
        .map(String::as_str)
        .unwrap_or_else(|| panic!("missing heading {key}"))
}

fn opt_stage_json(stage: Option<Stage>) -> String {
    json::quote_opt(stage.map(Stage::as_str))
}

fn opt_string_json(value: Option<&String>) -> String {
    json::quote_opt(value.map(String::as_str))
}

fn owner_action_json(action: Option<&crate::protocol::OwnerAction>) -> String {
    let Some(action) = action else {
        return "null".to_string();
    };
    let mut options = String::from("[");
    for (index, option) in action.options.iter().enumerate() {
        if index > 0 {
            options.push(',');
        }
        options.push_str(&json::quote(option));
    }
    options.push(']');
    format!(
        "[{},{},{},{},{},{}]",
        json::quote(&action.action_type),
        json::quote(&action.question),
        options,
        json::quote(&action.recommendation),
        json::quote(&action.impact),
        json::quote(&action.blocking)
    )
}

/// The canonical stable payload whose sha256 yields the marker's `run=` digest. Version
/// information (run_id, timestamp, summary, evidence) is deliberately absent: a re-run with the
/// same verdict must reuse the comment, a new head or verdict must not.
fn marker_payload(result: &ValidatedResult) -> String {
    let mut findings = String::from("[");
    for (index, finding) in result.findings.iter().enumerate() {
        if index > 0 {
            findings.push(',');
        }
        let file = json::quote_opt(finding.file.as_deref());
        let line = finding
            .line
            .map_or_else(|| "null".to_string(), |line| line.to_string());
        let _ = write!(
            findings,
            "[{},{},{},{},{},{}]",
            json::quote(&finding.id),
            json::quote(&finding.severity),
            file,
            line,
            json::quote(&finding.problem),
            json::quote(&finding.required_fix)
        );
    }
    findings.push(']');

    // Sort keys exactly like Python's `json.dumps(..., sort_keys=True)` would.
    let mut out = String::from("{");
    out.push_str("\"findings\":");
    out.push_str(&findings);
    out.push_str(",\"head_sha\":");
    out.push_str(&opt_string_json(result.head_sha.as_ref()));
    out.push_str(",\"next_stage\":");
    out.push_str(&opt_stage_json(result.next_stage));
    out.push_str(",\"owner_action\":");
    out.push_str(&owner_action_json(result.owner_action.as_ref()));
    out.push_str(",\"phase\":");
    out.push_str(&json::quote_opt(result.phase.map(Phase::as_str)));
    out.push_str(",\"plan_sha\":");
    out.push_str(&opt_string_json(result.plan_sha.as_ref()));
    out.push_str(",\"review\":");
    out.push_str(&opt_string_json(result.review.as_ref()));
    out.push_str(",\"risk\":");
    out.push_str(&json::quote_opt(result.risk.map(Risk::as_str)));
    out.push_str(",\"role\":");
    out.push_str(&json::quote(result.role.as_str()));
    out.push_str(",\"status\":");
    out.push_str(&json::quote(result.status.as_str()));
    out.push('}');
    out
}

/// The agent marker placed first in every comment; `run=` is a deterministic 12-hex digest.
pub(crate) fn marker_for(role: Role, phase: Option<Phase>, result: &ValidatedResult) -> String {
    let payload = marker_payload(result);
    let digest = Sha256::digest(payload.as_bytes());
    let digest = format!("{digest:x}");
    let phase_part = if role == Role::Reviewer {
        match phase {
            Some(phase) => format!(" phase={}", phase.as_str()),
            None => String::new(),
        }
    } else {
        String::new()
    };
    format!(
        "<!-- agent:{}{phase_part} run={} -->",
        role.as_str(),
        &digest[..12]
    )
}

/// The machine-readable gate marker, written only by the role that owns that gate.
pub(crate) fn gate_marker(
    role: Role,
    phase: Option<Phase>,
    result: &ValidatedResult,
) -> Option<String> {
    let gate = |kind: GateKind, verdict: String, suffix: String| {
        Some(format!(
            "<!-- crafty:gate {} verdict={verdict} {suffix} -->",
            kind.as_str()
        ))
    };
    match (role, phase) {
        (Role::Reviewer, Some(Phase::Plan)) if result.status == Status::Pass => gate(
            GateKind::PlanReview,
            "pass".to_string(),
            format!("plan-sha={}", result.plan_sha.as_deref().unwrap_or("")),
        ),
        (Role::Reviewer, Some(Phase::Plan)) if result.status == Status::Fail => gate(
            GateKind::PlanReview,
            "fail".to_string(),
            format!("plan-sha={}", result.plan_sha.as_deref().unwrap_or("")),
        ),
        (Role::Reviewer, Some(Phase::Code)) => {
            let review = result.review.as_deref().unwrap_or("");
            if review == "approve" || review == "request-changes" {
                gate(
                    GateKind::CodeReview,
                    review.to_string(),
                    format!("head={}", result.head_sha.as_deref().unwrap_or("")),
                )
            } else {
                None
            }
        }
        (Role::Verifier, _) if result.status == Status::Pass => gate(
            GateKind::Verification,
            "pass".to_string(),
            format!("head={}", result.head_sha.as_deref().unwrap_or("")),
        ),
        (Role::Verifier, _) if result.status == Status::Fail => gate(
            GateKind::Verification,
            "fail".to_string(),
            format!("head={}", result.head_sha.as_deref().unwrap_or("")),
        ),
        _ => None,
    }
}

/// Which comment section a role/phase/status writes (design §5.2). `needs_owner` and `blocked`
/// always override the role section.
pub(crate) fn comment_section(role: Role, phase: Option<Phase>, status: Status) -> &'static str {
    match status {
        Status::NeedsOwner => "owner-action",
        Status::Blocked => "blocker",
        _ => match role {
            Role::Reviewer => {
                if phase == Some(Phase::Plan) {
                    "plan-review"
                } else {
                    "code-review"
                }
            }
            Role::Planner => "plan",
            Role::Implementer => "implementation",
            Role::Verifier => "verification",
            Role::Integrator => "integration",
            Role::Researcher => "research",
        },
    }
}

/// Escape protocol-marker injection from agent-written text.
pub(crate) fn sanitize_text(value: &str) -> String {
    value.replace("<!--", "&lt;!--")
}

/// Sanitize a Markdown table cell: pipes are escaped and newlines become `<br>`.
pub(crate) fn md_cell(value: &str) -> String {
    sanitize_text(value)
        .replace('|', "\\|")
        .replace('\n', "<br>")
}

/// Python `str.rstrip()`: trim the same whitespace set as [`json::python_isspace`].
fn python_rstrip(value: &str) -> &str {
    value.trim_end_matches(json::python_isspace)
}

/// Cap the comment at 60 KiB, truncating on a UTF-8 character boundary like Python's
/// `errors="ignore"` decode does.
pub(crate) fn cap_comment(text: &str, limit: usize) -> String {
    let encoded = text.as_bytes();
    if encoded.len() <= limit {
        return text.to_string();
    }
    let suffix = "\n\n… (truncated)\n";
    let keep = limit.saturating_sub(suffix.len());
    let mut prefix = Vec::new();
    prefix.extend_from_slice(&encoded[..keep]);
    let truncated = match String::from_utf8(prefix) {
        Ok(text) => text,
        Err(error) => {
            let valid = error.utf8_error().valid_up_to();
            // `valid` is a boundary of the valid prefix; the slice below cannot panic.
            let bytes = std::str::from_utf8(&error.into_bytes()[..valid])
                .map(str::to_string)
                .unwrap_or_default();
            bytes
        }
    };
    format!("{truncated}{suffix}")
}

fn findings_location(finding: &crate::report::validate::Finding) -> String {
    let mut location = finding.file.clone().unwrap_or_default();
    if let Some(line) = finding.line {
        location = if location.is_empty() {
            line.to_string()
        } else {
            format!("{location}:{line}")
        };
    }
    location
}

fn owner_action_lines(
    lines: &mut Vec<String>,
    headings: &BTreeMap<String, String>,
    action: &crate::protocol::OwnerAction,
    add_section_heading: bool,
) {
    if add_section_heading {
        lines.push(format!("### {}", heading(headings, "owner-action")));
    }
    lines.push(format!(
        "**{}:** {}",
        heading(headings, "type"),
        action.action_type
    ));
    lines.push(format!(
        "**{}:** {}",
        heading(headings, "question"),
        sanitize_text(&action.question)
    ));
    if !action.options.is_empty() {
        let options: Vec<String> = action
            .options
            .iter()
            .map(|option| sanitize_text(option))
            .collect();
        lines.push(format!(
            "**{}:** {}",
            heading(headings, "options"),
            options.join(" / ")
        ));
    }
    lines.push(format!(
        "**{}:** {}",
        heading(headings, "recommendation"),
        sanitize_text(&action.recommendation)
    ));
    lines.push(format!(
        "**{}:** {}",
        heading(headings, "impact"),
        sanitize_text(&action.impact)
    ));
    lines.push(format!(
        "**{}:** {}",
        heading(headings, "blocking"),
        sanitize_text(&action.blocking)
    ));
    lines.push(String::new());
}

/// Render the full comment: agent marker, section marker, optional risk/gate markers, the role
/// section heading with the summary, then evidence/findings/review/owner-action blocks.
pub(crate) fn render_comment(
    role: Role,
    phase: Option<Phase>,
    result: &ValidatedResult,
    marker: &str,
    headings: &BTreeMap<String, String>,
) -> String {
    let section = comment_section(role, phase, result.status);
    let gate = gate_marker(role, phase, result);
    let mut lines = vec![
        marker.to_string(),
        format!("<!-- crafty:section {section} -->"),
    ];
    if result.risk == Some(Risk::High) {
        lines.push("<!-- crafty:risk level=high -->".to_string());
    }
    if let Some(gate) = gate {
        lines.push(gate);
    }
    lines.push(format!(
        "## {} — {}",
        heading(headings, section),
        result.status.as_str()
    ));
    lines.push(String::new());
    lines.push(sanitize_text(&result.summary));
    lines.push(String::new());

    if !result.evidence.is_empty() {
        lines.push(format!("### {}", heading(headings, "evidence")));
        for item in &result.evidence {
            lines.push(format!("- {}", sanitize_text(item)));
        }
        lines.push(String::new());
    }

    if result.findings.is_empty() {
        lines.push(heading(headings, "no-findings").to_string());
        lines.push(String::new());
    } else {
        lines.push(format!("### {}", heading(headings, "findings")));
        lines.push(format!(
            "| {} | {} | {} | {} | {} |",
            md_cell(heading(headings, "id")),
            md_cell(heading(headings, "severity")),
            md_cell(heading(headings, "location")),
            md_cell(heading(headings, "problem-col")),
            md_cell(heading(headings, "required-fix"))
        ));
        lines.push("|---|---|---|---|---|".to_string());
        for finding in &result.findings {
            lines.push(format!(
                "| {} | {} | {} | {} | {} |",
                md_cell(&finding.id),
                md_cell(&finding.severity),
                md_cell(&findings_location(finding)),
                md_cell(&finding.problem),
                md_cell(&finding.required_fix)
            ));
        }
        lines.push(String::new());
    }

    if let Some(review) = &result.review {
        lines.push(format!("**{}:** {review}", heading(headings, "review")));
        lines.push(String::new());
    }

    if let Some(action) = &result.owner_action {
        owner_action_lines(&mut lines, headings, action, section != "owner-action");
    }

    let joined = lines.join("\n");
    cap_comment(&format!("{}\n", python_rstrip(&joined)), 60 * 1024)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::target::Kind;
    use crate::report::validate::{parse_result_json, validate_result};

    fn sample_target(kind: Kind) -> crate::report::target::Target {
        crate::report::target::Target {
            host: crate::report::target::Host::Github,
            repo: "owner/repo".to_string(),
            number: 12,
            kind,
            url: None,
        }
    }

    fn sample(role: Role, phase: Option<Phase>, raw: &str, kind: Kind) -> ValidatedResult {
        let data = parse_result_json(raw).expect("valid JSON");
        validate_result(role, phase, &data, &sample_target(kind)).expect("valid result")
    }

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

    #[test]
    fn marker_digests_match_the_python_tool() {
        let cases = [
            (
                Role::Planner,
                None,
                r#"{"status":"pass","summary":"Plan written: two files, one test module, no schema change.","next_stage":"planned","evidence":["read issue body -> acceptance is testable"]}"#,
                Kind::Issue,
                "<!-- agent:planner run=5fb3daca35b5 -->",
            ),
            (
                Role::Reviewer,
                Some(Phase::Plan),
                r#"{"status":"pass","summary":"Plan covers acceptance, failure path, and rollback.","next_stage":"ready","plan_sha":"a122b3646223","evidence":["checked Plan against Acceptance -> all items mapped"]}"#,
                Kind::Issue,
                "<!-- agent:reviewer phase=plan run=dbcc0ec77b69 -->",
            ),
            (
                Role::Reviewer,
                Some(Phase::Code),
                &format!(
                    r#"{{"status":"pass","summary":"Review approved: design and docs match.","next_stage":"verifying","review":"approve","head_sha":"{HEAD}"}}"#
                ),
                Kind::Pr,
                "<!-- agent:reviewer phase=code run=dcafdda9d8fc -->",
            ),
            (
                Role::Implementer,
                None,
                r#"{"status":"needs_owner","summary":"Implementation needs a dependency decision before coding.","risk":"high","owner_action":{"type":"approval","question":"Add a new runtime dependency, or implement without it?","options":["add dependency","implement locally"],"recommendation":"implement locally; the dependency is only used once","impact":"Blocked until decided; no code pushed.","blocking":"stage:building / implementation start"}}"#,
                Kind::Issue,
                "<!-- agent:implementer run=9d809ab54256 -->",
            ),
            (
                Role::Verifier,
                None,
                &format!(
                    r#"{{"status":"pass","summary":"Independent test reproduces Acceptance; no source changes by verifier.","next_stage":"verifying","head_sha":"{HEAD}","evidence":["pytest tests/test_error_path.py -> 2 passed"]}}"#
                ),
                Kind::Pr,
                "<!-- agent:verifier run=e8a8ea80ceaf -->",
            ),
        ];
        for (role, phase, raw, kind, expected) in cases {
            let result = sample(role, phase, raw, kind);
            assert_eq!(marker_for(role, phase, &result), expected);
        }
    }

    #[test]
    fn marker_ignores_summary_evidence_run_id_and_timestamp() {
        let base = r#"{"status":"pass","summary":"same","next_stage":"planned","evidence":["x"]}"#;
        let mutated = r#"{"status":"pass","summary":"different","next_stage":"planned","evidence":["y","z"],"run_id":"another-run","timestamp":"2026-01-01T00:00:00Z"}"#;
        let base = sample(Role::Planner, None, base, Kind::Issue);
        let mutated = sample(Role::Planner, None, mutated, Kind::Issue);
        assert_eq!(
            marker_for(Role::Planner, None, &base),
            marker_for(Role::Planner, None, &mutated)
        );
        assert!(marker_for(Role::Planner, None, &base).contains("run="));
    }

    #[test]
    fn marker_changes_for_new_verdict_head_or_owner_question() {
        let plan_pass = sample(
            Role::Reviewer,
            Some(Phase::Plan),
            r#"{"status":"pass","summary":"s","next_stage":"ready","plan_sha":"aaaaaaaaaaaa"}"#,
            Kind::Issue,
        );
        let plan_fail = sample(
            Role::Reviewer,
            Some(Phase::Plan),
            r#"{"status":"fail","summary":"s","next_stage":"planned","plan_sha":"aaaaaaaaaaaa","findings":[{"id":"P1","severity":"high","problem":"p","required_fix":"f"}]}"#,
            Kind::Issue,
        );
        assert_ne!(
            marker_for(Role::Reviewer, Some(Phase::Plan), &plan_pass),
            marker_for(Role::Reviewer, Some(Phase::Plan), &plan_fail)
        );
        let head = format!(
            r#"{{"status":"pass","summary":"s","next_stage":"verifying","review":"approve","head_sha":"{HEAD}"}}"#
        );
        let other_head = format!(
            r#"{{"status":"pass","summary":"s","next_stage":"verifying","review":"approve","head_sha":"{}"}}"#,
            "f".repeat(40)
        );
        let result = sample(Role::Reviewer, Some(Phase::Code), &head, Kind::Pr);
        let changed = sample(Role::Reviewer, Some(Phase::Code), &other_head, Kind::Pr);
        assert_ne!(
            marker_for(Role::Reviewer, Some(Phase::Code), &result),
            marker_for(Role::Reviewer, Some(Phase::Code), &changed)
        );
        let owner_a = sample(
            Role::Implementer,
            None,
            r#"{"status":"needs_owner","summary":"s","owner_action":{"type":"info","question":"A?","recommendation":"r","impact":"i","blocking":"b"}}"#,
            Kind::Issue,
        );
        let owner_b = sample(
            Role::Implementer,
            None,
            r#"{"status":"needs_owner","summary":"s","owner_action":{"type":"info","question":"B?","recommendation":"r","impact":"i","blocking":"b"}}"#,
            Kind::Issue,
        );
        assert_ne!(
            marker_for(Role::Implementer, None, &owner_a),
            marker_for(Role::Implementer, None, &owner_b)
        );
    }

    #[test]
    fn gate_markers_are_bound_to_their_writers_and_evidence() {
        let plan_pass = sample(
            Role::Reviewer,
            Some(Phase::Plan),
            r#"{"status":"pass","summary":"s","next_stage":"ready","plan_sha":"a122b3646223"}"#,
            Kind::Issue,
        );
        assert_eq!(
            gate_marker(Role::Reviewer, Some(Phase::Plan), &plan_pass).as_deref(),
            Some("<!-- crafty:gate plan-review verdict=pass plan-sha=a122b3646223 -->")
        );
        let head = format!(
            r#"{{"status":"pass","summary":"s","next_stage":"verifying","review":"approve","head_sha":"{HEAD}"}}"#
        );
        let code = sample(Role::Reviewer, Some(Phase::Code), &head, Kind::Pr);
        assert_eq!(
            gate_marker(Role::Reviewer, Some(Phase::Code), &code).as_deref(),
            Some(
                "<!-- crafty:gate code-review verdict=approve head=0123456789abcdef0123456789abcdef01234567 -->"
            )
        );
        let comment_review = sample(
            Role::Reviewer,
            Some(Phase::Code),
            &format!(
                r#"{{"status":"pass","summary":"s","next_stage":"verifying","review":"comment","head_sha":"{HEAD}"}}"#
            ),
            Kind::Pr,
        );
        assert_eq!(
            gate_marker(Role::Reviewer, Some(Phase::Code), &comment_review),
            None
        );
        let verification = sample(
            Role::Verifier,
            None,
            &format!(
                r#"{{"status":"pass","summary":"s","next_stage":"verifying","head_sha":"{HEAD}"}}"#
            ),
            Kind::Pr,
        );
        assert_eq!(
            gate_marker(Role::Verifier, None, &verification).as_deref(),
            Some(
                "<!-- crafty:gate verification verdict=pass head=0123456789abcdef0123456789abcdef01234567 -->"
            )
        );
        // integrator and researcher never write gate markers, and merge-pending never appears.
        let integrator = sample(
            Role::Integrator,
            None,
            &format!(r#"{{"status":"pass","summary":"s","head_sha":"{HEAD}"}}"#),
            Kind::Pr,
        );
        assert_eq!(gate_marker(Role::Integrator, None, &integrator), None);
    }

    #[test]
    fn comment_sections_follow_role_phase_status() {
        assert_eq!(comment_section(Role::Planner, None, Status::Pass), "plan");
        assert_eq!(
            comment_section(Role::Reviewer, Some(Phase::Plan), Status::Pass),
            "plan-review"
        );
        assert_eq!(
            comment_section(Role::Reviewer, Some(Phase::Code), Status::Pass),
            "code-review"
        );
        assert_eq!(
            comment_section(Role::Implementer, None, Status::Pass),
            "implementation"
        );
        assert_eq!(
            comment_section(Role::Verifier, None, Status::Pass),
            "verification"
        );
        assert_eq!(
            comment_section(Role::Integrator, None, Status::Pass),
            "integration"
        );
        assert_eq!(
            comment_section(Role::Researcher, None, Status::Pass),
            "research"
        );
        assert_eq!(
            comment_section(Role::Planner, None, Status::NeedsOwner),
            "owner-action"
        );
        assert_eq!(
            comment_section(Role::Planner, None, Status::Blocked),
            "blocker"
        );
    }

    #[test]
    fn sanitize_and_md_cell_escape_marker_injection() {
        assert_eq!(
            sanitize_text("ok <!-- crafty:section plan-review -->"),
            "ok &lt;!-- crafty:section plan-review -->"
        );
        assert_eq!(md_cell("a|b\nc"), "a\\|b<br>c");
        assert_eq!(md_cell("x<!--y"), "x&lt;!--y");
    }

    #[test]
    fn planner_comment_matches_python_golden() {
        let result = sample(
            Role::Planner,
            None,
            r#"{"status":"pass","summary":"Plan written: two files, one test module, no schema change.","next_stage":"planned","evidence":["read issue body -> acceptance is testable"]}"#,
            Kind::Issue,
        );
        let marker = marker_for(Role::Planner, None, &result);
        let headings = default_headings();
        assert_eq!(
            render_comment(Role::Planner, None, &result, &marker, &headings),
            "<!-- agent:planner run=5fb3daca35b5 -->\n\
             <!-- crafty:section plan -->\n\
             ## Plan — pass\n\
             \n\
             Plan written: two files, one test module, no schema change.\n\
             \n\
             ### Evidence\n\
             - read issue body -> acceptance is testable\n\
             \n\
             No findings.\n"
        );
    }

    #[test]
    fn plan_fail_comment_matches_python_golden() {
        let result = sample(
            Role::Reviewer,
            Some(Phase::Plan),
            r#"{"status":"fail","summary":"Plan does not say how the error path is tested.","next_stage":"planned","plan_sha":"a122b3646223","findings":[{"id":"P1","severity":"high","file":"issue body","problem":"No test for the failure path named in Acceptance.","required_fix":"Add the failing case and its expected exit code to ## Plan."}]}"#,
            Kind::Issue,
        );
        let marker = marker_for(Role::Reviewer, Some(Phase::Plan), &result);
        let headings = default_headings();
        assert_eq!(
            render_comment(Role::Reviewer, Some(Phase::Plan), &result, &marker, &headings),
            "<!-- agent:reviewer phase=plan run=8c9d537e6758 -->\n\
             <!-- crafty:section plan-review -->\n\
             <!-- crafty:gate plan-review verdict=fail plan-sha=a122b3646223 -->\n\
             ## Plan review — fail\n\
             \n\
             Plan does not say how the error path is tested.\n\
             \n\
             ### Findings\n\
             | ID | Severity | Location | Problem | Required fix |\n\
             |---|---|---|---|---|\n\
             | P1 | high | issue body | No test for the failure path named in Acceptance. | Add the failing case and its expected exit code to ## Plan. |\n"
        );
    }

    #[test]
    fn code_review_comment_matches_python_golden() {
        let result = sample(
            Role::Reviewer,
            Some(Phase::Code),
            &format!(
                r#"{{"status":"fail","summary":"Code review found a spec mismatch in the error message.","next_stage":"building","review":"request-changes","head_sha":"{HEAD}","findings":[{{"id":"C1","severity":"medium","file":"src/cli.py","line":42,"problem":"Message differs from docs/spec/cli.md.","required_fix":"Use the documented message."}}]}}"#
            ),
            Kind::Pr,
        );
        let marker = marker_for(Role::Reviewer, Some(Phase::Code), &result);
        let headings = default_headings();
        assert_eq!(
            render_comment(Role::Reviewer, Some(Phase::Code), &result, &marker, &headings),
            "<!-- agent:reviewer phase=code run=2636eaf054df -->\n\
             <!-- crafty:section code-review -->\n\
             <!-- crafty:gate code-review verdict=request-changes head=0123456789abcdef0123456789abcdef01234567 -->\n\
             ## Code review — fail\n\
             \n\
             Code review found a spec mismatch in the error message.\n\
             \n\
             ### Findings\n\
             | ID | Severity | Location | Problem | Required fix |\n\
             |---|---|---|---|---|\n\
             | C1 | medium | src/cli.py:42 | Message differs from docs/spec/cli.md. | Use the documented message. |\n\
             \n\
             **Review:** request-changes\n"
        );
    }

    #[test]
    fn owner_action_comment_matches_python_golden() {
        let result = sample(
            Role::Implementer,
            None,
            r#"{"status":"needs_owner","summary":"Implementation needs a dependency decision before coding.","risk":"high","owner_action":{"type":"approval","question":"Add a new runtime dependency, or implement without it?","options":["add dependency","implement locally"],"recommendation":"implement locally; the dependency is only used once","impact":"Blocked until decided; no code pushed.","blocking":"stage:building / implementation start"}}"#,
            Kind::Issue,
        );
        let marker = marker_for(Role::Implementer, None, &result);
        let headings = default_headings();
        assert_eq!(
            render_comment(Role::Implementer, None, &result, &marker, &headings),
            "<!-- agent:implementer run=9d809ab54256 -->\n\
             <!-- crafty:section owner-action -->\n\
             <!-- crafty:risk level=high -->\n\
             ## Owner action — needs_owner\n\
             \n\
             Implementation needs a dependency decision before coding.\n\
             \n\
             No findings.\n\
             \n\
             **Type:** approval\n\
             **Question:** Add a new runtime dependency, or implement without it?\n\
             **Options:** add dependency / implement locally\n\
             **Recommendation:** implement locally; the dependency is only used once\n\
             **Impact if delayed:** Blocked until decided; no code pushed.\n\
             **Blocking:** stage:building / implementation start\n"
        );
    }

    #[test]
    fn localized_headings_keep_markers_stable() {
        let result = sample(
            Role::Reviewer,
            Some(Phase::Plan),
            r#"{"status":"pass","summary":"ok","next_stage":"ready","plan_sha":"a122b3646223","evidence":["e"]}"#,
            Kind::Issue,
        );
        let marker = marker_for(Role::Reviewer, Some(Phase::Plan), &result);
        let mut headings = default_headings();
        for (key, value) in [
            ("plan-review", "方案评审"),
            ("evidence", "证据"),
            ("no-findings", "无发现。"),
        ] {
            headings.insert(key.to_string(), value.to_string());
        }
        let comment = render_comment(
            Role::Reviewer,
            Some(Phase::Plan),
            &result,
            &marker,
            &headings,
        );
        assert!(comment.starts_with("<!-- agent:reviewer phase=plan run="));
        assert!(comment.contains("<!-- crafty:section plan-review -->"));
        assert!(comment.contains("## 方案评审 — pass"));
        assert!(comment.contains("### 证据"));
        assert!(comment.contains("无发现。"));
        assert!(!comment.contains("## Plan review"));
    }

    #[test]
    fn headings_load_overrides_and_rejects_bad_input() {
        assert_eq!(
            load_headings(None).expect("defaults").get("plan"),
            Some(&"Plan".to_string())
        );
        assert_eq!(
            load_headings(Some(""))
                .expect("empty path means defaults")
                .get("plan"),
            Some(&"Plan".to_string())
        );
        let path = std::env::temp_dir().join(format!("crafty-headings-{}", std::process::id()));
        std::fs::write(
            &path,
            r#"{"plan":"方案","problem-col":"问题","no-findings":"无发现。"}"#,
        )
        .expect("write headings");
        let headings = load_headings(Some(path.to_str().expect("utf-8 path"))).expect("loaded");
        assert_eq!(headings.get("plan").map(String::as_str), Some("方案"));
        assert_eq!(
            headings.get("problem-col").map(String::as_str),
            Some("问题")
        );
        assert_eq!(
            headings.get("evidence").map(String::as_str),
            Some("Evidence")
        );
        std::fs::write(&path, "{bad json").expect("write bad headings");
        let error = load_headings(Some(path.to_str().expect("utf-8 path"))).expect_err("bad JSON");
        assert_eq!(
            error.0,
            "cannot load --headings: Expecting property name enclosed in double quotes: line 1 column 2 (char 1)"
        );
        std::fs::write(&path, "[]").expect("write list headings");
        assert_eq!(
            load_headings(Some(path.to_str().expect("utf-8 path")))
                .expect_err("list")
                .0,
            "--headings must be a JSON object"
        );
        std::fs::write(&path, r#"{"unknown":"x"}"#).expect("write unknown heading");
        assert_eq!(
            load_headings(Some(path.to_str().expect("utf-8 path")))
                .expect_err("unknown")
                .0,
            "unknown heading key in --headings: 'unknown'"
        );
        std::fs::write(&path, r#"{"plan":"  "}"#).expect("write empty heading");
        assert_eq!(
            load_headings(Some(path.to_str().expect("utf-8 path")))
                .expect_err("empty")
                .0,
            "heading for 'plan' must be a non-empty string"
        );
        std::fs::write(&path, r#"{"plan":"a\nb"}"#).expect("write newline heading");
        assert_eq!(
            load_headings(Some(path.to_str().expect("utf-8 path")))
                .expect_err("newline")
                .0,
            "heading for 'plan' cannot contain a newline or HTML comment"
        );
        let _ = std::fs::remove_file(&path);
        let missing = load_headings(Some("/no/such/headings.json")).expect_err("missing");
        assert_eq!(
            missing.0,
            "cannot load --headings: [Errno 2] No such file or directory: '/no/such/headings.json'"
        );
    }

    #[test]
    fn comment_cap_is_60kib_and_keeps_valid_utf8() {
        let short = "x".repeat(60 * 1024);
        assert_eq!(cap_comment(&short, 60 * 1024), short);
        let long = "a".repeat(60 * 1024 + 10);
        let capped = cap_comment(&long, 60 * 1024);
        assert_eq!(capped.len(), 60 * 1024);
        assert!(capped.ends_with("\n\n… (truncated)\n"));
        // Truncation lands inside a multi-byte character: the cut backs off to a boundary.
        let mut text = "a".repeat(60 * 1024 - 2);
        text.push('中');
        let capped = cap_comment(&text, 60 * 1024);
        assert!(capped.ends_with("\n\n… (truncated)\n"));
        let suffix = "\n\n… (truncated)\n";
        let body = capped.strip_suffix(suffix).expect("suffix");
        assert!(body.is_char_boundary(body.len()));
        assert!(std::str::from_utf8(body.as_bytes()).is_ok());
    }
}
