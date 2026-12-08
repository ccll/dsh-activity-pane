//! `crafty agent-plan` — the crate replacement for the inline event/trigger parsing that used to
//! live in the generated `agent.yml` workflows (Phase F4, ADR §2: YAML is a DSL, never authored
//! logic).
//!
//! Three modes:
//!
//! - `decide` reads the event JSON (`--event FILE` or `EVENT_JSON`), the event name, the repository,
//!   the host and the manual dispatch inputs, applies the 2.0 trigger contract (manual dispatch,
//!   trusted `stage:planned` label, non-draft same-repo PR, owner/member `/agent <role> [phase]`
//!   comment) and appends the GitHub Actions outputs `roles=`, `target=`, `dry_run=` to
//!   `GITHUB_OUTPUT` (or prints the same decision as JSON with `--json`). The decision logic is the
//!   inline Python's, including the host split (GitHub trusts the sender for every PR trigger; Gitea
//!   also accepts `synchronize` from an untrusted sender) and the fork-PR guard for `/agent`
//!   comments (which shells out to `gh pr view` / `tea api`).
//! - `target` validates a dispatch target (`owner/repo#12` or `https://host/owner/repo/12`) and
//!   checks it names the workflow's repository; the same checks the template used to run in shell.
//! - `plan` extracts the planner plan section from the host comments JSON (or the `gh api --paginate`
//!   JSONL form) into a plan file, selected by the structural markers only.
//!
//! The old inline code remains the semantic baseline: `tests/agent_plan.rs` compares this command
//! against goldens captured from the template history (HEAD before Phase F4) for every event shape,
//! target shape and comment layout. Divergences are limited to the environment being an explicit
//! map and to uncaught-Python failures (a missing `GITHUB_OUTPUT`, an unreadable config, a
//! `fork_pr` exception is still a `true`/fork verdict): those become clean exit-1 reports.

mod args;

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{json, Value};

use crate::host;
use crate::pyjson::{py_str, py_truthy};
use crate::{EXIT_FAIL, EXIT_OK, EXIT_USAGE};

use args::{Args, Mode, UsageError, DECIDE_USAGE, MAIN_USAGE, PLAN_USAGE, TARGET_USAGE};

/// The roles the `/agent` comment accepts (the template's regex menu).
const COMMENT_ROLES: [&str; 6] = [
    "planner",
    "reviewer",
    "implementer",
    "verifier",
    "integrator",
    "researcher",
];

/// TMarker that starts a plan section and the agent marker that says the comment is a planner's.
const PLAN_MARKER: &str = "<!-- crafty:section plan -->";
const PLANNER_MARKER: &str = "<!-- agent:planner";

/// Captured output of one invocation, so CLI behaviour is unit-testable without spawning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub exit: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Outcome {
    fn fail(message: impl Into<String>) -> Self {
        Outcome {
            exit: EXIT_FAIL,
            stdout: String::new(),
            stderr: format!("{}\n", message.into()),
        }
    }

    fn ok() -> Self {
        Outcome {
            exit: EXIT_OK,
            stdout: String::new(),
            stderr: String::new(),
        }
    }
}

/// Run the subcommand, print its output and return the process exit code.
pub fn command(arguments: &[String]) -> i32 {
    let outcome = execute(arguments);
    print!("{}", outcome.stdout);
    eprint!("{}", outcome.stderr);
    outcome.exit
}

/// Run the subcommand against the process environment (tests spawn the binary and set it).
pub fn execute(arguments: &[String]) -> Outcome {
    let parsed = match args::parse_args(arguments) {
        Ok(parsed) => parsed,
        Err(UsageError(message)) => {
            return Outcome {
                exit: EXIT_USAGE,
                stdout: String::new(),
                stderr: format!("crafty agent-plan: {message}\n"),
            };
        }
    };
    if parsed.help {
        let usage = match parsed.mode {
            Some(Mode::Decide) => DECIDE_USAGE,
            Some(Mode::Target) => TARGET_USAGE,
            Some(Mode::Plan) => PLAN_USAGE,
            None => MAIN_USAGE,
        };
        return Outcome {
            exit: EXIT_OK,
            stdout: usage.to_string(),
            stderr: String::new(),
        };
    }
    let env = crate::cli::process_env();
    match parsed.mode {
        None | Some(Mode::Decide) => decide(&parsed, &env),
        Some(Mode::Target) => target(&parsed, &env),
        Some(Mode::Plan) => plan(&parsed),
    }
}

