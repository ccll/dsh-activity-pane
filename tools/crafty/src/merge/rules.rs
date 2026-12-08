//! Eligibility rules for `crafty merge`: the Rust port of `auto_merge.py`'s decision section.
//!
//! Every rule is a transcription of the Python function with the same name, including the order in
//! which reasons are appended (the differential harness compares the rendered reason list byte for
//! byte). Marker parsing is shared with `crafty workflow` where the two Python tools use the same
//! regular expressions (`workflow::rules`: gate/risk/approval markers, comment ordering, high-path
//! prefix normalisation, linked-issue links); the two regexes that differ (`_trusted`'s agent
//! marker and the `Gate change:`/`Changes a default:`/`Spec:` body lines) are hand-written here
//! because the crate intentionally has no regex dependency.
//!
//! Python quirks that are reproduced deliberately:
//! - a high `crafty:risk` declaration is sticky for the head it names and for markers with no head;
//! - native reviews are counted per reviewer, latest state only (by `(submitted_at|created_at,
//!   id)`), and a review whose `commit_id` names another head does not count;
//! - Gitea flags `dismissed`/`stale` on an APPROVED review, which means "no decision";
//! - the 2.0 workflow re-check runs before the legacy rules and orders its reasons first.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::pyjson::py_str;
use crate::workflow::rules::{
    approval_heads, find_gate, linked_issue_number, path_is_high, risk_level,
    skip_python_whitespace, sorted_comments, starts_with_ascii_case_insensitive,
};

pub(crate) use crate::workflow::rules::Comment;

use super::config::{truthy, Policy};

pub(crate) const FAIL_CONCLUSIONS: [&str; 5] = [
    "failure",
    "timed_out",
    "cancelled",
    "action_required",
    "startup_failure",
];
const DISMISSED: &str = "DISMISSED";
pub(crate) const GITHUB_APPROVED: &str = "APPROVED";
pub(crate) const GITHUB_CHANGES_STATES: [&str; 1] = ["CHANGES_REQUESTED"];
pub(crate) const GITEA_CHANGES_STATES: [&str; 2] = ["REQUEST_CHANGES", "CHANGES_REQUESTED"];

/// One merge call: `api(url, token, method, payload, with_status=True)` → `(body, status)`.
pub(crate) type MergeCall = Box<dyn Fn(&str) -> Result<(Value, i64), super::MergeError>>;
/// One Gitea merge-queue call: `api(url, token, "POST", payload)` → parsed body.
pub(crate) type EnqueueCall = Box<dyn Fn() -> Result<Value, super::MergeError>>;

/// The normalized host evidence `classify()` reads (the Python snapshot dict).
pub(crate) struct Snapshot {
    pub host: &'static str,
    pub head: String,
    /// Python `pr.get("state")` (missing key → `None`).
    pub state: Value,
    pub merged: bool,
    pub draft: bool,
    /// Python `pr.get("mergeable")`; `is False` means a conflict.
    pub mergeable: Value,
    pub body: String,
    pub author: String,
    pub labels: Vec<String>,
    pub files: Vec<String>,
    pub checks: BTreeMap<String, String>,
    pub approvals: BTreeSet<String>,
    pub changes_requested: BTreeSet<String>,
    pub comments: Vec<Comment>,
    pub issue_labels: Vec<String>,
    pub merge_call: Option<MergeCall>,
    pub enqueue_call: Option<EnqueueCall>,
}

/// Python truthiness of a host-supplied value.
pub(crate) fn py_truthy(value: &Value) -> bool {
    truthy(Some(value))
}

/// Python `(mapping.get(field) or fallback)` then `str(...)`.
pub(crate) fn value_or(value: Option<&Value>, fallback: &str) -> String {
    match value {
        Some(value) if py_truthy(value) => py_str(value),
        _ => fallback.to_string(),
    }
}

/// Python `int(value or 0)` under `except (TypeError, ValueError): 0`.
pub(crate) fn python_int_or_zero(value: Option<&Value>) -> i64 {
    let Some(value) = value else {
        return 0;
    };
    if !py_truthy(value) {
        return 0;
    }
    match value {
        Value::Number(number) => {
            if let Some(integer) = number.as_i64() {
                integer
            } else if let Some(unsigned) = number.as_u64() {
                i64::try_from(unsigned).unwrap_or(0)
            } else {
                number.as_f64().map(|float| float as i64).unwrap_or(0)
            }
        }
        Value::Bool(boolean) => i64::from(*boolean),
        Value::String(text) => python_int(text).unwrap_or(0),
        _ => 0,
    }
}

