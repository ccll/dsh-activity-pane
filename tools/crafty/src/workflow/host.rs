//! Host adapter for `crafty workflow`: the `Host` class of `workflow_check.py`.
//!
//! Read paths return the normalized snapshots the rules consume; write paths are used only by
//! `pr --online --advance --apply` (the one place allowed to move a PR to `stage:merge-pending`
//! and post the `integration` marker). Subprocess execution, pagination flattening and Python
//! JSON/`str` rendering come from the shared [`crate::host`] module.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::host::{self, flatten_slurped, parse_json, run_command_with_stdin};
use crate::pyjson::{py_str, py_str_repr, python_strip, quote_ascii};

use super::config::truthy;
use super::rules::{linked_issue_number, Comment, PullSnapshot, Snapshot};
use super::WorkflowError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HostKind {
    Github,
    Gitea,
}

/// Gitea's `MAX_RESPONSE_ITEMS` default: one page holds at most 50 items.
const GITEA_PER_PAGE: usize = 50;
/// Same page ceiling as `merge::host`; 20 pages × 50 items covers a 1000-file PR.
const GITEA_MAX_PAGES: usize = 20;

impl HostKind {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "github" => Some(HostKind::Github),
            "gitea" => Some(HostKind::Gitea),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub(crate) struct Host {
    kind: HostKind,
    pub repo: String,
}

impl Host {
    /// Python `Host.__init__`: `--repo` must be `owner/name`.
    pub(crate) fn new(kind: HostKind, repo: &str) -> Result<Self, WorkflowError> {
        if !is_owner_name(repo) {
            return Err(WorkflowError("--repo must be owner/name".to_string()));
        }
        Ok(Host {
            kind,
            repo: repo.to_string(),
        })
    }

    /// Python `Host._api`: build and run the host CLI request, then decode JSON.
    fn api(
        &self,
        path: &str,
        method: &str,
        payload: Option<String>,
        paginate: bool,
    ) -> Result<Value, WorkflowError> {
        let program = match self.kind {
            HostKind::Github => "gh",
            HostKind::Gitea => "tea",
        };
        let mut command = vec![program.to_string(), "api".to_string()];
        // `tea api` needs `--include` to put the HTTP status line on stderr: tea exits 0 on 4xx/5xx
        // and without the status a failed read/write would look like a successful one.
        if self.kind == HostKind::Gitea {
            command.push("--include".to_string());
        }
        command.push(path.to_string());
        let mut stdin: Option<String> = None;
        match self.kind {
            HostKind::Github => {
                if paginate {
                    command.push("--paginate".to_string());
                    command.push("--slurp".to_string());
                }
                if method != "GET" {
                    command.push("-X".to_string());
                    command.push(method.to_string());
                }
                if let Some(body) = payload {
                    command.push("--input".to_string());
                    command.push("-".to_string());
                    stdin = Some(body);
                }
            }
            HostKind::Gitea => {
                if method != "GET" {
                    command.push("-X".to_string());
                    command.push(method.to_string());
                }
                if let Some(body) = payload {
                    command.push("-d".to_string());
                    command.push(body);
                }
            }
        }
        let output = run_command_with_stdin(&command, stdin.as_deref())
            .map_err(|error| WorkflowError(error.python_message()))?;
        if let Some(status) = host::tea_http_status(&output.stdout, &output.stderr) {
            if status >= 400 {
                return Err(WorkflowError(format!(
                    "{program} failed: {}",
                    host::tea_status_error(status, &output.stdout, &output.stderr)
                )));
            }
        }
        if output.code != 0 {
            let message = host::last_output_line(&output.stdout, &output.stderr)
                .unwrap_or_else(|| "unknown error".to_string());
            return Err(WorkflowError(format!("{program} failed: {message}")));
        }
        let text = python_strip(&output.stdout);
        if text.is_empty() {
            return Ok(Value::Object(Map::new()));
        }
        parse_json(text, "{}").map_err(|message| {
            WorkflowError(format!("host returned non-JSON for {path}: {message}"))
        })
    }

    fn issue_path(&self, number: i64) -> String {
        match self.kind {
            HostKind::Github => format!("repos/{}/issues/{number}", self.repo),
            HostKind::Gitea => format!("/repos/{}/issues/{number}", self.repo),
        }
    }

