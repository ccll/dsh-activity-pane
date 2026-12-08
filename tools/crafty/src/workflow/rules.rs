//! Gate rules for `crafty workflow`: the Rust port of `workflow_check.py`'s rule section.
//!
//! Every rule below is a transcription of the Python functions with the same name, including the
//! order in which problems are appended (the differential harness compares the error lists and
//! their rendered messages byte for byte). The marker parsers hand-write the small Python regular
//! expressions (`GATE_RE`, `AGENT_RE`, `RISK_RE`, `APPROVAL_RE`) because the crate intentionally
//! has no regex dependency.
//!
//! Which regex porting decisions are deliberate:
//! - Markers are ASCII by construction; the parsers scan bytes and slice on ASCII boundaries.
//! - Python's `\d`/`\w` are Unicode-aware; issue links use ASCII digits here (`Fixes #12` on a real
//!   host always is ASCII). Unicode digits would need `int()` semantics Python accepts — contrived.
//! - `^\s*` in the PR-body/issue-link regexes can consume newlines in Python; the ports iterate
//!   line starts and skip Python whitespace, which matches for every line-oriented body.

use std::collections::BTreeMap;

use crate::protocol::{self, Hold, Stage};
use crate::pyjson::{py_str_repr, python_isspace};

use super::config::Config;

/// One normalized host comment. `created_at`/`id` drive the ordering rule: `(created_at, id)`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Comment {
    pub id: i64,
    pub author: String,
    pub created_at: String,
    pub body: String,
}

/// The issue/PR fields the rules read (`normalize_issue` in the Python tool).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub labels: Vec<String>,
    pub body: String,
}

/// A PR snapshot: [`Snapshot`] plus head/files/checks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PullSnapshot {
    pub labels: Vec<String>,
    pub body: String,
    pub head: String,
    pub files: Vec<String>,
    pub checks: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ObjectKind {
    Issue,
    Pr,
}

pub(crate) fn sorted_comments(comments: &[Comment]) -> Vec<&Comment> {
    let mut sorted: Vec<&Comment> = comments.iter().collect();
    sorted.sort_by_key(|comment| protocol::comment_order(&comment.created_at, comment.id));
    sorted
}

fn stage_of(labels: &[String]) -> Option<String> {
    labels
        .iter()
        .find(|label| label.starts_with("stage:"))
        .map(|label| label.strip_prefix("stage:").unwrap_or(label).to_string())
}

fn is_known_stage_label(label: &str) -> bool {
    label
        .strip_prefix("stage:")
        .is_some_and(|stage| Stage::parse(stage).is_some())
}

fn is_known_hold_label(label: &str) -> bool {
    label.strip_prefix("hold:").is_some_and(|hold| {
        [Hold::Info, Hold::Approval, Hold::Decision]
            .iter()
            .any(|known| known.as_str() == hold)
    })
}

// --------------------------------------------------------------------------- marker parsing

#[derive(Debug, Clone)]
pub(crate) struct GateMarker {
    pub(crate) name: String,
    pub(crate) attrs: Vec<(String, String)>,
}

/// `ATTR_RE.findall`: `([a-z-]+)=([^ ]+)`, non-overlapping, left to right.
fn parse_attrs(text: &str) -> Vec<(String, String)> {
    let bytes = text.as_bytes();
    let mut attrs = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        let is_key_start = bytes[index].is_ascii_lowercase() || bytes[index] == b'-';
        if !is_key_start {
            index += 1;
            continue;
        }
        let key_start = index;
        while index < bytes.len() && (bytes[index].is_ascii_lowercase() || bytes[index] == b'-') {
            index += 1;
        }
        if index < bytes.len() && bytes[index] == b'=' {
            let value_start = index + 1;
            let mut value_end = value_start;
            while value_end < bytes.len() && bytes[value_end] != b' ' {
                value_end += 1;
            }
            if value_end > value_start {
                attrs.push((
                    text[key_start..index].to_string(),
                    text[value_start..value_end].to_string(),
                ));
                index = value_end;
                continue;
            }
        }
        index = key_start + 1;
    }
    attrs
}

fn attr<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .rev()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

/// `GATE_RE.finditer`: `<!-- crafty:gate ([a-z-]+) ([^>]*?) -->`.
pub(crate) fn gate_markers(body: &str) -> Vec<GateMarker> {
    const PREFIX: &str = "<!-- crafty:gate ";
    let mut markers = Vec::new();
    let mut search = 0;
    while let Some(offset) = body[search..].find(PREFIX) {
        let absolute = search + offset;
        let rest = &body[absolute + PREFIX.len()..];
        if let Some((marker, consumed)) = parse_gate_marker(rest) {
            markers.push(marker);
            search = absolute + PREFIX.len() + consumed;
        } else {
            search = absolute + 1;
        }
    }
    markers
}

fn parse_gate_marker(rest: &str) -> Option<(GateMarker, usize)> {
    let bytes = rest.as_bytes();
    let mut name_len = 0;
    while name_len < bytes.len()
        && (bytes[name_len].is_ascii_lowercase() || bytes[name_len] == b'-')
    {
        name_len += 1;
    }
    if name_len == 0 || bytes.get(name_len) != Some(&b' ') {
        return None;
    }
    let content_start = name_len + 1;
    let close = content_start + rest[content_start..].find('>')?;
    if close < content_start + 3 || &rest[close - 3..=close] != " -->" {
        return None;
    }
    let attrs_text = &rest[content_start..close - 3];
    Some((
        GateMarker {
            name: rest[..name_len].to_string(),
            attrs: parse_attrs(attrs_text),
        },
        close + 1,
    ))
}

/// The latest gate with this name: `latest_gate` in the Python tool.
pub(crate) fn find_gate<'a>(
    comments: &'a [Comment],
    name: &str,
) -> Option<(&'a Comment, Vec<(String, String)>)> {
    let mut found = None;
    for comment in sorted_comments(comments) {
        for marker in gate_markers(&comment.body) {
            if marker.name == name {
                found = Some((comment, marker.attrs));
            }
        }
    }
    found
}

/// `AGENT_RE.search`: `<!-- agent:([a-z-]+)(?: phase=([a-z-]+))?(?: run=[^ ]+)? -->`.
pub(crate) fn agent_of(body: &str) -> Option<(String, Option<String>)> {
    const PREFIX: &str = "<!-- agent:";
    let mut search = 0;
    while let Some(offset) = body[search..].find(PREFIX) {
        let absolute = search + offset;
        if let Some(agent) = parse_agent_marker(&body[absolute + PREFIX.len()..]) {
            return Some(agent);
        }
        search = absolute + 1;
    }
    None
}

