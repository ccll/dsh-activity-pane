//! Host command generation and the `--apply` write-back path for `crafty report`.
//!
//! Dry-run never touches the network: this module only renders the `gh`/`tea` commands it would
//! run. `--apply` mirrors `agent_report.py::apply_plan`: read current labels from the host first
//! (the caller does that through [`fetch_current_labels`]), review if needed, post the comment when
//! its marker is not the latest, then add/remove labels, cleaning up the temporary comment body.
//!
//! Subprocess execution, marker deduplication, paginated reads, label-id lookup and Python-faithful
//! JSON/`str` rendering live in [`crate::host`] because `workflow --online` needs the same facts.

use std::collections::BTreeSet;
use std::io::Write as _;
use std::path::PathBuf;

use serde_json::Value;

use crate::host;
use crate::host::CommandOutput;
use crate::report::json;
use crate::report::target::{Host, Kind, Target};
use crate::report::ReportError;

pub(crate) type Result<T> = std::result::Result<T, ReportError>;

fn run_command(command: &[String]) -> Result<CommandOutput> {
    host::run_command(command).map_err(|error| ReportError(error.report_message()))
}

fn parse_json(raw: &str, what: &str, empty_default: &str) -> Result<Value> {
    host::parse_json(raw, empty_default)
        .map_err(|message| ReportError(format!("{what} are not valid JSON: {message}")))
}

/// The error for a `tea api --include` answer whose HTTP status is a failure, if any. `tea` exits 0
/// on 4xx/5xx, so the status block, not the exit code, decides whether the call can be trusted.
fn http_status_error(output: &CommandOutput) -> Option<String> {
    let status = host::tea_http_status(&output.stdout, &output.stderr)?;
    (status >= 400).then(|| host::tea_status_error(status, &output.stdout, &output.stderr))
}

fn gitea_label_id(target: &Target, label: &str) -> Result<String> {
    host::gitea_label_id(&target.repo, label).map_err(ReportError)
}

fn review_flag(review: &str) -> &'static str {
    match review {
        "approve" => "--approve",
        "request-changes" => "--request-changes",
        "comment" => "--comment",
        _ => "",
    }
}

/// Render the `gh`/`tea` commands the dry-run would execute, in the same order and wording as the
/// Python tool. `marker` and `comment` are only used by `--apply`; the printed plan refers to the
/// files the apply step creates.
pub(crate) fn host_commands(
    target: &Target,
    _marker: &str,
    _comment: &str,
    add: &[String],
    remove: &[String],
    review: Option<&str>,
) -> Vec<String> {
    let slug = &target.repo;
    let number = target.number;
    let mut commands = Vec::new();
    match target.host {
        Host::Github => {
            let comment_tool = match target.kind {
                Kind::Issue => "gh issue comment",
                Kind::Pr => "gh pr comment",
            };
            commands.push(format!(
                "{comment_tool} {number} --repo {slug} --body-file <comment.md>"
            ));
            if !add.is_empty() || !remove.is_empty() {
                let edit_tool = match target.kind {
                    Kind::Issue => "gh issue edit",
                    Kind::Pr => "gh pr edit",
                };
                let mut parts = vec![format!("{edit_tool} {number} --repo {slug}")];
                if !add.is_empty() {
                    parts.push(format!("--add-label {}", add.join(",")));
                }
                if !remove.is_empty() {
                    parts.push(format!("--remove-label {}", remove.join(",")));
                }
                commands.push(parts.join(" "));
            }
            if let Some(review) = review {
                commands.push(format!(
                    "gh pr review {number} --repo {slug} {} --body-file <comment.md>",
                    review_flag(review)
                ));
            }
        }
        Host::Gitea => {
            commands.push(format!(
                "tea api -X POST /repos/{slug}/issues/{number}/comments -d @<comment.json>"
            ));
            if !add.is_empty() {
                let payload = json::compact_labels_payload(add);
                commands.push(format!(
                    "tea api -X POST /repos/{slug}/issues/{number}/labels -d {}",
                    json::shlex_quote(&payload)
                ));
            }
            for label in remove {
                commands.push(format!(
                    "tea api /repos/{slug}/labels?limit=50&page=1  # resolve {} -> id",
                    json::py_str_repr(label)
                ));
                commands.push(format!(
                    "tea api -X DELETE /repos/{slug}/issues/{number}/labels/<label-id>"
                ));
            }
            if review.is_some() {
                commands.push(format!(
                    "tea api -X POST /repos/{slug}/pulls/{number}/reviews -d @<review.json>"
                ));
            }
        }
    }
    commands
}