/// Python `int(text)` for the decimal spellings host ids and `--pr` values can carry (whitespace,
/// optional sign, single underscores between digits). Values outside `i64` are rejected.
pub(crate) fn python_int(text: &str) -> Option<i64> {
    let trimmed = crate::pyjson::python_strip(text);
    let (sign, digits) = match trimmed.strip_prefix('-') {
        Some(rest) => (-1i64, rest),
        None => (1, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    if digits.is_empty() {
        return None;
    }
    let mut clean = String::with_capacity(digits.len());
    let mut after_underscore = true;
    for character in digits.chars() {
        if character == '_' {
            if after_underscore {
                return None;
            }
            after_underscore = true;
        } else if character.is_ascii_digit() {
            clean.push(character);
            after_underscore = false;
        } else {
            return None;
        }
    }
    if after_underscore {
        return None;
    }
    clean.parse::<i64>().ok().map(|number| sign * number)
}

/// Python `review_sets(reviews, head, approved_state, changes_states)`.
pub(crate) fn review_sets(
    reviews: &[Value],
    head: &str,
    approved_state: &str,
    changes_states: &[&str],
) -> (BTreeSet<String>, BTreeSet<String>) {
    let head_value = Value::String(head.to_string());
    let mut latest: BTreeMap<String, ((String, i64), String)> = BTreeMap::new();
    for review in reviews {
        let login = match review
            .get("user")
            .filter(|user| py_truthy(user))
            .and_then(|user| user.get("login"))
        {
            Some(login) if py_truthy(login) => py_str(login),
            _ => continue,
        };
        // Old-head reviews do not count; a review without a commit id counts for any head.
        if let Some(commit) = review.get("commit_id") {
            if py_truthy(commit) && *commit != head_value {
                continue;
            }
        }
        let mut state = value_or(review.get("state"), "");
        if state != approved_state
            && !changes_states.contains(&state.as_str())
            && state != DISMISSED
        {
            continue;
        }
        // Gitea marks a dismissal with `dismissed: true` (and stale reviews with `stale: true`)
        // while leaving `state` as APPROVED; the latest decision per reviewer is then "none".
        let dismissed = review.get("dismissed").is_some_and(py_truthy);
        let stale = review.get("stale").is_some_and(py_truthy);
        if dismissed || stale || state == DISMISSED {
            state = DISMISSED.to_string();
        }
        let stamp = ["submitted_at", "created_at"]
            .iter()
            .find_map(|field| review.get(*field).filter(|value| py_truthy(value)))
            .map(py_str)
            .unwrap_or_default();
        let order = (stamp, python_int_or_zero(review.get("id")));
        match latest.get(&login) {
            Some((existing, _)) if order < *existing => {}
            _ => {
                latest.insert(login, (order, state));
            }
        }
    }
    let mut approvals = BTreeSet::new();
    let mut changes = BTreeSet::new();
    for (login, (_, state)) in latest {
        if state == approved_state {
            approvals.insert(login);
        } else if changes_states.contains(&state.as_str()) {
            changes.insert(login);
        }
    }
    (approvals, changes)
}

/// Python `generic_prefix`: strip a trailing `/` (all of them) and a trailing `/**`.
pub(crate) fn path_matches(path: &str, prefixes: &[String]) -> bool {
    path_is_high(path, prefixes)
}

/// Python `declared_high`: a sticky high `crafty:risk` marker for this head.
pub(crate) fn declared_high(comments: &[Comment], head: &str) -> &'static str {
    let head = if head.is_empty() { None } else { Some(head) };
    risk_level(comments, head)
}

/// Python `_trusted`: the first `<!-- agent:... -->` marker must name the role (and phase).
pub(crate) fn trusted(comment: &Comment, role: &str, phase: Option<&str>) -> bool {
    let Some((marker_role, marker_phase)) = first_agent_marker(&comment.body) else {
        return false;
    };
    marker_role == role && phase.is_none_or(|expected| marker_phase.as_deref() == Some(expected))
}

/// Python `AGENT_RE.search` with `auto_merge.py`'s pattern (`[^>]* -->` instead of the workflow
/// checker's optional `run=`), returning the first match in the body.
fn first_agent_marker(body: &str) -> Option<(String, Option<String>)> {
    const PREFIX: &str = "<!-- agent:";
    let mut search = 0;
    while let Some(offset) = body[search..].find(PREFIX) {
        let absolute = search + offset;
        let rest = &body[absolute + PREFIX.len()..];
        if let Some(found) = parse_agent_marker(rest) {
            return Some(found);
        }
        search = absolute + 1;
    }
    None
}

/// One attempt at `([a-z-]+)(?: phase=([a-z-]+))?[^>]* -->` starting at `text`.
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
    let after_name = &text[name_len..];
    // Optional ` phase=[a-z-]+`; on a later failure the regex engine can fall back to not taking
    // it, so both attempts are tried.
    if let Some(phase_rest) = after_name.strip_prefix(" phase=") {
        let phase_bytes = phase_rest.as_bytes();
        let mut phase_len = 0;
        while phase_len < phase_bytes.len()
            && (phase_bytes[phase_len].is_ascii_lowercase() || phase_bytes[phase_len] == b'-')
        {
            phase_len += 1;
        }
        if phase_len > 0 {
            let phase = phase_rest[..phase_len].to_string();
            if marker_ends_at(&phase_rest[phase_len..]) {
                return Some((name, Some(phase)));
            }
        }
    }
    if marker_ends_at(after_name) {
        return Some((name, None));
    }
    None
}