    pub(crate) fn issue(&self, number: i64) -> Result<Snapshot, WorkflowError> {
        let object = self.api(&self.issue_path(number), "GET", None, false)?;
        Ok(normalize_issue(&object))
    }

    pub(crate) fn comments(&self, number: i64) -> Result<Vec<Comment>, WorkflowError> {
        let data = match self.kind {
            HostKind::Github => {
                let path = format!("repos/{}/issues/{number}/comments?per_page=100", self.repo);
                let data = self.api(&path, "GET", None, true)?;
                Value::Array(flatten_slurped(data))
            }
            // Gitea's issue-comments endpoint ignores page/limit. Read it once, never loop.
            HostKind::Gitea => self.api(
                &format!("/repos/{}/issues/{number}/comments", self.repo),
                "GET",
                None,
                false,
            )?,
        };
        match &data {
            Value::Array(items) => Ok(normalize_comments(items)),
            _ => Ok(Vec::new()),
        }
    }

    pub(crate) fn pull(&self, number: i64) -> Result<PullSnapshot, WorkflowError> {
        let path = match self.kind {
            HostKind::Github => format!("repos/{}/pulls/{number}", self.repo),
            HostKind::Gitea => format!("/repos/{}/pulls/{number}", self.repo),
        };
        let object = self.api(&path, "GET", None, false)?;
        let pull = normalize_issue(&object);
        let head = object
            .get("head")
            .and_then(|head| head.get("sha"))
            .filter(|sha| truthy(Some(sha)))
            .map(py_str)
            .unwrap_or_default();
        let files = self.files(number)?;
        Ok(PullSnapshot {
            labels: pull.labels,
            body: pull.body,
            head,
            files,
            checks: None,
        })
    }

    pub(crate) fn files(&self, number: i64) -> Result<Vec<String>, WorkflowError> {
        let data = match self.kind {
            HostKind::Github => {
                let path = format!("repos/{}/pulls/{number}/files?per_page=300", self.repo);
                let data = self.api(&path, "GET", None, true)?;
                Value::Array(flatten_slurped(data))
            }
            HostKind::Gitea => {
                // Gitea caps one response at 50 items; read `limit=50&page=n` until a short page,
                // with the same 20-page ceiling the merge adapter uses.
                let mut items: Vec<Value> = Vec::new();
                for page in 1..=GITEA_MAX_PAGES {
                    let data = self.api(
                        &format!(
                            "/repos/{}/pulls/{number}/files?limit={GITEA_PER_PAGE}&page={page}",
                            self.repo
                        ),
                        "GET",
                        None,
                        false,
                    )?;
                    let batch = match data {
                        Value::Array(batch) => batch,
                        _ => break,
                    };
                    let short = batch.len() < GITEA_PER_PAGE;
                    items.extend(batch);
                    if short {
                        break;
                    }
                }
                Value::Array(items)
            }
        };
        match &data {
            Value::Array(items) => Ok(items
                .iter()
                .map(|item| match item.get("filename") {
                    Some(value) if truthy(Some(value)) => py_str(value),
                    _ => String::new(),
                })
                .collect()),
            _ => Ok(Vec::new()),
        }
    }