// --------------------------------------------------------------------------- decide

/// A selected one-shot role, serialized exactly like Python's `json.dumps(..., sort_keys=True)`
/// (`{"phase":"<p>","role":"<r>"}`; `phase` sorts before `role`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Selected {
    role: String,
    phase: String,
}

fn selected_json(items: &[Selected]) -> String {
    let rendered: Vec<String> = items
        .iter()
        .map(|item| {
            format!(
                "{{\"phase\":{},\"role\":{}}}",
                serde_json::to_string(&item.phase).unwrap_or_else(|_| "\"\"".to_string()),
                serde_json::to_string(&item.role).unwrap_or_else(|_| "\"\"".to_string())
            )
        })
        .collect();
    format!("[{}]", rendered.join(","))
}

/// The decision context: config values, the parsed event and the trigger inputs.
struct Decision {
    repo: String,
    host: String,
    trusted: Vec<String>,
    roles: Vec<String>,
    event_name: String,
    event: Value,
    manual_role: String,
    manual_phase: String,
    manual_target: String,
    manual_dry: String,
    auto_apply: String,
}

fn config_strings(config: &Value, section: &str, key: &str) -> Vec<String> {
    let Some(object) = config.get(section).and_then(Value::as_object) else {
        return Vec::new();
    };
    let Some(value) = object.get(key) else {
        return Vec::new();
    };
    match value {
        Value::Array(items) => items
            .iter()
            .filter(|item| py_truthy(item))
            .map(|item| py_str(item).trim_start_matches('@').to_string())
            .collect(),
        _ => Vec::new(),
    }
}

/// `str(((event.get("sender") or {}).get("login")) or "").lstrip("@")`.
fn sender(event: &Value) -> String {
    event
        .get("sender")
        .and_then(|sender| sender.get("login"))
        .filter(|value| py_truthy(value))
        .map(py_str)
        .unwrap_or_default()
        .trim_start_matches('@')
        .to_string()
}

/// `issue.get("number") or pull_request.get("number") or ""`.
fn issue_number(event: &Value) -> String {
    let number = event
        .get("issue")
        .and_then(|issue| issue.get("number"))
        .filter(|value| py_truthy(value))
        .or_else(|| {
            event
                .get("pull_request")
                .and_then(|pull| pull.get("number"))
                .filter(|value| py_truthy(value))
        });
    match number {
        Some(value) => py_str(value),
        None => String::new(),
    }
}

/// The label-event name: the event's `label.name`, else a single label on the issue, else empty.
fn label_name(event: &Value) -> String {
    if let Some(name) = event
        .get("label")
        .and_then(|label| label.get("name"))
        .filter(|value| py_truthy(value))
    {
        return py_str(name);
    }
    let labels: Vec<String> = event
        .get("issue")
        .and_then(|issue| issue.get("labels"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| match item.get("name") {
                    Some(name) if py_truthy(name) => py_str(name),
                    _ => String::new(),
                })
                .collect()
        })
        .unwrap_or_default();
    if labels.len() == 1 {
        labels[0].clone()
    } else {
        String::new()
    }
}

/// Python `re.search(r"(?m)^/agent\s+(role)(?:\s+(plan|code))?\s*$", body)`.
fn comment_command(body: &str) -> Option<(String, String)> {
    for line in body.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let Some(rest) = line.strip_prefix("/agent") else {
            continue;
        };
        if !rest.starts_with(char::is_whitespace) {
            continue;
        }
        let rest = rest.trim_start();
        let mut parts = rest.split(char::is_whitespace);
        let Some(role) = parts.next() else {
            continue;
        };
        if !COMMENT_ROLES.contains(&role) {
            continue;
        }
        let phase = parts.next().unwrap_or("");
        if !phase.is_empty() && phase != "plan" && phase != "code" {
            continue;
        }
        if parts.next().is_some() {
            continue;
        }
        return Some((role.to_string(), phase.to_string()));
    }
    None
}

