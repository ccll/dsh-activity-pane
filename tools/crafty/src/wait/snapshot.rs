//! Pure snapshot/verdict logic for `crafty wait` (no network, no subprocesses).
//!
//! This ports `pr_wait.py`'s snapshot assembly (`merge_checks`, `review_decision`,
//! `github_snapshot_from`, `gitea_snapshot_from`), its evidence rules (`summarise`) and its verdict
//! lines (`verdict`, `waiting_line`, `signature`) so the differential harness and the Rust self-test
//! can exercise them without a host. The host adapters in `wait::host` only fetch the payloads.
//!
//! Evidence rules inherited from the baseline: no reported check, a queued/running check, a
//! `skipped`/`neutral`/stale conclusion, and a required check from `.crafty.json` the host does not
//! report are all *not* a pass; an approval or change request counts only for the head it was
//! submitted on and the latest review per reviewer decides. `--until green` needs every reported
//! check to be a real pass; `--until ready` also needs the PR out of draft, mergeable and approved
//! on the current head.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::pyjson::{py_str, py_truthy};

pub(crate) const FAIL_CONCLUSIONS: [&str; 5] = [
    "failure",
    "timed_out",
    "cancelled",
    "action_required",
    "startup_failure",
];
pub(crate) const PENDING_STATUSES: [&str; 5] =
    ["queued", "in_progress", "waiting", "requested", "pending"];
pub(crate) const GITHUB_APPROVED: &str = "APPROVED";
pub(crate) const GITHUB_CHANGES_STATES: [&str; 1] = ["CHANGES_REQUESTED"];
pub(crate) const GITEA_CHANGES_STATES: [&str; 2] = ["REQUEST_CHANGES", "CHANGES_REQUESTED"];
pub(crate) const DISMISSED: &str = "DISMISSED";

/// A check map that preserves Python dict insertion order: re-assigning an existing key keeps its
/// original position (the `--json` output prints the checks in this order).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Checks {
    entries: Vec<(String, String)>,
}

impl Checks {
    pub(crate) fn new() -> Self {
        Checks {
            entries: Vec::new(),
        }
    }

    pub(crate) fn insert(&mut self, name: String, state: String) {
        if let Some(entry) = self.entries.iter_mut().find(|(key, _)| *key == name) {
            entry.1 = state;
        } else {
            self.entries.push((name, state));
        }
    }

    pub(crate) fn setdefault(&mut self, name: String, state: String) {
        if !self.entries.iter().any(|(key, _)| *key == name) {
            self.entries.push((name, state));
        }
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.entries
            .iter()
            .map(|(name, state)| (name.as_str(), state.as_str()))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// One observation of a pull request: `pr_wait.py`'s snapshot dict.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Snapshot {
    pub host: &'static str,
    pub number: Value,
    pub head: String,
    pub draft: bool,
    pub mergeable: Value,
    pub checks: Checks,
    pub review: &'static str,
    pub url: String,
}

fn state_text(value: &Value) -> String {
    py_str(value)
}

pub(crate) fn check_run_state(item: &Value) -> String {
    if item.get("status").and_then(Value::as_str) != Some("completed") {
        return match item.get("status") {
            Some(value) if py_truthy(value) => state_text(value),
            _ => "pending".to_string(),
        };
    }
    match item.get("conclusion") {
        Some(value) if py_truthy(value) => state_text(value),
        _ => "pending".to_string(),
    }
}

pub(crate) fn status_check_state(item: &Value) -> String {
    let state = ["state", "status"]
        .iter()
        .filter_map(|key| item.get(*key))
        .find(|value| py_truthy(value))
        .map(state_text)
        .unwrap_or_else(|| "pending".to_string())
        .to_lowercase();
    match state.as_str() {
        "success" => "success".to_string(),
        "failure" | "error" => "failure".to_string(),
        _ => "pending".to_string(),
    }
}

/// Merge check-runs with legacy commit statuses; a check-run names the modern verdict.
pub(crate) fn merge_checks(check_runs: &[Value], statuses: &[Value]) -> Checks {
    let mut checks = Checks::new();
    for item in check_runs {
        if let Some(name) = item.get("name").filter(|value| py_truthy(value)) {
            checks.insert(py_str(name), check_run_state(item));
        }
    }
    for item in statuses {
        let name = ["context", "name"]
            .iter()
            .filter_map(|key| item.get(*key))
            .find(|value| py_truthy(value))
            .map(py_str)
            .unwrap_or_else(|| "status".to_string());
        checks.setdefault(name, status_check_state(item));
    }
    checks
}

/// State of the review on `head`: latest review per reviewer, old-head reviews ignored.
pub(crate) fn review_decision(
    reviews: &[Value],
    head: &str,
    approved_state: &str,
    changes_states: &[&str],
) -> &'static str {
    let mut latest: std::collections::HashMap<String, ((String, i64), String)> =
        std::collections::HashMap::new();
    for review in reviews {
        let Some(login) = review
            .get("user")
            .and_then(Value::as_object)
            .and_then(|user| user.get("login"))
            .filter(|value| py_truthy(value))
            .map(py_str)
        else {
            continue;
        };
        if let Some(commit) = review.get("commit_id") {
            if py_truthy(commit) && commit != &Value::String(head.to_string()) {
                continue;
            }
        }
        let Some(state) = review.get("state").and_then(Value::as_str) else {
            continue;
        };
        if state != approved_state && !changes_states.contains(&state) && state != DISMISSED {
            continue;
        }
        let dismissed = review.get("dismissed").is_some_and(py_truthy)
            || review.get("stale").is_some_and(py_truthy)
            || state == DISMISSED;
        let state = if dismissed {
            DISMISSED.to_string()
        } else if state == approved_state {
            approved_state.to_string()
        } else {
            state.to_string()
        };
        let stamp = ["submitted_at", "created_at"]
            .iter()
            .filter_map(|key| review.get(*key))
            .find(|value| py_truthy(value))
            .map(py_str)
            .unwrap_or_default();
        let id = review
            .get("id")
            .filter(|value| py_truthy(value))
            .and_then(crate::pyjson::python_int)
            .unwrap_or(0);
        let order = (stamp, id);
        match latest.get(&login) {
            Some((existing, _)) if order < *existing => {}
            _ => {
                latest.insert(login, (order, state));
            }
        }
    }
    let states: Vec<&str> = latest.values().map(|(_, state)| state.as_str()).collect();
    if states.iter().any(|state| changes_states.contains(state)) {
        "changes_requested"
    } else if states.contains(&approved_state) {
        "approved"
    } else {
        "pending"
    }
}