    pub(crate) fn checks(&self, head: &str) -> Result<BTreeMap<String, String>, WorkflowError> {
        let mut checks = BTreeMap::new();
        match self.kind {
            HostKind::Github => {
                let data = self.api(
                    &format!("repos/{}/commits/{head}/check-runs?per_page=100", self.repo),
                    "GET",
                    None,
                    false,
                )?;
                if let Some(items) = data.get("check_runs").and_then(Value::as_array) {
                    for item in items {
                        let name = match item.get("name") {
                            Some(value) if truthy(Some(value)) => py_str(value),
                            _ => "check".to_string(),
                        };
                        let state = if truthy(item.get("conclusion")) {
                            py_str(item.get("conclusion").expect("checked above"))
                        } else if truthy(item.get("status")) {
                            py_str(item.get("status").expect("checked above"))
                        } else {
                            "pending".to_string()
                        };
                        checks.insert(name, state);
                    }
                }
            }
            HostKind::Gitea => {
                let data = self.api(
                    &format!("/repos/{}/commits/{head}/status", self.repo),
                    "GET",
                    None,
                    false,
                )?;
                let state = match data.get("state") {
                    Some(value) if truthy(Some(value)) => py_str(value),
                    _ => String::new(),
                };
                if !state.is_empty() {
                    checks.insert(
                        "ci".to_string(),
                        match state.as_str() {
                            "success" => "success".to_string(),
                            "failure" => "failure".to_string(),
                            _ => "pending".to_string(),
                        },
                    );
                }
                if let Some(items) = data.get("statuses").and_then(Value::as_array) {
                    for item in items {
                        let name = if truthy(item.get("context")) {
                            py_str(item.get("context").expect("checked above"))
                        } else if truthy(item.get("name")) {
                            py_str(item.get("name").expect("checked above"))
                        } else {
                            "check".to_string()
                        };
                        let status = if truthy(item.get("status")) {
                            py_str(item.get("status").expect("checked above"))
                        } else {
                            "pending".to_string()
                        };
                        checks.insert(name, status);
                    }
                }
            }
        }
        Ok(checks)
    }

    pub(crate) fn linked_issue(&self, body: &str) -> Result<Option<Snapshot>, WorkflowError> {
        match linked_issue_number(body) {
            Some(number) => Ok(Some(self.issue(number)?)),
            None => Ok(None),
        }
    }

    pub(crate) fn add_labels(&self, number: i64, labels: &[String]) -> Result<(), WorkflowError> {
        if labels.is_empty() {
            return Ok(());
        }
        self.api(
            &format!("{}/labels", self.issue_path(number)),
            "POST",
            Some(labels_payload(labels)),
            false,
        )?;
        Ok(())
    }

    pub(crate) fn remove_label(&self, number: i64, label: &str) -> Result<(), WorkflowError> {
        match self.kind {
            HostKind::Github => {
                let quoted = quote_label_path(label);
                self.api(
                    &format!("{}/labels/{quoted}", self.issue_path(number)),
                    "DELETE",
                    None,
                    false,
                )?;
                Ok(())
            }
            HostKind::Gitea => {
                // Gitea's label API deletes by numeric id; a name in the path is a 404 on some
                // versions, so read the issue and resolve the id first.
                let issue = self.api(&self.issue_path(number), "GET", None, false)?;
                if let Some(items) = issue.get("labels").and_then(Value::as_array) {
                    for item in items {
                        if item.get("name").and_then(Value::as_str) == Some(label) {
                            let id = host::json_value_to_str(item.get("id"));
                            self.api(
                                &format!("{}/labels/{id}", self.issue_path(number)),
                                "DELETE",
                                None,
                                false,
                            )?;
                            return Ok(());
                        }
                    }
                }
                Err(WorkflowError(format!(
                    "label {} is not on {}#{number}",
                    py_str_repr(label),
                    self.repo
                )))
            }
        }
    }