fn manual(decision: &Decision) -> Result<(Vec<Selected>, String, bool), String> {
    let role = decision.manual_role.trim();
    let phase = decision.manual_phase.trim();
    let target = decision.manual_target.trim();
    if !decision.roles.iter().any(|item| item == role) || target.is_empty() {
        return Err("manual role/target is invalid".to_string());
    }
    if role == "reviewer" && phase != "plan" && phase != "code" {
        return Err("reviewer phase must be plan or code".to_string());
    }
    if role != "reviewer" && !phase.is_empty() {
        return Err("phase is only valid for reviewer".to_string());
    }
    if phase == "plan" && !ends_with_number(target) {
        return Err("target must end with #<number> or /<number>".to_string());
    }
    let dry = decision.manual_dry.trim().to_lowercase() != "false";
    Ok((
        vec![Selected {
            role: role.to_string(),
            phase: phase.to_string(),
        }],
        target.to_string(),
        dry,
    ))
}

/// `(#[0-9]+|/[0-9]+)$`.
fn ends_with_number(target: &str) -> bool {
    let bytes = target.as_bytes();
    let mut rest = target;
    let digits = rest
        .chars()
        .rev()
        .take_while(|character| character.is_ascii_digit())
        .count();
    if digits == 0 || digits == rest.len() {
        return false;
    }
    rest = &rest[..rest.len() - digits];
    if rest.ends_with('#') || rest.ends_with('/') {
        return true;
    }
    // A URL form ends with `/<number>` too; the digits are already consumed.
    let _ = bytes;
    false
}

/// The fork-PR guard: `True` means "not a same-repo PR, skip it". It shells out to the host CLI and
/// any failure counts as a fork (the Python `except` branch).
fn fork_pr(host_kind: &str, repo: &str, number: &str) -> bool {
    fork_pr_with(host_kind, repo, number, |command| {
        host::run_command(command)
            .map(|output| (output.code, output.stdout, output.stderr))
            .map_err(|_| ())
    })
}

fn fork_pr_with<F>(host_kind: &str, repo: &str, number: &str, run: F) -> bool
where
    F: Fn(&[String]) -> Result<(i32, String, String), ()>,
{
    if number.is_empty() {
        return false;
    }
    let github = host_kind == "github";
    let command: Vec<String> = if github {
        vec![
            "gh".to_string(),
            "pr".to_string(),
            "view".to_string(),
            number.to_string(),
            "--json".to_string(),
            "headRepositoryOwner,headRepository".to_string(),
        ]
    } else {
        vec![
            "tea".to_string(),
            "api".to_string(),
            // tea exits 0 on 4xx/5xx; `--include` puts the status line on stderr so an HTTP failure
            // keeps the Python `except` branch's verdict (a fork).
            "--include".to_string(),
            format!("/repos/{repo}/pulls/{number}"),
        ]
    };
    let Ok((code, stdout, stderr)) = run(&command) else {
        return true;
    };
    if !github {
        if let Some(status) = host::tea_http_status(&stdout, &stderr) {
            if status >= 400 {
                return true;
            }
        }
    }
    if code != 0 {
        return true;
    }
    let Ok(data) = serde_json::from_str::<Value>(&stdout) else {
        return true;
    };
    if host_kind == "github" {
        let owner = data
            .get("headRepositoryOwner")
            .and_then(|owner| owner.get("login"))
            .filter(|value| py_truthy(value))
            .map(py_str)
            .unwrap_or_default();
        let name = data
            .get("headRepository")
            .and_then(|repository| repository.get("name"))
            .filter(|value| py_truthy(value))
            .map(py_str)
            .unwrap_or_default();
        !(owner.is_empty() || name.is_empty() || format!("{owner}/{name}") == repo)
    } else {
        let full_name = data
            .get("head")
            .and_then(|head| head.get("repo"))
            .and_then(|repository| repository.get("full_name"));
        match full_name {
            None | Some(Value::Null) => false,
            Some(value) => py_str(value) != repo,
        }
    }
}