fn parse_agent_marker(text: &str) -> Option<(String, Option<String>)> {
    let bytes = text.as_bytes();
    let mut name_len = 0;
    while name_len < bytes.len()
        && (bytes[name_len].is_ascii_lowercase() || bytes[name_len] == b'-')
    {
        name_len += 1;
    }
    if name_len == 0 {
        return None;
    }
    let name = text[..name_len].to_string();
    let mut rest = &text[name_len..];
    if rest.starts_with(" -->") {
        return Some((name, None));
    }
    let mut phase: Option<String> = None;
    if let Some(after_phase) = rest.strip_prefix(" phase=") {
        let mut phase_len = 0;
        let phase_bytes = after_phase.as_bytes();
        while phase_len < phase_bytes.len()
            && (phase_bytes[phase_len].is_ascii_lowercase() || phase_bytes[phase_len] == b'-')
        {
            phase_len += 1;
        }
        if phase_len == 0 {
            return None;
        }
        phase = Some(after_phase[..phase_len].to_string());
        rest = &after_phase[phase_len..];
    }
    if let Some(run_tail) = rest.strip_prefix(" run=") {
        let mut run_len = 0;
        while run_len < run_tail.len() && run_tail.as_bytes()[run_len] != b' ' {
            run_len += 1;
        }
        if run_len == 0 || !run_tail[run_len..].starts_with(" -->") {
            return None;
        }
        return Some((name, phase));
    }
    if rest.starts_with(" -->") {
        return Some((name, phase));
    }
    None
}

/// `RISK_RE.finditer`: `<!-- crafty:risk level=(low|medium|high)(?: head=([0-9a-f]{40}))? -->`.
fn risk_markers(body: &str) -> Vec<(&'static str, Option<String>)> {
    const PREFIX: &str = "<!-- crafty:risk level=";
    let mut markers = Vec::new();
    let mut search = 0;
    while let Some(offset) = body[search..].find(PREFIX) {
        let absolute = search + offset;
        let rest = &body[absolute + PREFIX.len()..];
        if let Some((marker, consumed)) = parse_risk_marker(rest) {
            markers.push(marker);
            search = absolute + PREFIX.len() + consumed;
        } else {
            search = absolute + 1;
        }
    }
    markers
}

fn parse_risk_marker(rest: &str) -> Option<((&'static str, Option<String>), usize)> {
    let level = if rest.starts_with("medium") {
        "medium"
    } else if rest.starts_with("high") {
        "high"
    } else if rest.starts_with("low") {
        "low"
    } else {
        return None;
    };
    let after = &rest[level.len()..];
    if after.starts_with(" -->") {
        return Some(((level, None), level.len() + 4));
    }
    let head_rest = after.strip_prefix(" head=")?;
    if head_rest.len() < 44 {
        return None;
    }
    let head = &head_rest[..40];
    if !head
        .bytes()
        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return None;
    }
    if !head_rest[40..].starts_with(" -->") {
        return None;
    }
    Some(((level, Some(head.to_string())), level.len() + 6 + 40 + 4))
}

/// `APPROVAL_RE.finditer`: `<!-- crafty:approval head=([0-9a-f]{40}) by=owner -->`.
pub(crate) fn approval_heads(body: &str) -> Vec<String> {
    const PREFIX: &str = "<!-- crafty:approval head=";
    let mut heads = Vec::new();
    let mut search = 0;
    while let Some(offset) = body[search..].find(PREFIX) {
        let absolute = search + offset;
        let rest = &body[absolute + PREFIX.len()..];
        if rest.len() >= 40 + " by=owner -->".len() {
            let head = &rest[..40];
            if head
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                && rest[40..].starts_with(" by=owner -->")
            {
                heads.push(head.to_string());
                search = absolute + PREFIX.len() + 40 + " by=owner -->".len();
                continue;
            }
        }
        search = absolute + 1;
    }
    heads
}

// --------------------------------------------------------------------------- rule helpers

pub(crate) fn plan_digest(plan_text: &str) -> String {
    protocol::plan_digest(plan_text)
}

pub(crate) fn risk_level(comments: &[Comment], head: Option<&str>) -> &'static str {
    let mut level = "low";
    for comment in sorted_comments(comments) {
        for (marker_level, marker_head) in risk_markers(&comment.body) {
            if let (Some(head), Some(marker_head)) = (head, marker_head.as_deref()) {
                if marker_head != head {
                    continue;
                }
            }
            if marker_level == "high" {
                level = "high";
            }
        }
    }
    level
}

pub(crate) fn path_is_high(path: &str, high_paths: &[String]) -> bool {
    for prefix in high_paths {
        let normalized = prefix.trim_end_matches('/');
        let normalized = normalized.strip_suffix("/**").unwrap_or(normalized);
        if !normalized.is_empty() && path.starts_with(normalized) {
            return true;
        }
    }
    false
}

fn gate_error(comment: &Comment, role: &str, phase: Option<&str>) -> Option<String> {
    let Some((agent_role, agent_phase)) = agent_of(&comment.body) else {
        return Some("missing agent marker".to_string());
    };
    if agent_role != role || (phase.is_some() && agent_phase.as_deref() != phase) {
        let rendered_phase = match &agent_phase {
            Some(value) => value.clone(),
            None => "None".to_string(),
        };
        return Some(format!(
            "agent marker is {agent_role}/{rendered_phase}, expected {role}/{}",
            phase.unwrap_or("*")
        ));
    }
    None
}

pub(crate) fn label_errors(
    labels: &[String],
    object_kind: ObjectKind,
    stage: Option<&str>,
) -> Vec<String> {
    let mut problems = Vec::new();
    let stages: Vec<&String> = labels
        .iter()
        .filter(|label| label.starts_with("stage:"))
        .collect();
    let holds: Vec<&String> = labels
        .iter()
        .filter(|label| label.starts_with("hold:"))
        .collect();
    if matches!(object_kind, ObjectKind::Issue | ObjectKind::Pr) && stages.is_empty() {
        problems.push("missing exactly one stage:* label".to_string());
    }
    if stages.len() > 1 {
        problems.push("more than one stage:* label".to_string());
    }
    if holds.len() > 1 {
        problems.push("more than one hold:* label".to_string());
    }
    if let Some(first) = stages.first() {
        if !is_known_stage_label(first) {
            problems.push(format!("unknown stage label {}", py_str_repr(first)));
        }
    }
    if let Some(stage) = stage {
        if Stage::parse(stage).is_none() {
            problems.push(format!("invalid target stage {}", py_str_repr(stage)));
        }
    }
    for label in &holds {
        if !is_known_hold_label(label) {
            problems.push(format!("unknown hold label {}", py_str_repr(label)));
        }
    }
    if !holds.is_empty() && !labels.iter().any(|label| label == "needs-owner") {
        problems.push("hold:* requires needs-owner".to_string());
    }
    if labels.iter().any(|label| label == "needs-owner") && holds.is_empty() {
        problems.push("needs-owner requires a hold:* label".to_string());
    }
    if let Some(stage) = stage {
        if stage == "done" || stage == "merge-pending" {
            let expected = format!("stage:{stage}");
            if labels.iter().any(|label| {
                (label.starts_with("hold:") || label.starts_with("stage:")) && *label != expected
            }) {
                problems.push("terminal object carries another stage/hold".to_string());
            }
            if labels
                .iter()
                .any(|label| label == "needs-owner" || label == "blocked" || label == "paused")
            {
                problems.push("terminal object carries a hold/owner label".to_string());
            }
        }
    }
    problems
}

