//! Host adapter for `crafty merge`: `gh api`/`tea api` reads and writes, pagination and snapshot
//! assembly (the Python tool's `api`, `get_pages`, `snapshot_github` and `snapshot_gitea`).
//!
//! The Python tool talks HTTP through `urllib`; this port shells out to the host CLI (the crate
//! carries no HTTP/TLS stack) and delegates authentication to the CLI's own credentials. To keep
//! the Python tool's observable contract the port asks the CLI for response headers
//! (`--include`/`-i`): the HTTP status decides Gitea's 200-merge vs 201-enqueue answer and names
//! the error in `auto_merge: API <code> on <url>: <body>` exactly like Python's `HTTPError` path.
//! `gh` writes headers to stdout, `tea` writes them to stderr; both shapes are parsed here.
//!
//! Pagination is the Python loop, not `gh --paginate`: read `<param>=<page_size>&page=<n>` until a
//! page yields no fresh items (empty page or a host that repeats the previous page), deduplicating
//! by the JSON marker of each item, with the same 20-page cap. That is what makes a page capped
//! below the requested size (Gitea's `MAX_RESPONSE_ITEMS` = 50) unable to hide a high-risk path.
//!
//! Divergences (see `merge::mod`): a host payload that is malformed enough for the Python tool to
//! raise a traceback (missing `head.sha`, non-list page bodies) is reported as a host/config error;
//! the CLI timeout is the shared 60 s instead of Python's 20 s/30 s HTTP timeouts.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::host::{self, parse_json, run_command_with_stdin};
use crate::pyjson::{py_str, python_strip};

use super::config::truthy;
use super::rules::{
    linked_issue, python_int_or_zero, review_sets, value_or, Comment, EnqueueCall, MergeCall,
    Snapshot, GITEA_CHANGES_STATES, GITHUB_APPROVED, GITHUB_CHANGES_STATES,
};
use super::MergeError;

pub(crate) const PER_PAGE: usize = 100;
pub(crate) const GITEA_PER_PAGE: usize = 50; // Gitea's api.MAX_RESPONSE_ITEMS default
pub(crate) const MAX_PAGES: usize = 20;

/// How the Python tool names the two hosts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HostKind {
    Github,
    Gitea,
}

impl HostKind {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "github" => Some(HostKind::Github),
            "gitea" => Some(HostKind::Gitea),
            _ => None,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            HostKind::Github => "github",
            HostKind::Gitea => "gitea",
        }
    }
}

/// One parsed API answer: the JSON body Python's `api` returns plus the HTTP status.
#[derive(Debug, Clone)]
pub(crate) struct ApiResponse {
    pub body: Value,
    pub status: i64,
}

/// The resolved host: repository slug, the Python `api` base URL (for error wording) and the host
/// CLI path prefix.
#[derive(Debug)]
pub(crate) struct Host {
    pub kind: HostKind,
    base_url: String,
    cli_prefix: String,
}

impl Host {
    /// Python `snapshot_github`/`snapshot_gitea` base construction. `server` is the already-resolved
    /// Gitea base URL (`--server` or `GITEA_SERVER`, possibly empty).
    pub(crate) fn new(kind: HostKind, owner: &str, name: &str, server: &str) -> Self {
        let repo = format!("{owner}/{name}");
        let (base_url, cli_prefix) = match kind {
            HostKind::Github => (
                format!("https://api.github.com/repos/{repo}"),
                format!("repos/{repo}"),
            ),
            HostKind::Gitea => (
                format!("{}/api/v1/repos/{repo}", server.trim_end_matches('/')),
                format!("/repos/{repo}"),
            ),
        };
        Host {
            kind,
            base_url,
            cli_prefix,
        }
    }

    /// The Python `api()` call for one endpoint suffix (`/pulls/7`, including any query string).
    fn call(
        &self,
        suffix: &str,
        method: &str,
        payload: Option<String>,
    ) -> Result<ApiResponse, MergeError> {
        raw_api(
            self.kind,
            &self.base_url,
            &self.cli_prefix,
            suffix,
            method,
            payload.as_deref(),
        )
    }