fn decide(args: &Args, env: &BTreeMap<String, String>) -> Outcome {
    decide_with(args, env, fork_pr)
}

fn decide_with<F>(args: &Args, env: &BTreeMap<String, String>, fork: F) -> Outcome
where
    F: Fn(&str, &str, &str) -> bool,
{
    let event_text = match args.event.as_ref() {
        Some(path) => match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) => {
                return Outcome::fail(format!(
                    "cannot read {path}: {}",
                    crate::pyjson::python_os_error(&error, path)
                ));
            }
        },
        None => env.get("EVENT_JSON").cloned().unwrap_or_default(),
    };
    let event = if event_text.trim().is_empty() {
        json!({})
    } else {
        match serde_json::from_str::<Value>(&event_text) {
            Ok(value) => value,
            Err(error) => {
                return Outcome::fail(format!(
                    "cannot read the event JSON: {}",
                    crate::pyjson::python_json_error(&error, &event_text)
                ));
            }
        }
    };
    let config_path = args
        .config
        .clone()
        .unwrap_or_else(|| ".crafty.json".to_string());
    let config = match crate::cli::load_json(Path::new(&config_path)) {
        Ok(value) => value,
        Err(message) => return Outcome::fail(message),
    };
    let mut roles = config_strings(&config, "workflow", "roles");
    if !roles.iter().any(|role| role == "researcher") {
        roles.push("researcher".to_string());
    }
    let decision = Decision {
        repo: args.repo.clone().unwrap_or_else(|| {
            env.get("REPO")
                .cloned()
                .unwrap_or_default()
                .trim()
                .to_string()
        }),
        host: args
            .host
            .clone()
            .unwrap_or_else(|| env.get("HOST_KIND").cloned().unwrap_or_default())
            .trim()
            .to_lowercase(),
        trusted: config_strings(&config, "workflow", "owners"),
        roles,
        event_name: args.event_name.clone().unwrap_or_else(|| {
            env.get("EVENT_NAME")
                .cloned()
                .unwrap_or_default()
                .trim()
                .to_string()
        }),
        event,
        manual_role: env.get("MANUAL_ROLE").cloned().unwrap_or_default(),
        manual_phase: env.get("MANUAL_PHASE").cloned().unwrap_or_default(),
        manual_target: env.get("MANUAL_TARGET").cloned().unwrap_or_default(),
        manual_dry: env.get("MANUAL_DRY").cloned().unwrap_or_default(),
        auto_apply: env.get("AUTO_APPLY").cloned().unwrap_or_default(),
    };
    let host_kind = if decision.host == "github" {
        "github"
    } else {
        "gitea"
    };
    let mut selected: Vec<Selected> = Vec::new();
    let mut target = String::new();
    let mut dry_run = true;
    let action = decision
        .event
        .get("action")
        .filter(|value| py_truthy(value))
        .map(py_str)
        .unwrap_or_default();

    if decision.event_name == "workflow_dispatch" {
        match manual(&decision) {
            Ok((items, value, dry)) => {
                selected = items;
                target = value;
                dry_run = dry;
            }
            Err(message) => return Outcome::fail(message),
        }
    } else if decision.event_name == "issues" && action == "labeled" {
        if label_name(&decision.event) == "stage:planned"
            && decision.trusted.contains(&sender(&decision.event))
        {
            let number = issue_number(&decision.event);
            if !number.is_empty() {
                selected = vec![Selected {
                    role: "reviewer".to_string(),
                    phase: "plan".to_string(),
                }];
                target = format!("{}#{}", decision.repo, number);
            }
        }
    } else if decision.event_name == "pull_request_target" {
        let pull = decision
            .event
            .get("pull_request")
            .cloned()
            .unwrap_or(json!({}));
        let head = pull
            .get("head")
            .and_then(|head| head.get("repo"))
            .and_then(|repository| repository.get("full_name"))
            .filter(|value| py_truthy(value))
            .map(py_str)
            .unwrap_or_default();
        let from = sender(&decision.event);
        let trusted = decision.trusted.contains(&from);
        let selected_for = if host_kind == "github" {
            matches!(action.as_str(), "opened" | "reopened" | "ready_for_review")
                && pull.get("draft") != Some(&Value::Bool(true))
                && head == decision.repo
                && trusted
        } else {
            matches!(
                action.as_str(),
                "opened" | "reopened" | "ready_for_review" | "synchronize" | "synchronized"
            ) && pull.get("draft") != Some(&Value::Bool(true))
                && head == decision.repo
                && (trusted || action == "synchronize" || action == "synchronized")
        };
        if selected_for {
            let number = pull
                .get("number")
                .filter(|value| py_truthy(value))
                .map(py_str)
                .unwrap_or_default();
            if !number.is_empty() {
                selected = vec![
                    Selected {
                        role: "verifier".to_string(),
                        phase: String::new(),
                    },
                    Selected {
                        role: "reviewer".to_string(),
                        phase: "code".to_string(),
                    },
                ];
                target = format!("{}#{}", decision.repo, number);
            }
        }
    } else if decision.event_name == "issue_comment" && action == "created" {
        let comment = decision.event.get("comment").cloned().unwrap_or(json!({}));
        let association = comment
            .get("author_association")
            .filter(|value| py_truthy(value))
            .map(py_str)
            .unwrap_or_default()
            .to_uppercase();
        let body = comment
            .get("body")
            .filter(|value| py_truthy(value))
            .map(py_str)
            .unwrap_or_default();
        let command = comment_command(&body);
        if let Some((role, phase)) = command {
            let assigned = association == "OWNER" || association == "MEMBER";
            let role_known = decision.roles.contains(&role);
            let phase_valid = if role == "reviewer" {
                phase == "plan" || phase == "code"
            } else {
                phase.is_empty()
            };
            if assigned && role_known && phase_valid {
                let number = issue_number(&decision.event);
                if !number.is_empty() {
                    let pull_request = decision
                        .event
                        .get("issue")
                        .and_then(|issue| issue.get("pull_request"));
                    let is_pr = matches!(pull_request, Some(value) if !value.is_null());
                    if !(is_pr && fork(host_kind, &decision.repo, &number)) {
                        selected = vec![Selected { role, phase }];
                        target = format!("{}#{}", decision.repo, number);
                    }
                }
            }
        }
    }
    if decision.event_name != "workflow_dispatch" {
        dry_run = decision.auto_apply.trim().to_lowercase() != "true";
    }

    let roles_json = selected_json(&selected);
    let roles_value: Value = serde_json::from_str(&roles_json).unwrap_or_else(|_| json!([]));
    if args.json {
        let rendered = json!({
            "roles": roles_value,
            "target": target,
            "dry_run": dry_run,
        });
        return Outcome {
            exit: EXIT_OK,
            stdout: format!("{rendered}\n"),
            stderr: String::new(),
        };
    }
    let outputs_path = args
        .outputs
        .clone()
        .or_else(|| env.get("GITHUB_OUTPUT").cloned());
    let Some(outputs_path) = outputs_path else {
        return Outcome::fail("GITHUB_OUTPUT is not set; pass --outputs FILE or --json");
    };
    use std::io::Write;
    let opened = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&outputs_path);
    let mut handle = match opened {
        Ok(handle) => handle,
        Err(error) => {
            return Outcome::fail(format!(
                "cannot write {outputs_path}: {}",
                crate::pyjson::python_os_error(&error, &outputs_path)
            ));
        }
    };
    let text = format!(
        "roles={roles_json}\ntarget={target}\ndry_run={}\n",
        if dry_run { "true" } else { "false" }
    );
    if let Err(error) = handle.write_all(text.as_bytes()) {
        return Outcome::fail(format!(
            "cannot write {outputs_path}: {}",
            crate::pyjson::python_os_error(&error, &outputs_path)
        ));
    }
    Outcome::ok()
}