/// Python `(?im)^\s*(?:[-*]\s*)?{literal}` search, used for the required PR-body lines.
fn has_body_line_prefix(body: &str, required: &str) -> bool {
    let mut starts = vec![0usize];
    for (index, byte) in body.bytes().enumerate() {
        if byte == b'\n' {
            starts.push(index + 1);
        }
    }
    for start in starts {
        let mut index = skip_python_whitespace(body, start);
        if let Some(character) = body[index..].chars().next() {
            if character == '-' || character == '*' {
                index = skip_python_whitespace(body, index + character.len_utf8());
            }
        }
        let rest = &body[index..];
        if starts_with_ascii_case_insensitive(rest, required) {
            return true;
        }
    }
    false
}

pub(crate) fn skip_python_whitespace(text: &str, mut index: usize) -> usize {
    while index < text.len() {
        let character = text[index..]
            .chars()
            .next()
            .expect("index is on a boundary");
        if !python_isspace(character) {
            break;
        }
        index += character.len_utf8();
    }
    index
}

pub(crate) fn starts_with_ascii_case_insensitive(text: &str, prefix: &str) -> bool {
    let mut text_chars = text.chars();
    for expected in prefix.chars() {
        let Some(actual) = text_chars.next() else {
            return false;
        };
        if !actual.eq_ignore_ascii_case(&expected) {
            return false;
        }
    }
    true
}

/// Python `(?im)^\s*(?:Fixes|Closes)\s+#(\d+)\b` search.
pub(crate) fn linked_issue_number(body: &str) -> Option<i64> {
    let mut starts = vec![0usize];
    for (index, byte) in body.bytes().enumerate() {
        if byte == b'\n' {
            starts.push(index + 1);
        }
    }
    for start in starts {
        let mut index = skip_python_whitespace(body, start);
        let rest = &body[index..];
        let keyword_len = if starts_with_ascii_case_insensitive(rest, "Fixes") {
            "Fixes".len()
        } else if starts_with_ascii_case_insensitive(rest, "Closes") {
            "Closes".len()
        } else {
            continue;
        };
        index += keyword_len;
        let whitespace = skip_python_whitespace(body, index);
        if whitespace == index {
            continue;
        }
        index = whitespace;
        if !body[index..].starts_with('#') {
            continue;
        }
        index += 1;
        let digit_start = index;
        while index < body.len() && body.as_bytes()[index].is_ascii_digit() {
            index += 1;
        }
        if index == digit_start {
            continue;
        }
        let digits = &body[digit_start..index];
        // Python `\b`: the next character must not be a word character.
        let boundary_ok = match body[index..].chars().next() {
            None => true,
            Some(character) => !(character.is_alphanumeric() || character == '_'),
        };
        if !boundary_ok {
            continue;
        }
        if let Ok(number) = digits.parse::<i64>() {
            return Some(number);
        }
    }
    None
}

// --------------------------------------------------------------------------- gates

pub(crate) fn latest_planner_plan(comments: &[Comment]) -> Option<String> {
    let mut found = None;
    for comment in sorted_comments(comments) {
        let Some((role, _phase)) = agent_of(&comment.body) else {
            continue;
        };
        if role != "planner" {
            continue;
        }
        if comment.body.contains(protocol::PLAN_SECTION_MARKER) {
            found = Some(comment.body.clone());
        }
    }
    found
}

pub(crate) fn check_plan_gate(comments: &[Comment], plan_text: Option<&str>) -> Vec<String> {
    let mut problems = Vec::new();
    let Some(plan_text) = plan_text else {
        return vec!["missing planner plan comment".to_string()];
    };
    if !plan_text.contains(protocol::PLAN_SECTION_MARKER) {
        problems.push("planner comment has no plan section".to_string());
    }
    let Some((comment, attrs)) = find_gate(comments, "plan-review") else {
        problems.push("missing plan-review gate".to_string());
        return problems;
    };
    if let Some(auth) = gate_error(comment, "reviewer", Some("plan")) {
        problems.push(format!("plan-review {auth}"));
    }
    if attr(&attrs, "verdict") != Some("pass") {
        problems.push("latest plan-review is not pass".to_string());
    }
    if attr(&attrs, "plan-sha") != Some(plan_digest(plan_text).as_str()) {
        problems.push("plan-sha does not match the latest planner plan comment".to_string());
    }
    problems
}

// Mirrors `workflow_check.py::merge_gate` one parameter at a time (labels, linked-issue labels,
// checks, files, online-ness), which keeps the transcription reviewable; grouping the inputs into
// a struct would hide that the Python function takes the same eight facts.
#[allow(clippy::too_many_arguments)]
pub(crate) fn merge_gate(
    comments: &[Comment],
    head: &str,
    cfg: &Config,
    labels: &[String],
    issue_labels: Option<&[String]>,
    checks: Option<&BTreeMap<String, String>>,
    files: Option<&[String]>,
    require_online: bool,
) -> Vec<String> {
    let owners = &cfg.owners;
    let mut problems = Vec::new();
    let mut all_labels = labels.to_vec();
    if let Some(issue_labels) = issue_labels {
        all_labels.extend(issue_labels.iter().cloned());
    }
    for (gate, role, phase, expected) in [
        ("code-review", "reviewer", Some("code"), "approve"),
        ("verification", "verifier", None, "pass"),
    ] {
        let Some((comment, attrs)) = find_gate(comments, gate) else {
            problems.push(format!("missing {gate} gate"));
            continue;
        };
        if let Some(auth) = gate_error(comment, role, phase) {
            problems.push(format!("{gate} {auth}"));
        }
        if attr(&attrs, "verdict") != Some(expected) {
            problems.push(format!("latest {gate} is not {expected}"));
        }
        if attr(&attrs, "head") != Some(head) {
            problems.push(format!("{gate} is not bound to the current head"));
        }
    }
    if all_labels.iter().any(|label| label.starts_with("hold:")) {
        problems.push("hold label present".to_string());
    }
    if all_labels
        .iter()
        .any(|label| label == "blocked" || label == "paused" || label == "needs-owner")
    {
        problems.push("blocked/paused/needs-owner label present".to_string());
    }
    let declared = risk_level(comments, Some(head));
    let path_high = files
        .map(|files| files.iter().any(|path| path_is_high(path, &cfg.high_paths)))
        .unwrap_or(false);
    if path_high && declared != "high" {
        problems.push(
            "changed path matches risk.high_paths but the implementer did not declare risk=high"
                .to_string(),
        );
    }
    let high = declared == "high" || path_high;
    if high {
        let mut found: Option<&Comment> = None;
        for comment in sorted_comments(comments) {
            for approval_head in approval_heads(&comment.body) {
                if approval_head == head {
                    found = Some(comment);
                }
            }
        }
        match found {
            None => problems.push(
                "high risk without a crafty:approval marker for the current head".to_string(),
            ),
            Some(comment) => {
                if !owners.contains(&comment.author) {
                    problems.push("crafty:approval author is not in workflow.owners".to_string());
                }
            }
        }
    }
    if require_online {
        let checks_available = checks.is_some_and(|checks| !checks.is_empty());
        if !checks_available {
            problems.push("required checks were not fetched".to_string());
        }
        let required = if cfg.required_checks.is_empty() {
            vec!["ci".to_string()]
        } else {
            cfg.required_checks.clone()
        };
        for name in &required {
            let state = checks.and_then(|checks| checks.get(name));
            match state {
                None => problems.push(format!(
                    "required check {} has not reported",
                    py_str_repr(name)
                )),
                Some(state) => {
                    // Only `success` is green. A `skipped`/`neutral` required check means the lane
                    // did not run (a path filter, a gate label, a docs-only PR), so accepting it
                    // would let an unreported lane pass the merge gate; the message names the way
                    // out instead of only the state.
                    if state != "success" {
                        if matches!(state.as_str(), "neutral" | "skipped") {
                            problems.push(format!(
                                "required check {} is {state}: only success counts as green; make the aggregate ci the required context or make the lane run",
                                py_str_repr(name)
                            ));
                        } else {
                            problems
                                .push(format!("required check {} is {state}", py_str_repr(name)));
                        }
                    }
                }
            }
        }
    }
    problems
}