    /// Build the normalized snapshot the rules consume (Python `snapshot_github`/`snapshot_gitea`).
    pub(crate) fn snapshot(&self, number: i64) -> Result<Snapshot, MergeError> {
        let base_url = self.base_url.clone();
        let mut read = |url: &str| {
            let suffix = url
                .strip_prefix(base_url.as_str())
                .unwrap_or(url)
                .to_string();
            self.call(&suffix, "GET", None)
                .map(|response| response.body)
        };
        snapshot_impl(
            self.kind,
            number,
            &self.base_url,
            &self.cli_prefix,
            &mut read,
        )
    }
}

// --------------------------------------------------------------------------- host CLI

/// Build and run one host CLI request, then decode headers/body.
pub(crate) fn raw_api(
    kind: HostKind,
    base_url: &str,
    cli_prefix: &str,
    suffix: &str,
    method: &str,
    payload: Option<&str>,
) -> Result<ApiResponse, MergeError> {
    let url = format!("{base_url}{suffix}");
    let cli_path = format!("{cli_prefix}{suffix}");
    let mut command = match kind {
        HostKind::Github => vec!["gh".to_string(), "api".to_string(), "--include".to_string()],
        HostKind::Gitea => vec![
            "tea".to_string(),
            "api".to_string(),
            "--include".to_string(),
        ],
    };
    if method != "GET" {
        command.push("-X".to_string());
        command.push(method.to_string());
    }
    match kind {
        HostKind::Github => {
            if payload.is_some() {
                command.push("--input".to_string());
                command.push("-".to_string());
            }
        }
        HostKind::Gitea => {
            if let Some(payload) = payload {
                command.push("-d".to_string());
                command.push(payload.to_string());
            }
        }
    }
    command.push(cli_path);
    let output = run_command_with_stdin(&command, payload)
        .map_err(|error| MergeError(format!("network error: {}", error.python_message())))?;
    let (status, body_text) = split_response(kind, &output.stdout, &output.stderr);
    // `tea` exits 0 on HTTP 4xx/5xx, so the `--include` status line, not the exit code, decides
    // whether the call succeeded. Python's `urllib` raises `HTTPError` here; keep the same outcome.
    if let Some(status) = status.filter(|status| *status >= 400) {
        let text: String = body_text.chars().take(300).collect();
        return Err(MergeError(format!("API {status} on {url}: {text}")));
    }
    if output.code != 0 {
        if let Some(status) = status.or_else(|| status_from_error_text(&output.stderr)) {
            let text: String = body_text.chars().take(300).collect();
            return Err(MergeError(format!("API {status} on {url}: {text}")));
        }
        let message = host::last_output_line(&output.stdout, &output.stderr)
            .unwrap_or_else(|| "unknown error".to_string());
        return Err(MergeError(format!("network error: {message}")));
    }
    let status = status.unwrap_or(200);
    let body = if python_strip(&body_text).is_empty() {
        Value::Object(Default::default())
    } else {
        parse_json(&body_text, "{}")
            .map_err(|message| MergeError(format!("host returned non-JSON for {url}: {message}")))?
    };
    Ok(ApiResponse { body, status })
}

/// Split a `--include` answer into `(status, body)`: `gh` puts headers and body on stdout, `tea`
/// puts headers on stderr and the body on stdout.
fn split_response(kind: HostKind, stdout: &str, stderr: &str) -> (Option<i64>, String) {
    let headers = match kind {
        HostKind::Github => stdout,
        HostKind::Gitea => stderr,
    };
    if let Some(status) = parse_status_line(headers) {
        let body = match kind {
            HostKind::Github => strip_headers(stdout).unwrap_or_default(),
            HostKind::Gitea => stdout.to_string(),
        };
        return (Some(status), body);
    }
    (None, stdout.to_string())
}

/// Parse the last `HTTP/<version> <code> <reason>` line in a `--include` header block. `gh` starts
/// its output with the status line; `tea` may print a `NOTE:` line (or several) before it, so scan
/// every line and take the last status line instead of requiring the first one.
fn parse_status_line(text: &str) -> Option<i64> {
    text.lines()
        .map(str::trim)
        .rfind(|line| line.starts_with("HTTP/"))?
        .split_whitespace()
        .skip(1)
        .find_map(|token| token.parse::<i64>().ok())
        .filter(|code| (100..600).contains(code))
}