// --------------------------------------------------------------------------- target

fn target(args: &Args, env: &BTreeMap<String, String>) -> Outcome {
    let Some(value) = args
        .target
        .clone()
        .or_else(|| env.get("TARGET").cloned())
        .filter(|value| !value.trim().is_empty())
    else {
        return Outcome {
            exit: EXIT_USAGE,
            stdout: String::new(),
            stderr: format!("crafty agent-plan: {TARGET_USAGE}"),
        };
    };
    let repo_expected = args
        .repo
        .clone()
        .or_else(|| env.get("GITHUB_REPOSITORY").cloned())
        .unwrap_or_default();
    match validate_target(&value, &repo_expected) {
        Ok(()) => Outcome::ok(),
        Err(message) => Outcome::fail(message),
    }
}

fn validate_target(value: &str, repo_expected: &str) -> Result<(), String> {
    if !target_suffix(value) {
        return Err(
            "target must be owner/repo#<number> or an issue/PR URL; query/fragment tails are rejected"
                .to_string(),
        );
    }
    let repo = target_repo(value);
    if !repo.contains('/') {
        return Err("target must name owner/repo".to_string());
    }
    if !repo_expected.is_empty() && repo != repo_expected {
        return Err(format!(
            "target repo '{repo}' != workflow repo '{repo_expected}'"
        ));
    }
    Ok(())
}