pub(crate) fn merge_advance_errors(
    pr: &PullSnapshot,
    comments: &[Comment],
    cfg: &Config,
    issue: Option<&Snapshot>,
) -> Vec<String> {
    let labels = &pr.labels;
    let stage = stage_of(labels);
    if stage.as_deref() != Some("verifying") {
        let rendered = match stage.as_deref() {
            Some(stage) if !stage.is_empty() => stage,
            _ => "no stage",
        };
        return vec![format!(
            "--advance requires the PR to be in stage:verifying (found {rendered})"
        )];
    }
    if issue.is_none() {
        return vec![
            "PR has no linked closing issue (`Fixes #<n>`); Merge gate needs its labels"
                .to_string(),
        ];
    }
    let head = pr.head.as_str();
    if !is_40_hex(head) {
        return vec!["PR head is not a 40-hex SHA".to_string()];
    }
    merge_gate(
        comments,
        head,
        cfg,
        labels,
        issue.map(|issue| issue.labels.as_slice()),
        pr.checks.as_ref(),
        Some(pr.files.as_slice()),
        true,
    )
}

pub(crate) fn integration_problems(comments: &[Comment], head: &str, _cfg: &Config) -> Vec<String> {
    let Some((comment, attrs)) = find_gate(comments, "integration") else {
        return vec!["stage:merge-pending without an integration marker".to_string()];
    };
    if let Some(auth) = gate_error(comment, "checker", None) {
        return vec![format!("integration {auth}")];
    }
    if attr(&attrs, "verdict") != Some("pass") {
        return vec!["integration marker is not pass".to_string()];
    }
    if attr(&attrs, "head") != Some(head) {
        return vec!["integration marker is not bound to the current head".to_string()];
    }
    Vec::new()
}

pub(crate) fn issue_errors(issue: &Snapshot, comments: &[Comment], cfg: &Config) -> Vec<String> {
    let labels = &issue.labels;
    let stage = stage_of(labels);
    let mut problems = label_errors(labels, ObjectKind::Issue, stage.as_deref());
    let body = &issue.body;
    if stage.as_deref() == Some("ready") {
        if !body.contains("<!-- crafty:section acceptance -->") {
            problems.push("stage:ready issue has no acceptance section".to_string());
        }
        match latest_planner_plan(comments) {
            None => problems.push("stage:ready issue has no planner plan comment".to_string()),
            Some(plan) => problems.extend(check_plan_gate(comments, Some(&plan))),
        }
    }
    for label in labels {
        if label.starts_with("hold:") {
            let owner_action_in_comments = comments.iter().any(|comment| {
                comment
                    .body
                    .contains("<!-- crafty:section owner-action -->")
            });
            if !body.contains("<!-- crafty:section owner-action -->") && !owner_action_in_comments {
                problems.push(format!("{label} has no owner-action section"));
            }
        }
        if label == "blocked" && !body.contains("<!-- crafty:section blocker -->") {
            problems.push("blocked has no blocker section".to_string());
        }
        if label == "paused"
            && !comments
                .iter()
                .any(|comment| cfg.owners.contains(&comment.author))
        {
            problems.push("paused requires an owner comment".to_string());
        }
    }
    problems
}

pub(crate) fn pr_errors(
    pr: &PullSnapshot,
    comments: &[Comment],
    cfg: &Config,
    issue: Option<&Snapshot>,
    online: bool,
) -> Vec<String> {
    let labels = &pr.labels;
    let stage = stage_of(labels);
    let mut problems = label_errors(labels, ObjectKind::Pr, stage.as_deref());
    let body = &pr.body;
    for required in [
        "Fixes",
        "Spec change:",
        "Evidence:",
        "Spec:",
        "Gate change:",
        "Changes a default:",
    ] {
        if !has_body_line_prefix(body, required) {
            problems.push(format!("PR body missing {}", py_str_repr(required)));
        }
    }
    for section in ["spec", "plan", "evidence"] {
        if !body.contains(&format!("<!-- crafty:section {section} -->")) {
            problems.push(format!("PR body missing {} section", py_str_repr(section)));
        }
    }
    if stage.as_deref() == Some("merge-pending") {
        let head = pr.head.clone();
        if issue.is_none() {
            problems.push(
                "stage:merge-pending requires a linked closing issue (`Fixes #<n>`)".to_string(),
            );
        }
        problems.extend(integration_problems(comments, &head, cfg));
        let checks = if online { pr.checks.as_ref() } else { None };
        problems.extend(merge_gate(
            comments,
            &head,
            cfg,
            labels,
            issue.map(|issue| issue.labels.as_slice()),
            checks,
            Some(pr.files.as_slice()),
            online,
        ));
    }
    problems
}

pub(crate) fn release_errors(obj: &Snapshot, comments: &[Comment], cfg: &Config) -> Vec<String> {
    let labels = &obj.labels;
    let mut problems = Vec::new();
    if labels.iter().any(|label| label == "release:candidate")
        && !obj.body.contains("<!-- crafty:section trial -->")
    {
        problems.push("release:candidate has no trial section".to_string());
    }
    if labels.iter().any(|label| label == "release:trial-passed")
        && !comments
            .iter()
            .any(|comment| cfg.owners.contains(&comment.author))
    {
        problems.push("release:trial-passed requires an owner trial comment".to_string());
    }
    problems
}

/// `advance_plan`: the merge-gate errors, or the labels that must be removed on success.
pub(crate) fn advance_plan(
    pr: &PullSnapshot,
    comments: &[Comment],
    cfg: &Config,
    issue: Option<&Snapshot>,
) -> (Vec<String>, Vec<String>) {
    let errors = merge_advance_errors(pr, comments, cfg, issue);
    if !errors.is_empty() {
        return (errors, Vec::new());
    }
    let remove = pr
        .labels
        .iter()
        .filter(|label| label.starts_with("stage:") && *label != "stage:merge-pending")
        .cloned()
        .collect();
    (Vec::new(), remove)
}