/// The body after the blank line that ends the headers; `None` when no header block is present.
/// `tea` can precede the headers with a `NOTE:` line, so locate the first header status line rather
/// than requiring the text to start with `HTTP/` (the GitHub shape still starts with it).
fn strip_headers(text: &str) -> Option<String> {
    let mut offset = 0;
    let mut block = None;
    for line in text.split_inclusive('\n') {
        if line.trim_start().starts_with("HTTP/") {
            block = Some(&text[offset..]);
            break;
        }
        offset += line.len();
    }
    let block = block?;
    if let Some(end) = block.find("\r\n\r\n") {
        return Some(block[end + 4..].to_string());
    }
    if let Some(end) = block.find("\n\n") {
        return Some(block[end + 2..].to_string());
    }
    Some(String::new())
}

/// Last-resort status extraction from a CLI error line (`gh: HTTP 404: Not Found (...)`).
fn status_from_error_text(stderr: &str) -> Option<i64> {
    let position = stderr.find("HTTP ")?;
    let digits: String = stderr[position + "HTTP ".len()..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits
        .parse::<i64>()
        .ok()
        .filter(|code| (100..600).contains(code))
}

// --------------------------------------------------------------------------- pagination

/// Python `get_pages`: read every page of a list endpoint until no fresh item arrives.
pub(crate) fn get_pages(
    read: &mut dyn FnMut(&str) -> Result<Value, MergeError>,
    base_url: &str,
    path: &str,
    key: Option<&str>,
    param: &str,
    page_size: usize,
) -> Result<Vec<Value>, MergeError> {
    let mut items = Vec::new();
    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for page in 1..=MAX_PAGES {
        let separator = if path.contains('?') { "&" } else { "?" };
        let url = format!("{base_url}{path}{separator}{param}={page_size}&page={page}");
        let payload = read(&url)?;
        let batch: Vec<Value> = match key {
            None => match payload {
                Value::Array(items) => items,
                _ => Vec::new(),
            },
            Some(key) => match payload.get(key) {
                Some(Value::Array(items)) => items.clone(),
                _ => Vec::new(),
            },
        };
        if batch.is_empty() {
            break;
        }
        let mut fresh = Vec::new();
        for item in batch {
            let marker = dedupe_marker(&item);
            if !seen.insert(marker) {
                continue;
            }
            fresh.push(item);
        }
        if fresh.is_empty() {
            break;
        }
        items.extend(fresh);
    }
    Ok(items)
}

/// Python `json.dumps(item, sort_keys=True)` for dict/list items, `str(item)` otherwise; equality
/// within one run is what the dedupe needs, so serde's sorted-key rendering is equivalent.
fn dedupe_marker(item: &Value) -> String {
    match item {
        Value::Object(_) | Value::Array(_) => {
            serde_json::to_string(item).unwrap_or_else(|_| py_str(item))
        }
        other => py_str(other),
    }
}

// --------------------------------------------------------------------------- snapshot assembly

/// Python `snapshot_github`/`snapshot_gitea` with an injectable `read` (the Python `fetch` hook the
/// self-test uses to prove pagination, comment ids and review binding are wired into the fetch path).
pub(crate) fn snapshot_impl(
    kind: HostKind,
    number: i64,
    base_url: &str,
    cli_prefix: &str,
    read: &mut dyn FnMut(&str) -> Result<Value, MergeError>,
) -> Result<Snapshot, MergeError> {
    let pr = read(&format!("{base_url}/pulls/{number}"))?;
    let head = pr
        .get("head")
        .and_then(|head| head.get("sha"))
        .filter(|sha| truthy(Some(sha)))
        .map(py_str)
        .ok_or_else(|| MergeError(format!("host payload for PR #{number} has no head.sha")))?;
    let files: Vec<String>;
    let mut checks: BTreeMap<String, String> = BTreeMap::new();
    match kind {
        HostKind::Github => {
            files = file_names(&get_pages(
                read,
                base_url,
                &format!("/pulls/{number}/files"),
                None,
                "per_page",
                PER_PAGE,
            )?);
            for item in get_pages(
                read,
                base_url,
                &format!("/commits/{head}/check-runs"),
                Some("check_runs"),
                "per_page",
                PER_PAGE,
            )? {
                let name = item.get("name").map(py_str).unwrap_or_default();
                let state = match item.get("conclusion").filter(|value| truthy(Some(value))) {
                    Some(value) => py_str(value),
                    None => match item.get("status").filter(|value| truthy(Some(value))) {
                        Some(value) => py_str(value),
                        None => "pending".to_string(),
                    },
                };
                checks.insert(name, state);
            }
        }
        HostKind::Gitea => {
            files = file_names(&get_pages(
                read,
                base_url,
                &format!("/pulls/{number}/files"),
                None,
                "limit",
                GITEA_PER_PAGE,
            )?);
            let status = read(&format!("{base_url}/commits/{head}/status"))?;
            let combined = value_or(status.get("state"), "");
            if !combined.is_empty() {
                checks.insert(
                    "ci".to_string(),
                    match combined.as_str() {
                        "success" => "success".to_string(),
                        "failure" => "failure".to_string(),
                        _ => "pending".to_string(),
                    },
                );
            }
            if let Some(items) = status.get("statuses").and_then(Value::as_array) {
                for item in items {
                    let name = match item.get("context").filter(|value| truthy(Some(value))) {
                        Some(value) => py_str(value),
                        None => match item.get("name").filter(|value| truthy(Some(value))) {
                            Some(value) => py_str(value),
                            None => "check".to_string(),
                        },
                    };
                    let state = match item.get("status").filter(|value| truthy(Some(value))) {
                        Some(value) => py_str(value),
                        None => "pending".to_string(),
                    };
                    checks.insert(name, state);
                }
            }
        }
    }
    let comments = get_pages(
        read,
        base_url,
        &format!("/issues/{number}/comments"),
        None,
        match kind {
            HostKind::Github => "per_page",
            HostKind::Gitea => "limit",
        },
        match kind {
            HostKind::Github => PER_PAGE,
            HostKind::Gitea => GITEA_PER_PAGE,
        },
    )?;
    let comments = normalize_comments(&comments);
    let mut issue_labels = Vec::new();
    if let Some(issue_number) = linked_issue(&value_or(pr.get("body"), "")) {
        let issue = read(&format!("{base_url}/issues/{issue_number}"))?;
        issue_labels = label_names(&issue);
    }
    let reviews = get_pages(
        read,
        base_url,
        &format!("/pulls/{number}/reviews"),
        None,
        match kind {
            HostKind::Github => "per_page",
            HostKind::Gitea => "limit",
        },
        match kind {
            HostKind::Github => PER_PAGE,
            HostKind::Gitea => GITEA_PER_PAGE,
        },
    )?;
    let changes_states: &[&str] = match kind {
        HostKind::Github => &GITHUB_CHANGES_STATES,
        HostKind::Gitea => &GITEA_CHANGES_STATES,
    };
    let (approvals, changes_requested) =
        review_sets(&reviews, &head, GITHUB_APPROVED, changes_states);
    let merge_call = make_merge_call(
        kind,
        base_url.to_string(),
        cli_prefix.to_string(),
        number,
        head.clone(),
    );
    let enqueue_call = match kind {
        HostKind::Github => None,
        HostKind::Gitea => Some(make_enqueue_call(
            base_url.to_string(),
            cli_prefix.to_string(),
            number,
            head.clone(),
        )),
    };
    let author = match pr
        .get("user")
        .filter(|user| truthy(Some(user)))
        .and_then(|user| user.get("login"))
    {
        Some(login) if truthy(Some(login)) => py_str(login),
        _ => String::new(),
    };
    Ok(Snapshot {
        host: kind.as_str(),
        head,
        state: pr.get("state").cloned().unwrap_or(Value::Null),
        merged: pr.get("merged").is_some_and(|value| truthy(Some(value))),
        draft: pr.get("draft").is_some_and(|value| truthy(Some(value))),
        mergeable: pr.get("mergeable").cloned().unwrap_or(Value::Null),
        body: value_or(pr.get("body"), ""),
        author,
        labels: label_names(&pr),
        files,
        checks,
        approvals,
        changes_requested,
        comments,
        issue_labels,
        merge_call: Some(merge_call),
        enqueue_call,
    })
}

fn file_names(items: &[Value]) -> Vec<String> {
    items
        .iter()
        .map(|item| match item.get("filename") {
            Some(value) => py_str(value),
            None => String::new(),
        })
        .collect()
}

fn label_names(object: &Value) -> Vec<String> {
    let Some(items) = object.get("labels").and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .map(|item| match item.get("name") {
            Some(value) => py_str(value),
            None => String::new(),
        })
        .collect()
}

fn normalize_comments(items: &[Value]) -> Vec<Comment> {
    items
        .iter()
        .map(|item| Comment {
            id: python_int_or_zero(item.get("id")),
            author: match item
                .get("user")
                .filter(|user| truthy(Some(user)))
                .and_then(|user| user.get("login"))
            {
                Some(login) if truthy(Some(login)) => py_str(login),
                _ => String::new(),
            },
            created_at: value_or(item.get("created_at"), ""),
            body: value_or(item.get("body"), ""),
        })
        .collect()
}

/// Python `snapshot_github`'s `merge_call` closure: PUT with `{"merge_method", "sha"}`.
fn make_merge_call(
    kind: HostKind,
    base_url: String,
    cli_prefix: String,
    number: i64,
    head: String,
) -> MergeCall {
    Box::new(move |method: &str| {
        let suffix = format!("/pulls/{number}/merge");
        let payload = match kind {
            HostKind::Github => format!(
                "{{\"merge_method\": {}, \"sha\": {}}}",
                crate::pyjson::quote_ascii(method),
                crate::pyjson::quote_ascii(&head)
            ),
            HostKind::Gitea => format!(
                "{{\"Do\": {}, \"head_commit_id\": {}}}",
                crate::pyjson::quote_ascii(method),
                crate::pyjson::quote_ascii(&head)
            ),
        };
        let verb = match kind {
            HostKind::Github => "PUT",
            HostKind::Gitea => "POST",
        };
        let response = raw_api(kind, &base_url, &cli_prefix, &suffix, verb, Some(&payload))?;
        Ok((response.body, response.status))
    })
}

/// Python `snapshot_gitea`'s `enqueue_call` closure: POST `{"head_commit_id", "jump": false}`.
fn make_enqueue_call(
    base_url: String,
    cli_prefix: String,
    number: i64,
    head: String,
) -> EnqueueCall {
    Box::new(move || {
        let suffix = format!("/pulls/{number}/merge-queue");
        let payload = format!(
            "{{\"head_commit_id\": {}, \"jump\": false}}",
            crate::pyjson::quote_ascii(&head)
        );
        let response = raw_api(
            HostKind::Gitea,
            &base_url,
            &cli_prefix,
            &suffix,
            "POST",
            Some(&payload),
        )?;
        Ok(response.body)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_status_line_skips_tea_note_lines_and_takes_the_last_status() {
        // tea 0.14.1 prints a NOTE line before the `--include` header block on stderr.
        let text = "NOTE: no gitea login detected, using the default login\n\
                    HTTP/1.0 201 Created\r\n\
                    Content-Type: application/json\r\n\r\n";
        assert_eq!(parse_status_line(text), Some(201));
        // A redirect chain: the final status decides.
        assert_eq!(
            parse_status_line("HTTP/1.1 301 Moved Permanently\nHTTP/1.1 200 OK\n"),
            Some(200)
        );
        assert_eq!(parse_status_line("NOTE: no login\nboom\n"), None);
        // The GitHub shape still starts with the status line.
        assert_eq!(parse_status_line("HTTP/2.0 200 OK\r\n\r\n"), Some(200));
        assert_eq!(parse_status_line(""), None);
    }

    #[test]
    fn strip_headers_tolerates_a_leading_note_and_keeps_the_github_shape() {
        let gitea = "NOTE: no gitea login detected\n\
                     HTTP/1.1 200 OK\r\n\
                     Content-Type: application/json\r\n\r\n\
                     {\"state\":\"success\"}";
        assert_eq!(
            strip_headers(gitea).as_deref(),
            Some("{\"state\":\"success\"}")
        );
        let github = "HTTP/2.0 200 OK\r\nServer: GitHub\r\n\r\n{}\n";
        assert_eq!(strip_headers(github).as_deref(), Some("{}\n"));
        assert_eq!(strip_headers("NOTE: no login\nboom\n"), None);
    }

    #[test]
    fn gitea_split_response_keeps_a_201_from_stderr_after_the_note() {
        let stderr = "NOTE: no gitea login detected, using the default login\n\
                      HTTP/1.0 201 Created\r\nContent-Type: application/json\r\n\r\n";
        let (status, body) = split_response(HostKind::Gitea, "{\"merged\":false}", stderr);
        assert_eq!(status, Some(201));
        assert_eq!(body, "{\"merged\":false}");
    }
}