fn body_list(value: &Value) -> Vec<String> {
    match value {
        Value::Array(items) => items
            .iter()
            .map(|item| {
                item.get("body")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn gh_api_bodies(path: &str) -> Result<Vec<String>> {
    let output = run_command(&[
        "gh".to_string(),
        "api".to_string(),
        "--paginate".to_string(),
        path.to_string(),
        "--jq".to_string(),
        ".[].body".to_string(),
    ])?;
    if output.code != 0 {
        return Err(ReportError(format!(
            "cannot read {path}: {}",
            output.stderr.trim()
        )));
    }
    Ok(output.stdout.lines().map(str::to_string).collect())
}

/// Whether the newest comment carrying this marker prefix already is this exact marker.
pub(crate) fn existing_marker(target: &Target, marker: &str) -> Result<bool> {
    match target.host {
        Host::Github => {
            let path = format!("/repos/{}/issues/{}/comments", target.repo, target.number);
            let bodies = gh_api_bodies(&path)?;
            Ok(host::is_latest_marker(&bodies, marker))
        }
        Host::Gitea => {
            // Gitea's issue-comments endpoint ignores page/limit and returns the full list.
            let output = run_command(&[
                "tea".to_string(),
                "api".to_string(),
                "--include".to_string(),
                format!("/repos/{}/issues/{}/comments", target.repo, target.number),
            ])?;
            if let Some(message) = http_status_error(&output) {
                return Err(ReportError(format!("cannot read comments: {message}")));
            }
            if output.code != 0 {
                return Err(ReportError(format!(
                    "cannot read comments: {}",
                    output.stderr.trim()
                )));
            }
            let data = parse_json(&output.stdout, "comments", "[]")?;
            Ok(host::is_latest_marker(&body_list(&data), marker))
        }
    }
}

/// Whether the newest review carrying this marker prefix already is this exact marker.
pub(crate) fn existing_review(target: &Target, marker: &str) -> Result<bool> {
    match target.host {
        Host::Github => {
            let path = format!("/repos/{}/pulls/{}/reviews", target.repo, target.number);
            let bodies = gh_api_bodies(&path)?;
            Ok(host::is_latest_marker(&bodies, marker))
        }
        Host::Gitea => {
            let mut page = 1;
            let mut bodies = Vec::new();
            loop {
                let output = run_command(&[
                    "tea".to_string(),
                    "api".to_string(),
                    "--include".to_string(),
                    format!(
                        "/repos/{}/pulls/{}/reviews?limit=50&page={page}",
                        target.repo, target.number
                    ),
                ])?;
                if let Some(message) = http_status_error(&output) {
                    return Err(ReportError(format!("cannot read reviews: {message}")));
                }
                if output.code != 0 {
                    return Err(ReportError(format!(
                        "cannot read reviews: {}",
                        output.stderr.trim()
                    )));
                }
                let data = parse_json(&output.stdout, "reviews", "[]")?;
                let items = data.as_array().cloned().unwrap_or_default();
                bodies.extend(body_list(&Value::Array(items.clone())));
                if items.len() < 50 {
                    break;
                }
                page += 1;
            }
            Ok(host::is_latest_marker(&bodies, marker))
        }
    }
}

/// Current labels straight from the host: the authoritative source for `--apply` guards.
pub(crate) fn fetch_current_labels(target: &Target) -> Result<BTreeSet<String>> {
    match target.host {
        Host::Github => {
            let tool = match target.kind {
                Kind::Issue => "gh issue view",
                Kind::Pr => "gh pr view",
            };
            let mut command: Vec<String> = tool.split_whitespace().map(str::to_string).collect();
            for argument in [
                target.number.to_string(),
                "--repo".to_string(),
                target.repo.clone(),
                "--json".to_string(),
                "labels".to_string(),
                "--jq".to_string(),
                ".labels[].name".to_string(),
            ] {
                command.push(argument);
            }
            let output = run_command(&command)?;
            if output.code != 0 {
                return Err(ReportError(format!(
                    "cannot read current labels: {}",
                    output.stderr.trim()
                )));
            }
            Ok(output
                .stdout
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_string)
                .collect())
        }
        Host::Gitea => {
            let output = run_command(&[
                "tea".to_string(),
                "api".to_string(),
                "--include".to_string(),
                format!("/repos/{}/issues/{}", target.repo, target.number),
            ])?;
            if let Some(message) = http_status_error(&output) {
                return Err(ReportError(format!(
                    "cannot read current labels: {message}"
                )));
            }
            if output.code != 0 {
                return Err(ReportError(format!(
                    "cannot read current labels: {}",
                    output.stderr.trim()
                )));
            }
            let data = parse_json(&output.stdout, "issue", "{}")?;
            let mut labels = BTreeSet::new();
            if let Some(items) = data.get("labels").and_then(Value::as_array) {
                for item in items {
                    if let Some(name) = item.get("name").and_then(Value::as_str) {
                        if !name.is_empty() {
                            labels.insert(name.to_string());
                        }
                    }
                }
            }
            Ok(labels)
        }
    }
}

fn write_comment_file(comment: &str) -> Result<PathBuf> {
    let directory = std::env::temp_dir();
    for counter in 0..100 {
        let path = directory.join(format!("agent-comment-{}-{counter}.md", std::process::id()));
        let file = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(ReportError(format!("cannot create comment body: {error}"))),
        };
        let mut file = file;
        file.write_all(comment.as_bytes())
            .map_err(|error| ReportError(format!("cannot write comment body: {error}")))?;
        return Ok(path);
    }
    Err(ReportError(
        "cannot create comment body: no unique temporary file name".to_string(),
    ))
}

/// Execute the plan: review (GitHub PR objects only), comment when not deduplicated by the marker,
/// then labels. Failures are reported as host errors by the caller (exit 2).
pub(crate) fn apply_plan(
    target: &Target,
    marker: &str,
    comment: &str,
    add: &[String],
    remove: &[String],
    review: Option<&str>,
) -> Result<()> {
    let tool = match target.host {
        Host::Github => "gh",
        Host::Gitea => "tea",
    };
    if host::which(tool).is_none() {
        return Err(ReportError(format!("{tool} is required for --apply")));
    }
    let body_path = write_comment_file(comment)?;
    let body_file = body_path.display().to_string();
    let result = apply_plan_inner(target, marker, comment, add, remove, review, &body_file);
    let _ = std::fs::remove_file(&body_path);
    result
}

fn apply_plan_inner(
    target: &Target,
    marker: &str,
    comment: &str,
    add: &[String],
    remove: &[String],
    review: Option<&str>,
    body_file: &str,
) -> Result<()> {
    let number = target.number.to_string();
    let slug = &target.repo;
    if let Some(review) = review {
        if !existing_review(target, marker)? {
            match target.host {
                Host::Github => {
                    let output = run_command(&[
                        "gh".to_string(),
                        "pr".to_string(),
                        "review".to_string(),
                        number.clone(),
                        "--repo".to_string(),
                        slug.clone(),
                        review_flag(review).to_string(),
                        "--body-file".to_string(),
                        body_file.to_string(),
                    ])?;
                    if output.code != 0 {
                        return Err(ReportError(format!(
                            "review failed: {}",
                            output.stderr.trim()
                        )));
                    }
                }
                Host::Gitea => {
                    let event = match review {
                        "approve" => "APPROVED",
                        "request-changes" => "REQUEST_CHANGES",
                        _ => "COMMENT",
                    };
                    let payload = json::compact_review_payload(event, comment);
                    let output = run_command(&[
                        "tea".to_string(),
                        "api".to_string(),
                        "--include".to_string(),
                        "-X".to_string(),
                        "POST".to_string(),
                        format!("/repos/{slug}/pulls/{number}/reviews"),
                        "-d".to_string(),
                        payload,
                    ])?;
                    if let Some(message) = http_status_error(&output) {
                        return Err(ReportError(format!("review failed: {message}")));
                    }
                    if output.code != 0 {
                        return Err(ReportError(format!(
                            "review failed: {}",
                            output.stderr.trim()
                        )));
                    }
                }
            }
        }
    }
    if !existing_marker(target, marker)? {
        match target.host {
            Host::Github => {
                let tool = match target.kind {
                    Kind::Issue => vec!["gh", "issue", "comment"],
                    Kind::Pr => vec!["gh", "pr", "comment"],
                };
                let mut command: Vec<String> =
                    tool.iter().map(|part| (*part).to_string()).collect();
                for argument in [
                    number.clone(),
                    "--repo".to_string(),
                    slug.clone(),
                    "--body-file".to_string(),
                    body_file.to_string(),
                ] {
                    command.push(argument);
                }
                let output = run_command(&command)?;
                if output.code != 0 {
                    return Err(ReportError(format!(
                        "comment failed: {}",
                        output.stderr.trim()
                    )));
                }
            }
            Host::Gitea => {
                let payload = json::compact_body_payload(comment);
                let output = run_command(&[
                    "tea".to_string(),
                    "api".to_string(),
                    "--include".to_string(),
                    "-X".to_string(),
                    "POST".to_string(),
                    format!("/repos/{slug}/issues/{number}/comments"),
                    "-d".to_string(),
                    payload,
                ])?;
                if let Some(message) = http_status_error(&output) {
                    return Err(ReportError(format!("comment failed: {message}")));
                }
                if output.code != 0 {
                    return Err(ReportError(format!(
                        "comment failed: {}",
                        output.stderr.trim()
                    )));
                }
            }
        }
    }

    if !add.is_empty() || !remove.is_empty() {
        match target.host {
            Host::Github => {
                let mut command: Vec<String> = vec![
                    "gh".to_string(),
                    match target.kind {
                        Kind::Issue => "issue".to_string(),
                        Kind::Pr => "pr".to_string(),
                    },
                    "edit".to_string(),
                    number.clone(),
                    "--repo".to_string(),
                    slug.clone(),
                ];
                if !add.is_empty() {
                    command.push("--add-label".to_string());
                    command.push(add.join(","));
                }
                if !remove.is_empty() {
                    command.push("--remove-label".to_string());
                    command.push(remove.join(","));
                }
                let output = run_command(&command)?;
                if output.code != 0 {
                    return Err(ReportError(format!(
                        "labels failed: {}",
                        output.stderr.trim()
                    )));
                }
            }
            Host::Gitea => {
                if !add.is_empty() {
                    let payload = json::compact_labels_payload(add);
                    let output = run_command(&[
                        "tea".to_string(),
                        "api".to_string(),
                        "--include".to_string(),
                        "-X".to_string(),
                        "POST".to_string(),
                        format!("/repos/{slug}/issues/{number}/labels"),
                        "-d".to_string(),
                        payload,
                    ])?;
                    if let Some(message) = http_status_error(&output) {
                        return Err(ReportError(format!("labels failed: {message}")));
                    }
                    if output.code != 0 {
                        return Err(ReportError(format!(
                            "labels failed: {}",
                            output.stderr.trim()
                        )));
                    }
                }
                for label in remove {
                    let label_id = gitea_label_id(target, label)?;
                    let output = run_command(&[
                        "tea".to_string(),
                        "api".to_string(),
                        "--include".to_string(),
                        "-X".to_string(),
                        "DELETE".to_string(),
                        format!("/repos/{slug}/issues/{number}/labels/{label_id}"),
                    ])?;
                    if let Some(message) = http_status_error(&output) {
                        return Err(ReportError(format!("label {label} failed: {message}")));
                    }
                    if output.code != 0 {
                        return Err(ReportError(format!(
                            "label {label} failed: {}",
                            output.stderr.trim()
                        )));
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(host: Host, kind: Kind) -> Target {
        Target {
            host,
            repo: "owner/repo".to_string(),
            number: 12,
            kind,
            url: None,
        }
    }

    #[test]
    fn github_commands_match_python() {
        let commands = host_commands(
            &target(Host::Github, Kind::Issue),
            "marker",
            "comment",
            &["stage:ready".to_string()],
            &["stage:backlog".to_string(), "stage:planned".to_string()],
            None,
        );
        assert_eq!(
            commands,
            vec![
                "gh issue comment 12 --repo owner/repo --body-file <comment.md>",
                "gh issue edit 12 --repo owner/repo --add-label stage:ready --remove-label stage:backlog,stage:planned",
            ]
        );
        let commands = host_commands(
            &target(Host::Github, Kind::Pr),
            "marker",
            "comment",
            &[],
            &[],
            Some("approve"),
        );
        assert_eq!(
            commands,
            vec![
                "gh pr comment 12 --repo owner/repo --body-file <comment.md>",
                "gh pr review 12 --repo owner/repo --approve --body-file <comment.md>",
            ]
        );
    }

    #[test]
    fn gitea_commands_match_python() {
        let commands = host_commands(
            &target(Host::Gitea, Kind::Issue),
            "marker",
            "comment",
            &["stage:ready".to_string()],
            &["stage:backlog".to_string()],
            None,
        );
        assert_eq!(
            commands,
            vec![
                "tea api -X POST /repos/owner/repo/issues/12/comments -d @<comment.json>",
                "tea api -X POST /repos/owner/repo/issues/12/labels -d '{\"labels\": [\"stage:ready\"]}'",
                "tea api /repos/owner/repo/labels?limit=50&page=1  # resolve 'stage:backlog' -> id",
                "tea api -X DELETE /repos/owner/repo/issues/12/labels/<label-id>",
            ]
        );
        let commands = host_commands(
            &target(Host::Gitea, Kind::Pr),
            "marker",
            "comment",
            &[],
            &[],
            Some("request-changes"),
        );
        assert_eq!(
            commands,
            vec![
                "tea api -X POST /repos/owner/repo/issues/12/comments -d @<comment.json>",
                "tea api -X POST /repos/owner/repo/pulls/12/reviews -d @<review.json>",
            ]
        );
    }
}