fn head_sha(pr: &Value) -> Option<String> {
    pr.get("head")
        .and_then(Value::as_object)
        .and_then(|head| head.get("sha"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

pub(crate) fn snapshot_number(pr: &Value) -> Value {
    pr.get("number").cloned().unwrap_or(Value::from(0))
}

/// Assemble a GitHub snapshot from already-fetched payloads; no network, so it is testable.
pub(crate) fn github_snapshot_from(
    pr: &Value,
    check_runs: &[Value],
    statuses: &[Value],
    reviews: &[Value],
) -> Option<Snapshot> {
    let head = head_sha(pr)?;
    Some(Snapshot {
        host: "github",
        number: snapshot_number(pr),
        head: head.clone(),
        draft: pr.get("draft").is_some_and(py_truthy),
        mergeable: pr.get("mergeable").cloned().unwrap_or(Value::Null),
        checks: merge_checks(check_runs, statuses),
        review: review_decision(reviews, &head, GITHUB_APPROVED, &GITHUB_CHANGES_STATES),
        url: pr
            .get("html_url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    })
}

/// Assemble a Gitea snapshot from already-fetched payloads; no network, so it is testable.
pub(crate) fn gitea_snapshot_from(
    pr: &Value,
    statuses: &[Value],
    reviews: &[Value],
) -> Option<Snapshot> {
    let head = head_sha(pr)?;
    Some(Snapshot {
        host: "gitea",
        number: snapshot_number(pr),
        head: head.clone(),
        draft: pr.get("draft").is_some_and(py_truthy),
        mergeable: pr.get("mergeable").cloned().unwrap_or(Value::Null),
        checks: merge_checks(&[], statuses),
        review: review_decision(reviews, &head, GITHUB_APPROVED, &GITEA_CHANGES_STATES),
        url: pr
            .get("html_url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    })
}

/// The evidence summary for one snapshot (`summarise` in the Python tool).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Summary {
    pub green: bool,
    pub ready: bool,
    pub attention: bool,
    pub failing: Vec<String>,
    pub pending: Vec<String>,
    pub inconclusive: Vec<String>,
    pub missing: Vec<String>,
    pub passed: Vec<String>,
    pub draft: bool,
    pub mergeable: Value,
    pub review: &'static str,
}

pub(crate) fn summarise(snapshot: &Snapshot, required: &[String]) -> Summary {
    let mut failing = Vec::new();
    let mut pending = Vec::new();
    let mut passed = Vec::new();
    let mut inconclusive = Vec::new();
    for (name, state) in snapshot.checks.iter() {
        if FAIL_CONCLUSIONS.contains(&state) {
            failing.push(name.to_string());
        } else if state.is_empty() || state == "pending" || PENDING_STATUSES.contains(&state) {
            pending.push(name.to_string());
        } else if state == "success" {
            passed.push(name.to_string());
        } else {
            inconclusive.push(name.to_string());
        }
    }
    failing.sort();
    pending.sort();
    passed.sort();
    inconclusive.sort();
    let known: BTreeSet<&str> = snapshot.checks.iter().map(|(name, _)| name).collect();
    let mut missing: Vec<String> = required
        .iter()
        .filter(|name| !known.contains(name.as_str()))
        .cloned()
        .collect();
    missing.sort();
    let green = !snapshot.checks.is_empty()
        && failing.is_empty()
        && pending.is_empty()
        && inconclusive.is_empty()
        && missing.is_empty();
    let mergeable_false = snapshot.mergeable == Value::Bool(false);
    let attention =
        !failing.is_empty() || snapshot.review == "changes_requested" || mergeable_false;
    let ready = green && !snapshot.draft && !mergeable_false && snapshot.review == "approved";
    Summary {
        green,
        ready,
        attention,
        failing,
        pending,
        inconclusive,
        missing,
        passed,
        draft: snapshot.draft,
        mergeable: snapshot.mergeable.clone(),
        review: snapshot.review,
    }
}

pub(crate) fn waiting_line(head: &str, state: &Summary) -> String {
    let mut reasons = Vec::new();
    if !state.pending.is_empty() {
        reasons.push(format!(
            "pending checks: {}",
            state
                .pending
                .iter()
                .take(6)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if !state.inconclusive.is_empty() {
        reasons.push(format!(
            "checks with no verdict (skipped/neutral): {}",
            state
                .inconclusive
                .iter()
                .take(6)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if !state.missing.is_empty() {
        reasons.push(format!(
            "required checks not reported: {}",
            state
                .missing
                .iter()
                .take(6)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if reasons.is_empty() {
        reasons.push("no checks reported yet".to_string());
    }
    format!("waiting {head}: {}", reasons.join("; "))
}

/// Return `(exit_code, state_word, lines)` for one observation.
pub(crate) fn verdict(
    snapshot: &Snapshot,
    until: &str,
    required: &[String],
) -> (i32, &'static str, Vec<String>) {
    let state = summarise(snapshot, required);
    let head: String = snapshot.head.chars().take(10).collect();
    if !state.failing.is_empty() {
        return (
            1,
            "attention",
            vec![format!(
                "red     {head}: failing checks: {}",
                state.failing.join(", ")
            )],
        );
    }
    if snapshot.mergeable == Value::Bool(false) {
        return (
            1,
            "attention",
            vec![format!(
                "blocked {head}: merge conflict with the base branch (rebase onto the base; never merge the base into the branch)"
            )],
        );
    }
    if snapshot.review == "changes_requested" {
        return (
            1,
            "attention",
            vec![format!(
                "review  {head}: changes requested (fix or answer, then resolve the threads)"
            )],
        );
    }
    if !state.green {
        return (4, "pending", vec![waiting_line(&head, &state)]);
    }
    if until == "green" {
        return (
            0,
            "green",
            vec![format!(
                "green   {head}: every reported check passed ({} check(s))",
                state.passed.len()
            )],
        );
    }
    if snapshot.draft {
        return (
            4,
            "draft",
            vec![format!(
                "green   {head}: checks passed, but the PR is still a draft"
            )],
        );
    }
    if snapshot.mergeable == Value::Null {
        return (
            4,
            "pending",
            vec![format!(
                "green   {head}: checks passed, mergeability not reported yet"
            )],
        );
    }
    if snapshot.review == "pending" {
        return (
            4,
            "pending",
            vec![format!(
                "green   {head}: checks passed; waiting for an approving review on this head"
            )],
        );
    }
    (
        0,
        "ready",
        vec![format!(
            "ready   {head}: green, mergeable, approved on this head — run the task-end merge decision"
        )],
    )
}

/// Canonical identity of one observation: the watcher prints only when this changes.
pub(crate) fn signature(snapshot: &Snapshot, state_word: &str) -> String {
    let mut checks: Vec<(String, String)> = snapshot
        .checks
        .iter()
        .map(|(name, state)| (name.to_string(), state.to_string()))
        .collect();
    checks.sort();
    format!(
        "{{\"checks\":{{{}}},\"draft\":{},\"head\":{},\"mergeable\":{},\"review\":{},\"state\":{}}}",
        checks
            .iter()
            .map(|(name, state)| format!("{}:{}", crate::pyjson::quote(name), crate::pyjson::quote(state)))
            .collect::<Vec<_>>()
            .join(","),
        snapshot.draft,
        crate::pyjson::quote(&snapshot.head),
        compact_json(&snapshot.mergeable),
        crate::pyjson::quote(snapshot.review),
        crate::pyjson::quote(state_word)
    )
}

/// Compact JSON for scalar snapshot values (the `--json` output and the signature).
pub(crate) fn compact_json(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(true) => "true".to_string(),
        Value::Bool(false) => "false".to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => crate::pyjson::quote(text),
        other => other.to_string(),
    }
}