/// `(#[0-9]+|https?://[^/]+/[^/]+/[^/]+/[0-9]+)$`.
fn target_suffix(value: &str) -> bool {
    let digits = value.len() - value.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    if digits == 0 || digits == value.len() {
        return false;
    }
    let head = &value[..value.len() - digits];
    if head.ends_with('#') {
        return true;
    }
    let Some(before) = head.strip_suffix('/') else {
        return false;
    };
    let Some(rest) = before
        .strip_prefix("https://")
        .or_else(|| before.strip_prefix("http://"))
    else {
        return false;
    };
    let segments: Vec<&str> = rest.split('/').collect();
    segments.len() == 3 && segments.iter().all(|segment| !segment.is_empty())
}

/// `^(?:https?://[^/]+/)?([^/#]+/[^/#]+)`, first match only.
fn target_repo(value: &str) -> String {
    let rest = if let Some(rest) = value.strip_prefix("https://") {
        match rest.split_once('/') {
            Some((_host, path)) => path,
            None => return String::new(),
        }
    } else if let Some(rest) = value.strip_prefix("http://") {
        match rest.split_once('/') {
            Some((_host, path)) => path,
            None => return String::new(),
        }
    } else {
        value
    };
    let mut segments = rest.splitn(3, '/');
    let first = segments.next().unwrap_or("");
    let second = segments.next().unwrap_or("");
    let first_clean: String = first
        .chars()
        .take_while(|c| *c != '#' && *c != '/')
        .collect();
    let second_clean: String = second
        .chars()
        .take_while(|c| *c != '#' && *c != '/')
        .collect();
    if first_clean.is_empty() || second_clean.is_empty() {
        String::new()
    } else {
        format!("{first_clean}/{second_clean}")
    }
}

// --------------------------------------------------------------------------- plan

fn plan(args: &Args) -> Outcome {
    let (Some(comments_path), Some(output_path)) = (args.comments.as_ref(), args.output.as_ref())
    else {
        return Outcome {
            exit: EXIT_USAGE,
            stdout: String::new(),
            stderr: format!("crafty agent-plan: {PLAN_USAGE}"),
        };
    };
    let text = match std::fs::read_to_string(comments_path) {
        Ok(text) => text,
        Err(error) => {
            return Outcome::fail(format!(
                "cannot read {comments_path}: {}",
                crate::pyjson::python_os_error(&error, comments_path)
            ));
        }
    };
    let comments = match parse_comments(&text) {
        Ok(comments) => comments,
        Err(message) => return Outcome::fail(format!("cannot read {comments_path}: {message}")),
    };
    let selected = comments
        .iter()
        .rfind(|body| body.contains(PLAN_MARKER) && body.contains(PLANNER_MARKER));
    let Some(selected) = selected else {
        return Outcome::fail("no planner plan comment");
    };
    let Some(start) = selected.find(PLAN_MARKER) else {
        return Outcome::fail("no planner plan comment");
    };
    let start = start + PLAN_MARKER.len();
    let end = selected[start..]
        .find("<!-- crafty:section")
        .map(|offset| start + offset)
        .unwrap_or(selected.len());
    let plan = format!("{PLAN_MARKER}{}", &selected[start..end]);
    if let Err(error) = std::fs::write(output_path, plan) {
        return Outcome::fail(format!(
            "cannot write {output_path}: {}",
            crate::pyjson::python_os_error(&error, output_path)
        ));
    }
    Outcome::ok()
}