/// Python `[^>]* -->` from the given position: the next ` -->` with no `>` before it.
fn marker_ends_at(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut index = 0;
    while index + 4 <= bytes.len() {
        if bytes[index] == b'>' {
            return false;
        }
        if &bytes[index..index + 4] == b" -->" {
            return true;
        }
        index += 1;
    }
    false
}

fn attr<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .rev()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

/// Python `workflow_reasons(snapshot, pol)`: the 2.0-only safety re-check.
pub(crate) fn workflow_reasons(snapshot: &Snapshot, pol: &Policy) -> Vec<String> {
    let mut reasons = Vec::new();
    let head = snapshot.head.as_str();
    let stages: Vec<&String> = snapshot
        .labels
        .iter()
        .filter(|label| label.starts_with("stage:"))
        .collect();
    if stages.len() != 1 || stages[0] != "stage:merge-pending" {
        reasons.push("2.0 workflow requires exactly stage:merge-pending".to_string());
    }
    if snapshot.issue_labels.is_empty() {
        reasons
            .push("2.0 workflow requires a linked issue whose labels can be checked".to_string());
    }
    match find_gate(&snapshot.comments, "code-review") {
        None => reasons.push("latest code-review is not approve for the current head".to_string()),
        Some((comment, markers)) => {
            if attr(&markers, "verdict") != Some("approve") || attr(&markers, "head") != Some(head)
            {
                reasons.push("latest code-review is not approve for the current head".to_string());
            } else if !trusted(comment, "reviewer", Some("code")) {
                reasons.push("latest code-review marker is not reviewer/phase=code".to_string());
            }
        }
    }
    match find_gate(&snapshot.comments, "verification") {
        None => reasons.push("latest verification is not pass for the current head".to_string()),
        Some((comment, markers)) => {
            if attr(&markers, "verdict") != Some("pass") || attr(&markers, "head") != Some(head) {
                reasons.push("latest verification is not pass for the current head".to_string());
            } else if !trusted(comment, "verifier", None) {
                reasons.push("latest verification marker is not verifier".to_string());
            }
        }
    }
    match find_gate(&snapshot.comments, "integration") {
        None => reasons.push("missing integration pass for the current head".to_string()),
        Some((comment, markers)) => {
            if attr(&markers, "verdict") != Some("pass") || attr(&markers, "head") != Some(head) {
                reasons.push("missing integration pass for the current head".to_string());
            } else if !trusted(comment, "checker", None) {
                reasons.push("integration marker is not checker".to_string());
            }
        }
    }
    let high = snapshot
        .files
        .iter()
        .any(|path| path_matches(path, &pol.high_paths))
        || declared_high(&snapshot.comments, head) == "high";
    if high {
        let mut approved = false;
        for comment in sorted_comments(&snapshot.comments) {
            if approval_heads(&comment.body)
                .iter()
                .any(|marker| marker == head)
                && pol.owners.contains(&comment.author)
            {
                approved = true;
            }
        }
        if !approved {
            reasons.push(
                "2.0 high risk without crafty:approval from an owner for the current head"
                    .to_string(),
            );
        }
    }
    reasons
}