    pub(crate) fn comment(&self, number: i64, body: &str) -> Result<(), WorkflowError> {
        self.api(
            &format!("{}/comments", self.issue_path(number)),
            "POST",
            Some(body_payload(body)),
            false,
        )?;
        Ok(())
    }
}

fn is_owner_name(repo: &str) -> bool {
    let mut segments = repo.split('/');
    let Some(owner) = segments.next() else {
        return false;
    };
    let Some(name) = segments.next() else {
        return false;
    };
    !owner.is_empty() && !name.is_empty() && segments.next().is_none()
}

fn labels_payload(labels: &[String]) -> String {
    let rendered: Vec<String> = labels.iter().map(|label| quote_ascii(label)).collect();
    format!("{{\"labels\": [{}]}}", rendered.join(", "))
}

fn body_payload(body: &str) -> String {
    format!("{{\"body\": {}}}", quote_ascii(body))
}

/// Python `urllib.parse.quote(label, safe="")`: keep only RFC 3986 unreserved characters.
fn quote_label_path(label: &str) -> String {
    let mut out = String::with_capacity(label.len());
    for byte in label.bytes() {
        let safe = byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-' | b'~');
        if safe {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Python `normalize_issue`.
pub(crate) fn normalize_issue(object: &Value) -> Snapshot {
    Snapshot {
        labels: normalize_labels(object),
        body: string_field(object, "body"),
    }
}

fn normalize_labels(object: &Value) -> Vec<String> {
    let Some(labels) = object.get("labels") else {
        return Vec::new();
    };
    let Some(items) = labels.as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .map(|item| match item.get("name") {
            Some(value) if truthy(Some(value)) => py_str(value),
            _ => String::new(),
        })
        .collect()
}

fn string_field(object: &Value, field: &str) -> String {
    match object.get(field) {
        Some(Value::String(text)) => text.clone(),
        Some(value) if truthy(Some(value)) => py_str(value),
        _ => String::new(),
    }
}

/// Python `normalize_comments`: id, author, `created_at or updated_at`, body.
pub(crate) fn normalize_comments(items: &[Value]) -> Vec<Comment> {
    items
        .iter()
        .map(|item| {
            let created_at = ["created_at", "updated_at"]
                .iter()
                .find_map(|field| item.get(*field).filter(|value| truthy(Some(value))))
                .map(py_str)
                .unwrap_or_default();
            Comment {
                id: python_int(item.get("id")),
                author: match item.get("user").and_then(|user| user.get("login")) {
                    Some(value) if truthy(Some(value)) => py_str(value),
                    _ => String::new(),
                },
                created_at,
                body: string_field(item, "body"),
            }
        })
        .collect()
}

/// Python `int(value)` for the id shape: numbers truncate, bools are 0/1, strings parse after
/// `str.strip()`. Values Python would raise `ValueError` on become 0 (documented divergence).
fn python_int(value: Option<&Value>) -> i64 {
    match value {
        Some(Value::Number(number)) => number
            .as_i64()
            .or_else(|| number.as_u64().map(|value| value as i64))
            .or_else(|| number.as_f64().map(|value| value as i64))
            .unwrap_or(0),
        Some(Value::Bool(boolean)) => i64::from(*boolean),
        Some(Value::String(text)) => python_strip(text).parse::<i64>().unwrap_or(0),
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_validation_matches_python_fullmatch() {
        assert!(is_owner_name("owner/repo"));
        assert!(!is_owner_name("owner"));
        assert!(!is_owner_name("owner/repo/extra"));
        assert!(!is_owner_name("/repo"));
        assert!(!is_owner_name("owner/"));
        let error = Host::new(HostKind::Github, "nope").expect_err("invalid repo");
        assert_eq!(error.0, "--repo must be owner/name");
    }

    #[test]
    fn request_builders_quote_like_python() {
        assert_eq!(
            labels_payload(&["stage:merge-pending".to_string()]),
            "{\"labels\": [\"stage:merge-pending\"]}"
        );
        assert_eq!(
            body_payload("line\n<!-- χ -->"),
            "{\"body\": \"line\\n<!-- \\u03c7 -->\"}"
        );
        assert_eq!(
            quote_label_path("stage:merge-pending"),
            "stage%3Amerge-pending"
        );
        assert_eq!(quote_label_path("中文"), "%E4%B8%AD%E6%96%87");
    }

    #[test]
    fn normalization_matches_python() {
        let issue = serde_json::json!({
            "number": 5,
            "body": "body",
            "user": {"login": "owner-login"},
            "labels": [{"name": "stage:done"}, {"name": ""}, {}],
        });
        let snapshot = normalize_issue(&issue);
        assert_eq!(snapshot.labels, vec!["stage:done", "", ""]);
        assert_eq!(snapshot.body, "body");
        let comments = normalize_comments(&[
            serde_json::json!({"id": 2, "created_at": "2026-01-01T00:00:02Z", "user": {"login": "a"}, "body": "b"}),
            serde_json::json!({"id": 1, "updated_at": "2026-01-01T00:00:01Z"}),
        ]);
        assert_eq!(comments[0].id, 2);
        assert_eq!(comments[0].author, "a");
        assert_eq!(comments[0].body, "b");
        assert_eq!(comments[1].id, 1);
        assert_eq!(comments[1].created_at, "2026-01-01T00:00:01Z");
        assert_eq!(comments[1].body, "");
    }
}
