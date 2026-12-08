//! `crafty audit` — the fixed-title dependency-audit issue upsert (Phase F4).
//!
//! Replaces the `urllib` heredoc in `crafty/templates/collab/gitea/dependency-audit.yml`. Gitea has
//! no Dependabot; the scheduled lane runs the project's audit command and keeps ONE open issue
//! labelled `dependencies`:
//!
//! - a clean run (exit 0) comments "Audit is clean again" and closes the issue;
//! - findings (non-zero exit with output) comment the quoted output or open the issue with the
//!   `dependencies` label id;
//! - a failed command that printed nothing is a tooling failure, never a clean tree: the issue stays
//!   open and names the exit code and the run URL.
//!
//! The toolkit stays free of HTTP/TLS: every read/write is a `tea api` subprocess. The inline Python
//! remains the semantic baseline (fixtures captured from the template history at HEAD before Phase
//! F4); `tests/audit.rs` replays the same API decisions and comment bodies against a fake `tea`.
//! Documented divergences are the transport and the error wording for an uncaught Python failure
//! (the port reports a clean exit-1 message).

mod args;

use serde_json::{json, Value};
use std::collections::BTreeMap;

use crate::host;
use crate::pyjson::{py_str, py_truthy};
use crate::release::percent_encode;
use crate::{EXIT_FAIL, EXIT_OK, EXIT_USAGE};

use args::{Args, UsageError, USAGE};

const DEFAULT_TITLE: &str = "dependency audit: outdated or vulnerable dependencies";
const DEFAULT_LABEL: &str = "dependencies";
/// The inline Python truncated quoted findings at 60000 characters.
const FINDINGS_LIMIT: usize = 60000;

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

    fn ok(stdout: impl Into<String>) -> Self {
        Outcome {
            exit: EXIT_OK,
            stdout: stdout.into(),
            stderr: String::new(),
        }
    }
}

type Runner<'a> = &'a dyn Fn(&[String]) -> Result<(i32, String, String), String>;

pub fn command(arguments: &[String]) -> i32 {
    let outcome = execute(arguments);
    print!("{}", outcome.stdout);
    eprint!("{}", outcome.stderr);
    outcome.exit
}

pub fn execute(arguments: &[String]) -> Outcome {
    let parsed = match args::parse_args(arguments) {
        Ok(parsed) => parsed,
        Err(UsageError(message)) => {
            return Outcome {
                exit: EXIT_USAGE,
                stdout: String::new(),
                stderr: format!("crafty audit: {message}\n"),
            };
        }
    };
    if parsed.help {
        return Outcome {
            exit: EXIT_OK,
            stdout: USAGE.to_string(),
            stderr: String::new(),
        };
    }
    let env = crate::cli::process_env();
    let runner = |command: &[String]| -> Result<(i32, String, String), String> {
        host::run_command(command)
            .map(|output| (output.code, output.stdout, output.stderr))
            .map_err(|error| error.report_message())
    };
    run(&parsed, &env, &runner)
}

// --------------------------------------------------------------------------- plumbing

fn repo_of(args: &Args, env: &BTreeMap<String, String>) -> Result<String, Outcome> {
    if let Some(repo) = args.repo.clone().filter(|value| !value.trim().is_empty()) {
        return Ok(repo);
    }
    for name in ["GITEA_REPO", "GITHUB_REPOSITORY"] {
        if let Some(value) = env
            .get(name)
            .cloned()
            .filter(|value| !value.trim().is_empty())
        {
            return Ok(value);
        }
    }
    Err(Outcome {
        exit: EXIT_USAGE,
        stdout: String::new(),
        stderr: "crafty audit: --repo is required (or set GITEA_REPO/GITHUB_REPOSITORY)\n"
            .to_string(),
    })
}

fn last_line(stdout: &str, stderr: &str) -> String {
    for text in [stderr, stdout] {
        if let Some(line) = text.lines().rev().find(|line| !line.trim().is_empty()) {
            return line.trim().to_string();
        }
    }
    String::new()
}

fn tea_api(runner: Runner<'_>, path: &str) -> Result<(i32, String, String), String> {
    runner(&[
        "tea".to_string(),
        "api".to_string(),
        "--include".to_string(),
        path.to_string(),
    ])
}

/// The error for a `tea api --include` answer whose HTTP status is a failure, if any. `tea` exits 0
/// on 4xx/5xx, so the status block, not the exit code, decides whether the call succeeded.
fn http_status_error(stdout: &str, stderr: &str) -> Option<String> {
    let status = host::tea_http_status(stdout, stderr)?;
    (status >= 400).then(|| host::tea_status_error(status, stdout, stderr))
}