/// Python `classify(snapshot, pol, precheck=False)`.
pub(crate) fn classify(
    snapshot: &Snapshot,
    pol: &Policy,
    precheck: bool,
) -> (bool, Vec<String>, &'static str, bool) {
    let mut reasons = Vec::new();
    let declared = declared_high(&snapshot.comments, &snapshot.head);
    let high_hit = snapshot
        .files
        .iter()
        .any(|path| path_matches(path, &pol.high_paths));
    let gate_hit = snapshot
        .files
        .iter()
        .any(|path| path_matches(path, &pol.gate_paths));
    let risk = if high_hit || declared == "high" {
        "high"
    } else if gate_hit {
        "medium"
    } else {
        "low"
    };
    let gate_change = gate_hit;
    let owner_ok = snapshot.labels.contains(&pol.human_label);

    // Holds block a merge on 1.x too: `auto_merge.enabled` must not bypass an owner's stop label.
    for label in snapshot.labels.iter().chain(snapshot.issue_labels.iter()) {
        if label.starts_with("hold:")
            || matches!(label.as_str(), "blocked" | "paused" | "needs-owner")
        {
            reasons.push(format!("hold/blocked label present: {label}"));
        }
    }
    if pol.workflow {
        reasons.extend(workflow_reasons(snapshot, pol));
    }
    if !pol.enabled {
        reasons.push("risk.auto_merge.enabled is false; merge by hand".to_string());
    }
    if snapshot.state != Value::String("open".to_string()) {
        reasons.push(format!("PR is {}", py_str(&snapshot.state)));
    }
    if snapshot.merged {
        reasons.push("PR is already merged".to_string());
    }
    if snapshot.draft {
        reasons.push("PR is a draft".to_string());
    }
    if !precheck && !snapshot.labels.contains(&pol.label) {
        reasons.push(format!("missing label `{}`", pol.label));
    }
    if snapshot.mergeable == Value::Bool(false) {
        reasons.push("merge conflict with the base branch".to_string());
    }
    for name in &pol.checks {
        match snapshot.checks.get(name) {
            None => reasons.push(format!("required check `{name}` has not reported")),
            Some(state) if FAIL_CONCLUSIONS.contains(&state.as_str()) => {
                reasons.push(format!("required check `{name}` is {state}"));
            }
            // Only `success` is green here too: a skipped/neutral lane did not run, so the merge
            // gate must not treat it as evidence. Name the way out in the same sentence as
            // `crafty workflow`'s required-check judgment.
            Some(state) if matches!(state.as_str(), "neutral" | "skipped") => {
                reasons.push(format!(
                    "required check `{name}` is {state}: only success counts as green; make the aggregate ci the required context or make the lane run"
                ));
            }
            Some(state) if state != "success" => {
                reasons.push(format!("required check `{name}` is {state}"));
            }
            Some(_) => {}
        }
    }

    if !snapshot.changes_requested.is_empty() {
        let mut logins: Vec<&String> = snapshot.changes_requested.iter().collect();
        logins.sort();
        let rendered: Vec<&str> = logins.iter().map(|login| login.as_str()).collect();
        reasons.push(format!("changes requested by {}", rendered.join(", ")));
    }
    // 2.0 (single built-in identity): native approvals cannot be independent - the author cannot
    // approve its own PR. The code-review/verification markers checked in workflow_reasons are the
    // review gate. Keep the native-approval rule for the legacy 1.x path only.
    if pol.require_review && !pol.workflow {
        let independent = snapshot
            .approvals
            .iter()
            .any(|login| !login.is_empty() && login != &snapshot.author);
        let review_check_ok = snapshot
            .checks
            .get(&pol.review_check)
            .is_some_and(|state| state == "success");
        if !independent && !review_check_ok {
            reasons.push(
                "no approval from someone other than the author (and no review check)".to_string(),
            );
        }
    }
    if pol.require_spec && !has_declared_line_prefix(&snapshot.body, "Spec") {
        reasons.push("missing `Spec:` declaration".to_string());
    }

    let declared_gate = declared_bool_line(&snapshot.body, "Gate change");
    if (gate_change || declared_gate == Some(true)) && !owner_ok {
        reasons.push(
            "touches gate paths or declares `Gate change: yes` without the owner's approval label"
                .to_string(),
        );
    }
    if gate_change && declared_gate.is_none() {
        reasons.push("touches gate paths but the body has no `Gate change:` line".to_string());
    }
    let declared_default = declared_bool_line(&snapshot.body, "Changes a default");
    if declared_default == Some(true) && !owner_ok {
        reasons.push(
            "declares `Changes a default: yes` without the owner's approval label".to_string(),
        );
    }
    if risk == "high" && !owner_ok {
        reasons.push(
            "high-risk path or declared high risk without the owner's approval label".to_string(),
        );
    }

    (reasons.is_empty(), reasons, risk, gate_change)
}