/// Read comments as a JSON array (`tea api`) or one object per line (`gh api --paginate --jq`).
fn parse_comments(text: &str) -> Result<Vec<String>, String> {
    let mut bodies = Vec::new();
    let trimmed = text.trim_start();
    if trimmed.starts_with('[') {
        let value: Value = serde_json::from_str(trimmed)
            .map_err(|error| crate::pyjson::python_json_error(&error, trimmed))?;
        let items = value
            .as_array()
            .ok_or_else(|| "comments must be a JSON array".to_string())?;
        for item in items {
            bodies.push(comment_body(item));
        }
        return Ok(bodies);
    }
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let value: Value = serde_json::from_str(line)
            .map_err(|error| crate::pyjson::python_json_error(&error, line))?;
        bodies.push(comment_body(&value));
    }
    Ok(bodies)
}

fn comment_body(value: &Value) -> String {
    value
        .get("body")
        .filter(|body| py_truthy(body))
        .map(py_str)
        .unwrap_or_default()
}

// --------------------------------------------------------------------------- unit tests

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn env(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect()
    }

    impl Args {
        // A tiny builder to keep the test-only `Args` readable.
        fn for_test(mode: Option<Mode>) -> Args {
            Args {
                mode,
                ..Args::default()
            }
        }
    }

    fn config_path() -> PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let count = COUNTER.fetch_add(1, Ordering::SeqCst);
        let directory = std::env::temp_dir().join(format!(
            "crafty-agent-plan-unit-{}-{count}",
            std::process::id()
        ));
        std::fs::create_dir_all(&directory).expect("temp dir");
        let path = directory.join(".crafty.json");
        std::fs::write(
            &path,
            r#"{"workflow":{"owners":["owner","@second"],"roles":["planner","reviewer","implementer","verifier","integrator"]}}"#,
        )
        .expect("config");
        path
    }

    fn decide_event(event: &str, event_name: &str, extra: &[(&str, &str)]) -> Outcome {
        let path = config_path();
        let output = path.parent().unwrap().join("github-output");
        let _ = std::fs::remove_file(&output);
        std::fs::write(&output, "").expect("output file");
        let mut args = Args::for_test(None);
        args.config = Some(path.to_string_lossy().into_owned());
        args.repo = Some("owner/repo".to_string());
        args.outputs = Some(output.to_string_lossy().into_owned());
        let mut environment = env(&[
            ("EVENT_JSON", event),
            ("EVENT_NAME", event_name),
            ("REPO", "owner/repo"),
            ("HOST_KIND", "gitea"),
            ("GITHUB_OUTPUT", &output.to_string_lossy()),
        ]);
        for (key, value) in extra {
            environment.insert((*key).to_string(), (*value).to_string());
        }
        let outcome = decide_with(&args, &environment, |_host, _repo, _number| false);
        let outputs = std::fs::read_to_string(&output).unwrap_or_default();
        Outcome {
            exit: outcome.exit,
            stdout: format!("{}{outputs}", outcome.stdout),
            stderr: outcome.stderr,
        }
    }

    #[test]
    fn manual_dispatch_validates_like_the_inline_parser() {
        let outcome = decide_event(
            "{}",
            "workflow_dispatch",
            &[
                ("MANUAL_ROLE", "reviewer"),
                ("MANUAL_PHASE", "plan"),
                ("MANUAL_TARGET", "owner/repo#12"),
                ("MANUAL_DRY", "false"),
            ],
        );
        assert_eq!(outcome.exit, EXIT_OK);
        assert!(outcome
            .stdout
            .contains("roles=[{\"phase\":\"plan\",\"role\":\"reviewer\"}]"));
        assert!(outcome.stdout.contains("dry_run=false"));
        assert_eq!(
            decide_event(
                "{}",
                "workflow_dispatch",
                &[
                    ("MANUAL_ROLE", "reviewer"),
                    ("MANUAL_PHASE", ""),
                    ("MANUAL_TARGET", "owner/repo#12"),
                ],
            )
            .stderr,
            "reviewer phase must be plan or code\n"
        );
    }

    #[test]
    fn label_and_pr_events_select_the_expected_roles() {
        let labeled = decide_event(
            r#"{"action":"labeled","sender":{"login":"owner"},"label":{"name":"stage:planned"},"issue":{"number":7}}"#,
            "issues",
            &[],
        );
        assert!(labeled
            .stdout
            .contains("roles=[{\"phase\":\"plan\",\"role\":\"reviewer\"}]"));
        assert!(labeled.stdout.contains("target=owner/repo#7"));
        let synchronize = decide_event(
            r#"{"action":"synchronize","sender":{"login":"stranger"},"pull_request":{"number":12,"draft":false,"head":{"repo":{"full_name":"owner/repo"}}}}"#,
            "pull_request_target",
            &[],
        );
        assert!(synchronize.stdout.contains("role\":\"verifier\""));
        assert!(synchronize.stdout.contains("dry_run=true"));
        let apply = decide_event(
            r#"{"action":"synchronize","sender":{"login":"stranger"},"pull_request":{"number":12,"draft":false,"head":{"repo":{"full_name":"owner/repo"}}}}"#,
            "pull_request_target",
            &[("AUTO_APPLY", "true")],
        );
        assert!(apply.stdout.contains("dry_run=false"));
    }

    #[test]
    fn comment_parser_matches_the_multiline_regex() {
        assert_eq!(
            comment_command("/agent reviewer plan"),
            Some(("reviewer".to_string(), "plan".to_string()))
        );
        assert_eq!(
            comment_command("prefix\n/agent implementer\nsuffix"),
            Some(("implementer".to_string(), String::new()))
        );
        assert_eq!(comment_command(" /agent planner"), None);
        assert_eq!(comment_command("/agent planner extra"), None);
        assert_eq!(comment_command("/agent checker"), None);
    }

    #[test]
    fn target_validation_matches_the_template_shell() {
        assert!(validate_target("owner/repo#12", "owner/repo").is_ok());
        assert_eq!(
            validate_target("owner/repo", "owner/repo").expect_err("no number"),
            "target must be owner/repo#<number> or an issue/PR URL; query/fragment tails are rejected"
        );
        assert_eq!(
            validate_target("owner/repo#12?x=1", "owner/repo").expect_err("query tail"),
            "target must be owner/repo#<number> or an issue/PR URL; query/fragment tails are rejected"
        );
        assert_eq!(
            validate_target("other/repo#3", "owner/repo").expect_err("other repo"),
            "target repo 'other/repo' != workflow repo 'owner/repo'"
        );
    }

    #[test]
    fn plan_extraction_selects_the_last_planner_section() {
        let directory =
            std::env::temp_dir().join(format!("crafty-agent-plan-plan-{}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("temp dir");
        let comments = directory.join("comments.json");
        let output = directory.join("plan.md");
        std::fs::write(
            &comments,
            serde_json::to_string(&json!([
                {"body": format!("{PLAN_MARKER}\nfirst\n<!-- agent:planner:1 -->\n")},
                {"body": format!("{PLAN_MARKER}\nsecond\n<!-- agent:planner:2 -->\n")}
            ]))
            .unwrap(),
        )
        .expect("comments");
        let mut args = Args::for_test(Some(Mode::Plan));
        args.comments = Some(comments.to_string_lossy().into_owned());
        args.output = Some(output.to_string_lossy().into_owned());
        let outcome = plan(&args);
        assert_eq!(outcome.exit, EXIT_OK);
        assert_eq!(
            std::fs::read_to_string(&output).expect("plan"),
            format!("{PLAN_MARKER}\nsecond\n<!-- agent:planner:2 -->\n")
        );
    }
}