fn api_json(runner: Runner<'_>, path: &str, what: &str) -> Result<Value, String> {
    let (code, stdout, stderr) = tea_api(runner, path)?;
    if let Some(message) = http_status_error(&stdout, &stderr) {
        return Err(format!("cannot read {what}: {message}"));
    }
    if code != 0 {
        return Err(format!(
            "cannot read {what}: {}",
            last_line(&stdout, &stderr)
        ));
    }
    if stdout.trim().is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(&stdout).map_err(|error| {
        format!(
            "cannot parse {what}: {}",
            crate::pyjson::python_json_error(&error, &stdout)
        )
    })
}

fn api_write(runner: Runner<'_>, method: &str, path: &str, payload: &Value) -> Result<(), String> {
    let (code, stdout, stderr) = runner(&[
        "tea".to_string(),
        "api".to_string(),
        "--include".to_string(),
        "-X".to_string(),
        method.to_string(),
        "-d".to_string(),
        payload.to_string(),
        path.to_string(),
    ])?;
    if let Some(message) = http_status_error(&stdout, &stderr) {
        return Err(format!("cannot write {path}: {message}"));
    }
    if code != 0 {
        return Err(format!(
            "cannot write {}: {}",
            path,
            last_line(&stdout, &stderr)
        ));
    }
    Ok(())
}

/// The fixed-title issue lookup: the first open issue with the title and no `pull_request` key.
fn find_issue(
    runner: Runner<'_>,
    repo: &str,
    label: &str,
    title: &str,
) -> Result<Option<Value>, String> {
    let base = format!(
        "/repos/{repo}/issues?state=open&labels={}",
        percent_encode(label)
    );
    for page in 1..=20 {
        let value = api_json(
            runner,
            &format!("{base}&limit=50&page={page}"),
            "the open dependency-audit issues",
        )?;
        let batch = match value {
            Value::Array(items) => items,
            other => {
                return Err(format!(
                    "unexpected issue list: {}",
                    crate::pyjson::py_repr(&other)
                ));
            }
        };
        for issue in &batch {
            let issue_title = issue
                .get("title")
                .filter(|value| py_truthy(value))
                .map(py_str)
                .unwrap_or_default();
            let pull_request = issue.get("pull_request");
            let is_pull = matches!(pull_request, Some(value) if py_truthy(value));
            if issue_title == title && !is_pull {
                return Ok(Some(issue.clone()));
            }
        }
        if batch.len() < 50 {
            return Ok(None);
        }
    }
    Err(format!(
        "more than 1000 open '{label}' issues: close stale issues first"
    ))
}

/// The label ids for the create payload (matched by name through the paginated label list).
fn label_ids(runner: Runner<'_>, repo: &str, names: &[String]) -> Result<Vec<Value>, String> {
    let wanted: Vec<&String> = names.iter().collect();
    let mut found: BTreeMap<String, Value> = BTreeMap::new();
    for page in 1..=20 {
        let value = api_json(
            runner,
            &format!("/repos/{repo}/labels?limit=50&page={page}"),
            "the repository labels",
        )?;
        let batch = match value {
            Value::Array(items) => items,
            other => {
                return Err(format!(
                    "unexpected label list: {}",
                    crate::pyjson::py_repr(&other)
                ));
            }
        };
        for item in &batch {
            let Some(name) = item
                .get("name")
                .filter(|value| py_truthy(value))
                .map(py_str)
            else {
                continue;
            };
            if wanted.iter().any(|wanted| **wanted == name) {
                if let Some(id) = item.get("id") {
                    found.insert(name, id.clone());
                }
            }
        }
        if batch.len() < 50 {
            return Ok(names
                .iter()
                .filter_map(|name| found.get(name).cloned())
                .collect());
        }
    }
    Err("more than 1000 repo labels: narrow the lookup or check the API".to_string())
}

fn issue_number(issue: &Value) -> Option<Value> {
    issue
        .get("number")
        .filter(|value| py_truthy(value))
        .cloned()
}

fn comment_issue(runner: Runner<'_>, repo: &str, number: &Value, body: &str) -> Result<(), String> {
    api_write(
        runner,
        "POST",
        &format!("/repos/{repo}/issues/{}/comments", py_str(number)),
        &json!({"body": body}),
    )
}

fn close_issue(runner: Runner<'_>, repo: &str, number: &Value) -> Result<(), String> {
    api_write(
        runner,
        "PATCH",
        &format!("/repos/{repo}/issues/{}", py_str(number)),
        &json!({"state": "closed"}),
    )
}

fn open_issue(
    runner: Runner<'_>,
    repo: &str,
    title: &str,
    body: &str,
    label: &str,
) -> Result<(), String> {
    let ids = label_ids(runner, repo, &[label.to_string()])?;
    api_write(
        runner,
        "POST",
        &format!("/repos/{repo}/issues"),
        &json!({"title": title, "body": body, "labels": ids}),
    )
}