pub(crate) fn integration_comment(head: &str) -> String {
    format!(
        "<!-- agent:checker phase=advance run=workflow_check -->\n\
         <!-- crafty:section advance -->\n\
         <!-- crafty:gate integration verdict=pass head={head} -->\n\
         ## Gate advance\n\n\
         Merge gate passed; the checker wrote the integration marker and advanced the PR.\n"
    )
}

fn is_40_hex(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

// --------------------------------------------------------------------------- self-test

/// The Python tool's `--self-test`, migrated so the crate can run it without Python. Kept as one
/// function so `cargo test` and `crafty workflow --self-test` exercise the exact same assertions.
pub(crate) fn self_test() -> Result<(), String> {
    fn require(condition: bool, label: &str) -> Result<(), String> {
        if condition {
            Ok(())
        } else {
            Err(label.to_string())
        }
    }

    let cfg = Config {
        owners: vec!["owner-login".to_string()],
        high_paths: vec!["src/auth/".to_string()],
        required_checks: vec!["ci".to_string()],
    };
    let head = "0123456789abcdef0123456789abcdef01234567";
    let plan = "<!-- crafty:section plan -->\n## Plan\n\n- item\n";
    let digest = plan_digest(plan);
    let comment = |id: i64, created_at: &str, body: String| Comment {
        id,
        author: "gitea-actions".to_string(),
        created_at: created_at.to_string(),
        body,
    };
    let base = vec![
        comment(
            1,
            "2026-01-01T00:00:01Z",
            format!(
                "<!-- agent:reviewer phase=plan run=x -->\n\
                 <!-- crafty:section plan-review -->\n\
                 <!-- crafty:gate plan-review verdict=pass plan-sha={digest} -->"
            ),
        ),
        comment(
            2,
            "2026-01-01T00:00:02Z",
            format!(
                "<!-- agent:reviewer phase=code run=x -->\n\
                 <!-- crafty:section code-review -->\n\
                 <!-- crafty:gate code-review verdict=approve head={head} -->"
            ),
        ),
        comment(
            3,
            "2026-01-01T00:00:03Z",
            format!(
                "<!-- agent:verifier run=x -->\n\
                 <!-- crafty:section verification -->\n\
                 <!-- crafty:gate verification verdict=pass head={head} -->"
            ),
        ),
    ];
    require(
        check_plan_gate(&base, Some(plan)).is_empty(),
        "plan gate pass",
    )?;
    let mut late_fail = base.clone();
    late_fail.push(comment(
        4,
        "2026-01-01T00:00:04Z",
        format!(
            "<!-- agent:reviewer phase=plan run=x -->\n\
             <!-- crafty:gate plan-review verdict=fail plan-sha={digest} -->"
        ),
    ));
    require(
        check_plan_gate(&late_fail, Some(plan))
            == vec!["latest plan-review is not pass".to_string()],
        "late plan-review fail",
    )?;
    let empty_labels: Vec<String> = Vec::new();
    let verifying = vec!["stage:verifying".to_string()];
    let success_checks = BTreeMap::from([("ci".to_string(), "success".to_string())]);
    let app_files = vec!["src/app.py".to_string()];
    require(
        merge_gate(
            &base,
            head,
            &cfg,
            &verifying,
            Some(empty_labels.as_slice()),
            Some(&success_checks),
            Some(app_files.as_slice()),
            true,
        )
        .is_empty(),
        "merge gate pass",
    )?;
    let hold_issue = vec!["hold:info".to_string()];
    require(
        merge_gate(
            &base,
            head,
            &cfg,
            &verifying,
            Some(hold_issue.as_slice()),
            Some(&success_checks),
            Some(empty_labels.as_slice()),
            true,
        )
        .iter()
        .any(|problem| problem.contains("hold")),
        "hold label",
    )?;
    let owner_issue = vec!["needs-owner".to_string()];
    require(
        merge_gate(
            &base,
            head,
            &cfg,
            &verifying,
            Some(owner_issue.as_slice()),
            Some(&success_checks),
            Some(empty_labels.as_slice()),
            true,
        )
        .iter()
        .any(|problem| problem.contains("needs-owner")),
        "needs-owner label",
    )?;
    // One built-in identity writes every role: evidence is selected by the agent/gate markers, not
    // by a per-role author. A verification gate written under the reviewer marker is still rejected.
    let mut wrong_agent = base.clone();
    wrong_agent[2].body = wrong_agent[2]
        .body
        .replace("agent:verifier", "agent:reviewer");
    require(
        merge_gate(
            &wrong_agent,
            head,
            &cfg,
            &verifying,
            Some(empty_labels.as_slice()),
            Some(&success_checks),
            Some(empty_labels.as_slice()),
            true,
        )
        .iter()
        .any(|problem| problem.contains("agent marker")),
        "wrong agent marker",
    )?;
    let mut stale = base.clone();
    stale[2].body = "<!-- agent:verifier run=x -->\n\
                     <!-- crafty:gate verification verdict=pass head=deadbeefdeadbeefdeadbeefdeadbeefdeadbeef -->"
        .to_string();
    require(
        merge_gate(
            &stale,
            head,
            &cfg,
            &verifying,
            Some(empty_labels.as_slice()),
            Some(&success_checks),
            Some(empty_labels.as_slice()),
            true,
        )
        .iter()
        .any(|problem| problem.contains("head")),
        "stale verification head",
    )?;
    let risk_comments = vec![Comment {
        author: "gitea-actions".to_string(),
        body: "<!-- crafty:risk level=high -->".to_string(),
        ..Comment::default()
    }];
    require(
        risk_level(&risk_comments, None) == "high",
        "risk level high",
    )?;
    require(
        !merge_gate(
            &base,
            head,
            &cfg,
            &verifying,
            Some(empty_labels.as_slice()),
            Some(&success_checks),
            Some(empty_labels.as_slice()),
            true,
        )
        .iter()
        .any(|problem| problem.contains("approval")),
        "low risk needs no approval",
    )?;
    let mut approved = base.clone();
    approved.push(Comment {
        id: 5,
        author: "owner-login".to_string(),
        created_at: "2026-01-01T00:00:05Z".to_string(),
        body: format!("<!-- crafty:approval head={head} by=owner -->"),
    });
    let auth_files = vec!["src/auth/login.py".to_string()];
    require(
        merge_gate(
            &approved,
            head,
            &cfg,
            &verifying,
            Some(empty_labels.as_slice()),
            Some(&success_checks),
            Some(auth_files.as_slice()),
            true,
        )
        .iter()
        .any(|problem| problem.contains("path matches risk")),
        "high path not declared",
    )?;
    require(
        integration_problems(&approved, head, &cfg)
            == vec!["stage:merge-pending without an integration marker".to_string()],
        "missing integration marker",
    )?;
    let mut integrated = approved.clone();
    integrated.push(Comment {
        id: 6,
        author: "gitea-actions".to_string(),
        created_at: "2026-01-01T00:00:06Z".to_string(),
        body: format!(
            "<!-- agent:checker phase=advance run=x -->\n\
             <!-- crafty:gate integration verdict=pass head={head} -->"
        ),
    });
    require(
        integration_problems(&integrated, head, &cfg).is_empty(),
        "integration pass",
    )?;
    let mut wrong_integration = integrated.clone();
    let last = wrong_integration.len() - 1;
    wrong_integration[last].body = wrong_integration[last]
        .body
        .replace("agent:checker", "agent:reviewer");
    require(
        integration_problems(&wrong_integration, head, &cfg)
            .iter()
            .any(|problem| problem.contains("agent marker")),
        "wrong integration agent",
    )?;
    let edited_plan = format!("{plan}changed");
    require(
        check_plan_gate(&base, Some(&edited_plan))
            .iter()
            .any(|problem| problem.contains("plan-sha")),
        "edited plan digest",
    )?;
    let mut high_declared = base.clone();
    high_declared.push(Comment {
        id: 7,
        author: "gitea-actions".to_string(),
        created_at: "2026-01-01T00:00:07Z".to_string(),
        body: "<!-- crafty:risk level=high -->".to_string(),
    });
    let mut high_approved = high_declared.clone();
    high_approved.push(Comment {
        id: 8,
        author: "owner-login".to_string(),
        created_at: "2026-01-01T00:00:08Z".to_string(),
        body: format!("<!-- crafty:approval head={head} by=owner -->"),
    });
    require(
        merge_gate(
            &high_approved,
            head,
            &cfg,
            &verifying,
            Some(empty_labels.as_slice()),
            Some(&success_checks),
            Some(empty_labels.as_slice()),
            true,
        )
        .is_empty(),
        "high risk approved",
    )?;
    let mut wrong_head = high_approved.clone();
    let last = wrong_head.len() - 1;
    wrong_head[last].body =
        "<!-- crafty:approval head=deadbeefdeadbeefdeadbeefdeadbeefdeadbeef by=owner -->"
            .to_string();
    require(
        merge_gate(
            &wrong_head,
            head,
            &cfg,
            &verifying,
            Some(empty_labels.as_slice()),
            Some(&success_checks),
            Some(empty_labels.as_slice()),
            true,
        )
        .iter()
        .any(|problem| problem.contains("current head")),
        "approval bound to stale head",
    )?;
    let mut wrong_owner = high_approved.clone();
    let last = wrong_owner.len() - 1;
    wrong_owner[last].author = "gitea-actions".to_string();
    require(
        merge_gate(
            &wrong_owner,
            head,
            &cfg,
            &verifying,
            Some(empty_labels.as_slice()),
            Some(&success_checks),
            Some(empty_labels.as_slice()),
            true,
        )
        .iter()
        .any(|problem| problem.contains("workflow.owners")),
        "approval author not owner",
    )?;
    require(
        super::config::workflow_cfg(&serde_json::json!({
            "workflow": {"enabled": false, "owners": ["o"]}
        }))
        .is_err(),
        "disabled workflow rejected",
    )?;
    require(
        super::config::workflow_cfg(&serde_json::json!({
            "workflow": {"enabled": true, "owners": ["owner"], "actors": {"planner": ["legacy-bot"]}}
        }))
        .is_err(),
        "legacy actors rejected",
    )?;
    require(
        super::config::workflow_cfg(&serde_json::json!({
            "workflow": {"enabled": true, "owners": ["owner"]},
            "agent_runtime": {"mode": "actions", "role_secrets": {"planner": "PLANNER_TOKEN"}}
        }))
        .is_err(),
        "legacy role_secrets rejected",
    )?;
    let clean = super::config::workflow_cfg(&serde_json::json!({
        "workflow": {"enabled": true, "owners": ["@owner"], "required_checks": ["ci"]}
    }))
    .map_err(|error| error.0)?;
    require(
        clean.owners == vec!["owner".to_string()]
            && clean.required_checks == vec!["ci".to_string()],
        "clean workflow config",
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        Config {
            owners: vec!["owner-login".to_string()],
            high_paths: vec!["src/auth/".to_string()],
            required_checks: vec!["ci".to_string()],
        }
    }

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

    fn comment(id: i64, created_at: &str, body: &str) -> Comment {
        Comment {
            id,
            author: "gitea-actions".to_string(),
            created_at: created_at.to_string(),
            body: body.to_string(),
        }
    }

    #[test]
    fn self_test_matches_python() {
        self_test().expect("self-test must pass");
    }

    #[test]
    fn comments_sort_by_created_at_then_id() {
        let same_time = vec![
            comment(
                9,
                "2026-01-01T00:00:02Z",
                "<!-- crafty:gate code-review verdict=approve -->",
            ),
            comment(
                3,
                "2026-01-01T00:00:02Z",
                "<!-- crafty:gate code-review verdict=fail -->",
            ),
            comment(
                1,
                "2026-01-01T00:00:01Z",
                "<!-- crafty:gate code-review verdict=fail -->",
            ),
        ];
        let found = find_gate(&same_time, "code-review").expect("gate");
        assert_eq!(attr(&found.1, "verdict"), Some("approve"));
        // A later timestamp beats a larger id.
        let later = vec![
            comment(
                99,
                "2026-01-01T00:00:01Z",
                "<!-- crafty:gate code-review verdict=fail -->",
            ),
            comment(
                1,
                "2026-01-01T00:00:02Z",
                "<!-- crafty:gate code-review verdict=approve -->",
            ),
        ];
        let found = find_gate(&later, "code-review").expect("gate");
        assert_eq!(attr(&found.1, "verdict"), Some("approve"));
        // Empty/missing created_at sorts first.
        let missing = vec![
            comment(1, "", "<!-- crafty:gate verification verdict=pass -->"),
            comment(
                2,
                "2026-01-01T00:00:01Z",
                "<!-- crafty:gate verification verdict=fail -->",
            ),
        ];
        let found = find_gate(&missing, "verification").expect("gate");
        assert_eq!(attr(&found.1, "verdict"), Some("fail"));
    }

    #[test]
    fn marker_parsers_match_python_regexes() {
        // Agent markers with optional phase/run.
        assert_eq!(
            agent_of("x <!-- agent:planner run=abc --> y"),
            Some(("planner".to_string(), None))
        );
        assert_eq!(
            agent_of("<!-- agent:reviewer phase=code run=abc -->"),
            Some(("reviewer".to_string(), Some("code".to_string())))
        );
        assert_eq!(
            agent_of("<!-- agent:verifier -->"),
            Some(("verifier".to_string(), None))
        );
        assert_eq!(agent_of("<!-- agent:Verifier -->"), None);
        assert_eq!(agent_of("<!-- agent:verifier run= -->"), None);
        // Gate markers: attributes use `([a-z-]+)=([^ ]+)`, last duplicate wins.
        let gates =
            gate_markers("<!-- crafty:gate integration verdict=pass head=abc verdict=fail -->");
        assert_eq!(gates.len(), 1);
        assert_eq!(gates[0].name, "integration");
        assert_eq!(attr(&gates[0].attrs, "verdict"), Some("fail"));
        assert_eq!(gates[0].attrs.len(), 3);
        assert!(gate_markers("<!-- crafty:gate Bad -->").is_empty());
        // Risk markers bind `head` only when it is 40 lowercase hex.
        let risks = risk_markers(
            "<!-- crafty:risk level=high -->\n<!-- crafty:risk level=low head=0123456789abcdef0123456789abcdef01234567 -->",
        );
        assert_eq!(risks.len(), 2);
        assert_eq!(risks[0], ("high", None));
        assert_eq!(risks[1].0, "low");
        assert_eq!(risks[1].1.as_deref(), Some(HEAD));
        assert!(risk_markers("<!-- crafty:risk level=HIGH -->").is_empty());
        assert_eq!(
            risk_level(
                &[comment(
                    1,
                    "",
                    "<!-- crafty:risk level=high head=ffffffffffffffffffffffffffffffffffffffff -->"
                )],
                Some(HEAD)
            ),
            "low",
            "risk marker for another head must not count"
        );
        assert_eq!(
            approval_heads(&format!("<!-- crafty:approval head={HEAD} by=owner -->")),
            vec![HEAD.to_string()]
        );
        assert!(
            approval_heads(&format!("<!-- crafty:approval head={HEAD} by=agent -->")).is_empty()
        );
    }

    #[test]
    fn latest_planner_plan_uses_the_last_matching_comment() {
        let comments = vec![
            comment(
                1,
                "2026-01-01T00:00:01Z",
                "<!-- agent:planner run=x -->\n<!-- crafty:section plan -->\nold plan\n",
            ),
            comment(
                2,
                "2026-01-01T00:00:02Z",
                "<!-- agent:planner run=x -->\nno plan section here\n",
            ),
            comment(
                3,
                "2026-01-01T00:00:03Z",
                "<!-- agent:planner run=x -->\n<!-- crafty:section plan -->\nnew plan\n",
            ),
        ];
        let plan = latest_planner_plan(&comments).expect("planner plan");
        assert!(plan.contains("new plan"));
        assert!(!plan.contains("old plan"));
    }

    #[test]
    fn plan_digest_uses_the_plan_section() {
        let plan = "<!-- crafty:section plan -->\n## Plan\n\n- item\n";
        let trailing = format!("{plan}\n<!-- crafty:section evidence -->\ntext");
        assert_eq!(plan_digest(plan), plan_digest(&trailing));
        assert_ne!(plan_digest(plan), plan_digest(&format!("{plan}changed")));
        assert_eq!(plan_digest("plain\n"), plan_digest("plain"));
    }

    #[test]
    fn path_is_high_matches_python_prefix_rules() {
        let high = vec!["src/auth/".to_string(), "docs/**".to_string()];
        assert!(path_is_high("src/auth/login.rs", &high));
        assert!(path_is_high("docs/spec.md", &high));
        assert!(path_is_high("docs", &high));
        assert!(!path_is_high("src/app.rs", &high));
        assert!(!path_is_high("anything", &["/**".to_string()]));
        assert!(!path_is_high("anything", &["".to_string()]));
    }

    #[test]
    fn label_errors_match_python() {
        let none: Vec<String> = Vec::new();
        assert_eq!(
            label_errors(&none, ObjectKind::Issue, None),
            vec!["missing exactly one stage:* label".to_string()]
        );
        let two = vec!["stage:ready".to_string(), "stage:planned".to_string()];
        assert_eq!(
            label_errors(&two, ObjectKind::Pr, Some("ready")),
            vec!["more than one stage:* label".to_string()]
        );
        let unknown = vec!["stage:weird".to_string()];
        assert_eq!(
            label_errors(&unknown, ObjectKind::Issue, Some("weird")),
            vec![
                "unknown stage label 'stage:weird'".to_string(),
                "invalid target stage 'weird'".to_string(),
            ]
        );
        let holds = vec![
            "stage:building".to_string(),
            "hold:info".to_string(),
            "needs-owner".to_string(),
        ];
        assert!(label_errors(&holds, ObjectKind::Pr, Some("building")).is_empty());
        let hold_without_owner = vec!["stage:building".to_string(), "hold:info".to_string()];
        assert_eq!(
            label_errors(&hold_without_owner, ObjectKind::Pr, None),
            vec!["hold:* requires needs-owner".to_string()]
        );
        let owner_without_hold = vec!["stage:building".to_string(), "needs-owner".to_string()];
        assert_eq!(
            label_errors(&owner_without_hold, ObjectKind::Pr, None),
            vec!["needs-owner requires a hold:* label".to_string()]
        );
        let terminal = vec![
            "stage:done".to_string(),
            "hold:info".to_string(),
            "needs-owner".to_string(),
        ];
        assert_eq!(
            label_errors(&terminal, ObjectKind::Issue, Some("done")),
            vec![
                "terminal object carries another stage/hold".to_string(),
                "terminal object carries a hold/owner label".to_string(),
            ]
        );
        let two_holds = vec![
            "stage:building".to_string(),
            "hold:info".to_string(),
            "hold:decision".to_string(),
            "needs-owner".to_string(),
        ];
        assert_eq!(
            label_errors(&two_holds, ObjectKind::Pr, None),
            vec!["more than one hold:* label".to_string()]
        );
    }

    #[test]
    fn pr_body_prefix_and_linked_issue_match_python() {
        assert!(has_body_line_prefix("Fixes #12", "Fixes"));
        assert!(has_body_line_prefix("  - fixes #12", "Fixes"));
        assert!(has_body_line_prefix(
            "x\n\n* Gate change: no",
            "Gate change:"
        ));
        assert!(has_body_line_prefix("SPEC: something", "Spec:"));
        assert!(!has_body_line_prefix("Nothing here", "Fixes"));
        assert_eq!(linked_issue_number("Fixes #12\n"), Some(12));
        assert_eq!(linked_issue_number("  Closes #7"), Some(7));
        assert_eq!(linked_issue_number("closes #7 more"), Some(7));
        assert_eq!(linked_issue_number("Fixes #12abc"), None);
        assert_eq!(linked_issue_number("Refs #12"), None);
        assert_eq!(linked_issue_number("Fixes#12"), None);
    }

    #[test]
    fn merge_gate_reports_checks_like_python() {
        let comments = vec![
            comment(
                1,
                "2026-01-01T00:00:01Z",
                &format!("<!-- agent:reviewer phase=code run=x -->\n<!-- crafty:gate code-review verdict=approve head={HEAD} -->"),
            ),
            comment(
                2,
                "2026-01-01T00:00:02Z",
                &format!("<!-- agent:verifier run=x -->\n<!-- crafty:gate verification verdict=pass head={HEAD} -->"),
            ),
        ];
        let labels = vec!["stage:verifying".to_string()];
        let mut checks = BTreeMap::new();
        checks.insert("ci".to_string(), "failure".to_string());
        let problems = merge_gate(
            &comments,
            HEAD,
            &cfg(),
            &labels,
            None,
            Some(&checks),
            None,
            true,
        );
        assert_eq!(problems, vec!["required check 'ci' is failure".to_string()]);
        let empty = BTreeMap::new();
        let problems = merge_gate(
            &comments,
            HEAD,
            &cfg(),
            &labels,
            None,
            Some(&empty),
            None,
            true,
        );
        assert_eq!(
            problems,
            vec![
                "required checks were not fetched".to_string(),
                "required check 'ci' has not reported".to_string(),
            ]
        );
        let problems = merge_gate(&comments, HEAD, &cfg(), &labels, None, None, None, false);
        assert!(problems.is_empty(), "offline gate skips checks");
    }

    #[test]
    fn merge_gate_treats_only_success_as_green() {
        let comments = vec![
            comment(
                1,
                "2026-01-01T00:00:01Z",
                &format!("<!-- agent:reviewer phase=code run=x -->\n<!-- crafty:gate code-review verdict=approve head={HEAD} -->"),
            ),
            comment(
                2,
                "2026-01-01T00:00:02Z",
                &format!("<!-- agent:verifier run=x -->\n<!-- crafty:gate verification verdict=pass head={HEAD} -->"),
            ),
        ];
        let labels = vec!["stage:verifying".to_string()];
        let run = |state: &str| {
            let checks = BTreeMap::from([("ci".to_string(), state.to_string())]);
            merge_gate(
                &comments,
                HEAD,
                &cfg(),
                &labels,
                None,
                Some(&checks),
                None,
                true,
            )
        };
        assert!(
            run("success").is_empty(),
            "success is green: {:?}",
            run("success")
        );
        // A skipped/neutral lane did not run; it must not be reported as green, and the message
        // must name a way forward.
        for state in ["neutral", "skipped"] {
            let problems = run(state);
            assert_eq!(problems.len(), 1, "{state}: {problems:?}");
            assert!(
                problems[0].contains(&format!("required check 'ci' is {state}")),
                "{state}: {problems:?}"
            );
            assert!(
                problems[0].contains("only success counts as green"),
                "{state}: {problems:?}"
            );
            assert!(
                problems[0]
                    .contains("make the aggregate ci the required context or make the lane run"),
                "{state}: {problems:?}"
            );
        }
        // Every non-success conclusion keeps the original wording (no hint appended).
        for state in ["failure", "timed_out", "cancelled", "in_progress"] {
            let problems = run(state);
            assert_eq!(
                problems,
                vec![format!("required check 'ci' is {state}")],
                "{state}"
            );
        }
        // A required check that never reported is still a problem, not a pass.
        let problems = merge_gate(
            &comments,
            HEAD,
            &cfg(),
            &labels,
            None,
            Some(&BTreeMap::new()),
            None,
            true,
        );
        assert_eq!(
            problems,
            vec![
                "required checks were not fetched".to_string(),
                "required check 'ci' has not reported".to_string(),
            ]
        );
    }

    #[test]
    fn advance_plan_requires_verifying_and_lists_removals() {
        let cfg = cfg();
        let plan = PullSnapshot {
            labels: vec!["stage:verifying".to_string()],
            head: HEAD.to_string(),
            ..PullSnapshot::default()
        };
        let (errors, remove) = advance_plan(&plan, &[], &cfg, None);
        assert_eq!(
            errors,
            vec![
                "PR has no linked closing issue (`Fixes #<n>`); Merge gate needs its labels"
                    .to_string()
            ]
        );
        assert!(remove.is_empty());
        let mut not_verifying = plan.clone();
        not_verifying.labels = vec!["stage:building".to_string()];
        let (errors, _) = advance_plan(&not_verifying, &[], &cfg, None);
        assert_eq!(
            errors,
            vec!["--advance requires the PR to be in stage:verifying (found building)".to_string()]
        );
        let issue = Snapshot {
            labels: vec!["stage:done".to_string()],
            body: String::new(),
        };
        let complete = PullSnapshot {
            labels: vec!["stage:verifying".to_string()],
            head: HEAD.to_string(),
            checks: Some(BTreeMap::from([("ci".to_string(), "success".to_string())])),
            ..PullSnapshot::default()
        };
        let merge_evidence = vec![
            comment(
                1,
                "2026-01-01T00:00:01Z",
                &format!("<!-- agent:reviewer phase=code run=x -->\n<!-- crafty:gate code-review verdict=approve head={HEAD} -->"),
            ),
            comment(
                2,
                "2026-01-01T00:00:02Z",
                &format!("<!-- agent:verifier run=x -->\n<!-- crafty:gate verification verdict=pass head={HEAD} -->"),
            ),
        ];
        let (errors, remove) = advance_plan(&complete, &merge_evidence, &cfg, Some(&issue));
        assert!(errors.is_empty(), "errors: {errors:?}");
        assert_eq!(remove, vec!["stage:verifying".to_string()]);
    }

    #[test]
    fn issue_and_pr_errors_use_python_wording() {
        let cfg = cfg();
        let ready = Snapshot {
            labels: vec!["stage:ready".to_string()],
            body: "no sections".to_string(),
        };
        assert_eq!(
            issue_errors(&ready, &[], &cfg),
            vec![
                "stage:ready issue has no acceptance section".to_string(),
                "stage:ready issue has no planner plan comment".to_string(),
            ]
        );
        let paused = Snapshot {
            labels: vec!["stage:building".to_string(), "paused".to_string()],
            body: String::new(),
        };
        assert_eq!(
            issue_errors(&paused, &[], &cfg),
            vec!["paused requires an owner comment".to_string()]
        );
        let pr = PullSnapshot {
            labels: vec!["stage:building".to_string()],
            body: String::new(),
            ..PullSnapshot::default()
        };
        assert_eq!(
            pr_errors(&pr, &[], &cfg, None, false),
            vec![
                "PR body missing 'Fixes'".to_string(),
                "PR body missing 'Spec change:'".to_string(),
                "PR body missing 'Evidence:'".to_string(),
                "PR body missing 'Spec:'".to_string(),
                "PR body missing 'Gate change:'".to_string(),
                "PR body missing 'Changes a default:'".to_string(),
                "PR body missing 'spec' section".to_string(),
                "PR body missing 'plan' section".to_string(),
                "PR body missing 'evidence' section".to_string(),
            ]
        );
        let release = Snapshot {
            labels: vec!["release:candidate".to_string()],
            body: String::new(),
        };
        assert_eq!(
            release_errors(&release, &[], &cfg),
            vec!["release:candidate has no trial section".to_string()]
        );
        let trial = Snapshot {
            labels: vec!["release:trial-passed".to_string()],
            body: String::new(),
        };
        assert_eq!(
            release_errors(&trial, &[], &cfg),
            vec!["release:trial-passed requires an owner trial comment".to_string()]
        );
        let owner_comment = Comment {
            author: "owner-login".to_string(),
            created_at: "2026-01-01T00:00:01Z".to_string(),
            ..Comment::default()
        };
        assert!(release_errors(&trial, &[owner_comment], &cfg).is_empty());
    }

    #[test]
    fn integration_comment_is_the_python_constant() {
        assert_eq!(
            integration_comment(HEAD),
            format!(
                "<!-- agent:checker phase=advance run=workflow_check -->\n\
                 <!-- crafty:section advance -->\n\
                 <!-- crafty:gate integration verdict=pass head={HEAD} -->\n\
                 ## Gate advance\n\n\
                 Merge gate passed; the checker wrote the integration marker and advanced the PR.\n"
            )
        );
    }
}