/// Python `merge(snapshot)`: the outcome from the merge call's body *and* status.
pub(crate) fn merge(snapshot: &Snapshot) -> Result<MergeOutcome, super::MergeError> {
    let Some(call) = snapshot.merge_call.as_ref() else {
        return Err(super::MergeError("merge call is not available".to_string()));
    };
    let (result, status) = call("merge")?;
    if result.is_object()
        && (result.get("merged") == Some(&Value::Bool(true))
            || result.get("merge_commit_sha").is_some_and(py_truthy))
    {
        return Ok(MergeOutcome {
            merged: true,
            queued: false,
        });
    }
    if snapshot.host == "gitea" {
        if status == 201 {
            return Ok(MergeOutcome {
                merged: false,
                queued: true,
            });
        }
        if status == 200 {
            return Ok(MergeOutcome {
                merged: true,
                queued: false,
            });
        }
    }
    Ok(MergeOutcome {
        merged: false,
        queued: false,
    })
}

/// Python `enqueue(snapshot)`: add an eligible Gitea PR to its base branch's merge queue.
pub(crate) fn enqueue(snapshot: &Snapshot) -> Result<bool, super::MergeError> {
    let Some(call) = snapshot.enqueue_call.as_ref() else {
        return Ok(false);
    };
    let result = call()?;
    Ok(result.is_object()
        && (result.get("state").is_some_and(py_truthy)
            || result.get("position").is_some_and(py_truthy)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MergeOutcome {
    pub merged: bool,
    pub queued: bool,
}

// --------------------------------------------------------------------------- PR-body regexes

/// Python `^` positions under `MULTILINE`: the start of the string and after every `\n`.
fn line_starts(body: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (index, byte) in body.bytes().enumerate() {
        if byte == b'\n' {
            starts.push(index + 1);
        }
    }
    starts
}

/// The offset of the `:` when `^\s*(?:[-*]\s*)?{literal}\s*:` matches at one `^` position.
fn declared_colon_at(body: &str, start: usize, literal: &str) -> Option<usize> {
    let mut index = skip_python_whitespace(body, start);
    if let Some(character) = body[index..].chars().next() {
        if character == '-' || character == '*' {
            index = skip_python_whitespace(body, index + character.len_utf8());
        }
    }
    if starts_with_ascii_case_insensitive(&body[index..], literal) {
        let colon = skip_python_whitespace(body, index + literal.len());
        if body[colon..].starts_with(':') {
            return Some(colon);
        }
    }
    None
}

/// The offset of the `:` in a line whose `^\s*(?:[-*]\s*)?{literal}\s*:` prefix matches.
///
/// Python's `re.search` scans every `^` position, so a line that starts with the literal but is not
/// the declaration (for example the template's `Spec change: no` line before `Spec: none`) must not
/// shadow a later declaration; this iterates lines until the colon requirement is met.
fn declared_colon(body: &str, literal: &str) -> Option<usize> {
    line_starts(body)
        .into_iter()
        .find_map(|start| declared_colon_at(body, start, literal))
}

/// Python `(?im)^\s*(?:[-*]\s*)?{literal}\s*:` search (the `Spec:` declaration).
fn has_declared_line_prefix(body: &str, literal: &str) -> bool {
    declared_colon(body, literal).is_some()
}

/// Python `(?im)^\s*(?:[-*]\s*)?{literal}\s*:\s*(yes|no)\b` search, returning the declared value.
///
/// `re.search` scans every `^` position: a line whose value is not a whole `yes`/`no` word does not
/// end the search, so a later declaration still wins (for example a prose line `Gate change: maybe`
/// before the real `Gate change: yes`). `\s*` can consume newlines in Python, so the skip helpers
/// are the same ones the checker's body regexes use.
fn declared_bool_line(body: &str, literal: &str) -> Option<bool> {
    for start in line_starts(body) {
        let Some(colon) = declared_colon_at(body, start, literal) else {
            continue;
        };
        let value_start = skip_python_whitespace(body, colon + 1);
        let rest = &body[value_start..];
        let (value, length) = if starts_with_ascii_case_insensitive(rest, "yes") {
            (true, 3)
        } else if starts_with_ascii_case_insensitive(rest, "no") {
            (false, 2)
        } else {
            continue;
        };
        let boundary_ok = match rest[length..].chars().next() {
            None => true,
            Some(character) => !(character.is_alphanumeric() || character == '_'),
        };
        if boundary_ok {
            return Some(value);
        }
    }
    None
}

/// Python `re.search(r"(?im)^\s*(?:Fixes|Closes)\s+#(\d+)\b", body)` for snapshot assembly.
pub(crate) fn linked_issue(body: &str) -> Option<i64> {
    linked_issue_number(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::merge::config::policy;
    use serde_json::json;

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
    const OLD: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn base_policy() -> Policy {
        let config = json!({
            "risk": {
                "high_paths": ["auth/", "billing/", "migrations/", "src/api/"],
                "gate_paths": [".github/", "tests/", "docs/spec/"],
                "auto_merge": {
                    "label": "auto-merge",
                    "human_approval_label": "owner-approved",
                    "require_checks": ["ci"],
                    "require_review": true,
                    "review_check": "review"
                }
            }
        });
        policy(&config)
    }

    fn comment(id: i64, created_at: &str, body: &str) -> Comment {
        Comment {
            id,
            author: "impl-bot".to_string(),
            created_at: created_at.to_string(),
            body: body.to_string(),
        }
    }

    fn snapshot() -> Snapshot {
        Snapshot {
            host: "github",
            head: HEAD.to_string(),
            state: serde_json::Value::String("open".to_string()),
            merged: false,
            draft: false,
            mergeable: serde_json::Value::Bool(true),
            body: "Fixes #1\n\nSpec: R-0001\n\nEvidence: x\n".to_string(),
            author: "impl-bot".to_string(),
            labels: vec!["auto-merge".to_string()],
            files: vec!["src/app.ts".to_string()],
            checks: BTreeMap::from([("ci".to_string(), "success".to_string())]),
            approvals: BTreeSet::from(["review-bot".to_string()]),
            changes_requested: BTreeSet::new(),
            comments: Vec::new(),
            issue_labels: vec!["stage:ready".to_string()],
            merge_call: None,
            enqueue_call: None,
        }
    }

    fn eligible(snapshot: Snapshot) -> bool {
        classify(&snapshot, &base_policy(), false).0
    }

    #[test]
    fn review_sets_follow_the_python_comparator() {
        let reviews = vec![
            json!({"id": 1, "user": {"login": "rev"}, "state": "APPROVED", "commit_id": OLD, "submitted_at": "t1"}),
            json!({"id": 2, "user": {"login": "rev"}, "state": "APPROVED", "commit_id": HEAD, "submitted_at": "t2"}),
        ];
        let (approvals, changes) =
            review_sets(&reviews, HEAD, GITHUB_APPROVED, &GITHUB_CHANGES_STATES);
        assert_eq!(approvals, BTreeSet::from(["rev".to_string()]));
        assert!(changes.is_empty());
        let reviews = vec![
            json!({"id": 3, "user": {"login": "rev"}, "state": "APPROVED", "commit_id": HEAD, "submitted_at": "t1"}),
            json!({"id": 4, "user": {"login": "rev"}, "state": "DISMISSED", "commit_id": HEAD, "submitted_at": "t2"}),
        ];
        let (approvals, changes) =
            review_sets(&reviews, HEAD, GITHUB_APPROVED, &GITHUB_CHANGES_STATES);
        assert!(approvals.is_empty() && changes.is_empty());
        let reviews = vec![
            json!({"id": 5, "user": {"login": "rev"}, "state": "APPROVED", "dismissed": true, "commit_id": HEAD, "submitted_at": "t1"}),
        ];
        let (approvals, _) = review_sets(&reviews, HEAD, GITHUB_APPROVED, &GITHUB_CHANGES_STATES);
        assert!(approvals.is_empty());
        let reviews = vec![
            json!({"id": 6, "user": {"login": "rev"}, "state": "REQUEST_CHANGES", "commit_id": HEAD, "submitted_at": "t1"}),
        ];
        let (_, changes) = review_sets(&reviews, HEAD, GITHUB_APPROVED, &GITEA_CHANGES_STATES);
        assert_eq!(changes, BTreeSet::from(["rev".to_string()]));
        let reviews = vec![
            json!({"id": 7, "user": {"login": "old"}, "state": "APPROVED", "commit_id": OLD, "submitted_at": "t1"}),
        ];
        let (approvals, _) = review_sets(&reviews, HEAD, GITHUB_APPROVED, &GITHUB_CHANGES_STATES);
        assert!(approvals.is_empty());
    }

    #[test]
    fn eligible_snapshot_matches_python_self_test_clean_case() {
        assert!(eligible(snapshot()));
    }

    #[test]
    fn required_checks_accept_only_success() {
        let reasons_for = |state: &str| {
            let mut candidate = snapshot();
            candidate.checks = BTreeMap::from([("ci".to_string(), state.to_string())]);
            let (ok, reasons, _, _) = classify(&candidate, &base_policy(), false);
            assert_eq!(ok, state == "success", "{state}");
            reasons
        };
        assert!(reasons_for("success").is_empty());
        // A skipped/neutral lane did not run and is not a pass; the reason names the way out.
        for state in ["neutral", "skipped"] {
            let reasons = reasons_for(state);
            assert_eq!(reasons.len(), 1, "{state}: {reasons:?}");
            assert!(
                reasons[0].contains(&format!("required check `ci` is {state}")),
                "{state}: {reasons:?}"
            );
            assert!(
                reasons[0].contains("only success counts as green"),
                "{state}: {reasons:?}"
            );
            assert!(
                reasons[0]
                    .contains("make the aggregate ci the required context or make the lane run"),
                "{state}: {reasons:?}"
            );
        }
        // Every failing conclusion keeps the original reason text (no hint appended).
        for state in ["failure", "timed_out", "cancelled", "action_required"] {
            assert_eq!(
                reasons_for(state),
                vec![format!("required check `ci` is {state}")]
            );
        }
        // A required check that never reported still blocks the merge.
        let mut missing = snapshot();
        missing.checks = BTreeMap::new();
        let (ok, reasons, _, _) = classify(&missing, &base_policy(), false);
        assert!(!ok);
        assert_eq!(
            reasons,
            vec!["required check `ci` has not reported".to_string()]
        );
    }

    #[test]
    fn review_check_can_replace_native_approval() {
        let mut reviewed = snapshot();
        reviewed.approvals = BTreeSet::from(["impl-bot".to_string()]);
        assert!(!eligible(reviewed));
        let mut with_check = snapshot();
        with_check.approvals = BTreeSet::from(["impl-bot".to_string()]);
        with_check
            .checks
            .insert("review".to_string(), "success".to_string());
        assert!(eligible(with_check));
    }

    #[test]
    fn declared_high_risk_is_sticky_for_the_named_head() {
        let mut current = snapshot();
        current.comments = vec![comment(
            1,
            "2026-01-01T00:00:01Z",
            "<!-- crafty:risk level=high -->",
        )];
        let (ok, reasons, risk, _) = classify(&current, &base_policy(), false);
        assert!(!ok);
        assert_eq!(risk, "high");
        assert!(reasons
            .iter()
            .any(|reason| reason.contains("declared high")));
        let mut old = snapshot();
        old.comments = vec![comment(
            2,
            "2026-01-01T00:00:02Z",
            &format!("<!-- crafty:risk level=high head={OLD} -->"),
        )];
        assert!(eligible(old));
    }

    #[test]
    fn gate_and_default_declarations_need_the_owner_label() {
        let mut gate = snapshot();
        gate.files = vec![".github/workflows/ci.yml".to_string()];
        let (ok, reasons, risk, gate_change) = classify(&gate, &base_policy(), false);
        assert!(!ok);
        assert_eq!(risk, "medium");
        assert!(gate_change);
        assert!(reasons
            .iter()
            .any(|reason| reason.contains("has no `Gate change:` line")));
        gate.body = "Fixes #1\n\nGate change: yes\n".to_string();
        assert!(classify(&gate, &base_policy(), false)
            .1
            .iter()
            .any(|reason| reason.contains("owner")));
        gate.labels.push("owner-approved".to_string());
        assert!(eligible(gate));
        let mut default = snapshot();
        default.body = "Fixes #1\n\nChanges a default: yes - new tool default\n".to_string();
        assert!(classify(&default, &base_policy(), false)
            .1
            .iter()
            .any(|reason| reason.contains("Changes a default")));
        default.labels.push("owner-approved".to_string());
        assert!(eligible(default));
    }

    #[test]
    fn holds_block_on_the_legacy_path() {
        let mut hold = snapshot();
        hold.labels.push("hold:info".to_string());
        assert!(!eligible(hold));
        let mut blocked = snapshot();
        blocked.issue_labels.push("blocked".to_string());
        assert!(!eligible(blocked));
    }

    #[test]
    fn global_globs_and_prefix_normalisation_match_the_checker() {
        let config = json!({
            "risk": {
                "high_paths": ["src/api/**"],
                "gate_paths": [".github/"],
                "auto_merge": {"require_checks": ["ci"]}
            }
        });
        let pol = policy(&config);
        let mut high = snapshot();
        high.files = vec!["src/api/handlers.ts".to_string()];
        assert_eq!(classify(&high, &pol, false).2, "high");
        let mut gate = snapshot();
        gate.files = vec![".github/workflows/ci.yml".to_string()];
        assert_eq!(classify(&gate, &pol, false).2, "medium");
    }

    #[test]
    fn declared_bool_lines_match_python_multiline_regexes() {
        assert_eq!(
            declared_bool_line("Gate change: yes\n", "Gate change"),
            Some(true)
        );
        assert_eq!(
            declared_bool_line("- gate change: NO", "Gate change"),
            Some(false)
        );
        // `\b` only requires that the character after yes/no is not a word character.
        assert_eq!(
            declared_bool_line("Gate change: yes please", "Gate change"),
            Some(true)
        );
        assert_eq!(declared_bool_line("Gate change: yes2", "Gate change"), None);
        assert_eq!(
            declared_bool_line("Gate change:\n yes", "Gate change"),
            Some(true)
        );
        assert_eq!(
            declared_bool_line("  Gate change :  yes", "Gate change"),
            Some(true)
        );
        assert_eq!(declared_bool_line("no gate here", "Gate change"), None);
        assert!(has_declared_line_prefix("Spec: R-0001", "Spec"));
        assert!(!has_declared_line_prefix("Spec R-0001", "Spec"));
        // The PR template puts `Spec change:` before `Spec:`; `re.search` must not stop at the
        // first line that merely starts with the literal.
        assert!(has_declared_line_prefix(
            "Spec change: no\n\nSpec: none\n",
            "Spec"
        ));
        assert!(has_declared_line_prefix(
            "Spec change: yes — docs/spec/workflow.md\n\nSpec: none\n",
            "Spec"
        ));
        assert!(!has_declared_line_prefix("Spec change: no\n", "Spec"));
        assert_eq!(
            declared_bool_line("Gate keeper: x\nGate change: yes\n", "Gate change"),
            Some(true)
        );
        assert_eq!(
            declared_bool_line(
                "Changes requested\nChanges a default: no\n",
                "Changes a default"
            ),
            Some(false)
        );
        // Python re.search keeps scanning after a line whose value is not a whole yes/no word.
        assert_eq!(
            declared_bool_line("Gate change: maybe\nGate change: yes\n", "Gate change"),
            Some(true)
        );
        assert_eq!(
            declared_bool_line("Gate change: yes2\nGate change: yes", "Gate change"),
            Some(true)
        );
        assert_eq!(
            declared_bool_line("Gate change: no\nGate change: yes", "Gate change"),
            Some(false)
        );
        assert_eq!(
            declared_bool_line("Gate change: maybe\n", "Gate change"),
            None
        );
        assert_eq!(
            declared_bool_line(
                "an unrelated line\n\nthe declaration is here: Gate change:\n yes",
                "Gate change"
            ),
            None
        );
    }

    #[test]
    fn trusted_uses_the_first_agent_marker() {
        let verifier = comment(1, "", "<!-- agent:verifier run=x -->");
        assert!(trusted(&verifier, "verifier", None));
        assert!(!trusted(&verifier, "reviewer", None));
        let phase = comment(2, "", "<!-- agent:reviewer phase=code -->");
        assert!(trusted(&phase, "reviewer", Some("code")));
        assert!(!trusted(&phase, "reviewer", Some("plan")));
        let forged = comment(3, "", "<!-- agent:reviewer extra bits here -->");
        assert!(trusted(&forged, "reviewer", None));
        let missing = comment(4, "", "no marker");
        assert!(!trusted(&missing, "reviewer", None));
    }

    #[test]
    fn linked_issue_and_integer_normalisation_match_python() {
        assert_eq!(linked_issue("Fixes #12\n"), Some(12));
        assert_eq!(linked_issue("closes #3"), Some(3));
        assert_eq!(linked_issue("Refs #3"), None);
        assert_eq!(python_int_or_zero(Some(&json!("17"))), 17);
        assert_eq!(python_int_or_zero(Some(&json!(17.9))), 17);
        assert_eq!(python_int_or_zero(Some(&json!("x"))), 0);
        assert_eq!(python_int_or_zero(Some(&json!(null))), 0);
        assert_eq!(python_int_or_zero(None), 0);
    }
}