/// `comment_or_open`: the old inline helper.
fn comment_or_open(
    runner: Runner<'_>,
    repo: &str,
    label: &str,
    title: &str,
    body: &str,
) -> Result<String, String> {
    match find_issue(runner, repo, label, title)? {
        Some(issue) => {
            let number =
                issue_number(&issue).ok_or_else(|| "the audit issue has no number".to_string())?;
            comment_issue(runner, repo, &number, body)?;
            Ok(format!("commented on #{}", py_str(&number)))
        }
        None => {
            open_issue(runner, repo, title, body, label)?;
            Ok("opened".to_string())
        }
    }
}

// --------------------------------------------------------------------------- run

fn read_file(path: &str) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|error| {
        format!(
            "cannot read {path}: {}",
            crate::pyjson::python_os_error(&error, path)
        )
    })
}

fn truncated(findings: &str) -> String {
    if findings.chars().count() > FINDINGS_LIMIT {
        let cut: String = findings.chars().take(FINDINGS_LIMIT).collect();
        format!("{cut}\n\n(truncated; run the command locally for the full list)")
    } else {
        findings.to_string()
    }
}

fn run(args: &Args, env: &BTreeMap<String, String>, runner: Runner<'_>) -> Outcome {
    if args.host.as_deref().is_some_and(|host| host != "gitea") {
        return Outcome {
            exit: EXIT_USAGE,
            stdout: String::new(),
            stderr: "crafty audit: only the gitea host is supported\n".to_string(),
        };
    }
    let repo = match repo_of(args, env) {
        Ok(repo) => repo,
        Err(outcome) => return outcome,
    };
    let sha = args
        .sha
        .clone()
        .or_else(|| env.get("SHA").cloned())
        .unwrap_or_default();
    let run_url = args
        .run_url
        .clone()
        .or_else(|| env.get("RUN_URL").cloned())
        .unwrap_or_default();
    let label = args
        .label
        .clone()
        .unwrap_or_else(|| DEFAULT_LABEL.to_string());
    let title = args
        .title
        .clone()
        .unwrap_or_else(|| DEFAULT_TITLE.to_string());
    let rc_file = args
        .rc_file
        .clone()
        .unwrap_or_else(|| "audit.rc".to_string());
    let findings_file = args
        .findings_file
        .clone()
        .unwrap_or_else(|| "audit.txt".to_string());
    let rc_text = match read_file(&rc_file) {
        Ok(text) => text,
        Err(message) => return Outcome::fail(message),
    };
    let rc: i64 = match rc_text.trim().parse::<i64>() {
        Ok(rc) => rc,
        Err(_) => {
            return Outcome::fail(format!("cannot read {rc_file}: not an exit code"));
        }
    };
    let findings_text = match read_file(&findings_file) {
        Ok(text) => text,
        Err(message) => return Outcome::fail(message),
    };
    let findings = truncated(findings_text.trim());
    let mut lines = String::new();
    if rc == 0 {
        match find_issue(runner, &repo, &label, &title) {
            Ok(Some(issue)) => {
                let Some(number) = issue_number(&issue) else {
                    return Outcome::fail("the audit issue has no number");
                };
                if let Err(message) = comment_issue(
                    runner,
                    &repo,
                    &number,
                    &format!("Audit is clean again on `{sha}`."),
                ) {
                    return Outcome::fail(message);
                }
                if let Err(message) = close_issue(runner, &repo, &number) {
                    return Outcome::fail(message);
                }
                lines.push_str(&format!("closed #{}\n", py_str(&number)));
            }
            Ok(None) => {}
            Err(message) => return Outcome::fail(message),
        }
    } else if findings.is_empty() {
        let body = format!(
            "The dependency audit command exited {rc} and printed nothing on `{sha}`; \
             that is a failure of the audit tooling, not a clean tree.\n\n\
             Run: {run_url}\n\nFix the command in `.crafty.json` `checks.audit`."
        );
        match comment_or_open(runner, &repo, &label, &title, &body) {
            Ok(action) => lines.push_str(&format!("{action}\n")),
            Err(message) => return Outcome::fail(message),
        }
    } else {
        let body = format!(
            "Findings from the scheduled dependency audit on `{sha}` \
             (the command exited {rc}).\n\nRun: {run_url}\n\n```\n{findings}\n```\n\n\
             Upgrade majors with an ADR; do not hand-bump dependencies inside an unrelated PR."
        );
        match comment_or_open(runner, &repo, &label, &title, &body) {
            Ok(action) => lines.push_str(&format!("{action}\n")),
            Err(message) => return Outcome::fail(message),
        }
    }
    if args.json {
        return Outcome::ok(format!(
            "{}\n",
            json!({"events": lines.lines().collect::<Vec<&str>>()})
        ));
    }
    // The inline tool printed nothing; the issue activity is the output.
    Outcome::ok("")
}
