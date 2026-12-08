//! Host detection and read-only host reads for `crafty wait`.
//!
//! The Python baseline talks HTTP with `urllib` (30s) and resolves pagination itself; the port keeps
//! the same endpoints, page sizes and `per_page`/`limit` parameter choice but reads through the host
//! CLIs (`gh api` / `tea api`) with the shared subprocess plumbing from `crate::host`. The design
//! note for Phase D1 says "CLI subprocess first, embedded HTTP only for `wait`"; the crate has no
//! HTTP/TLS dependency, so the CLI is the transport. The differential harness replays the same
//! payload shapes through fake `gh`/`tea` executables and compares the request paths, so the
//! endpoint contract stays verified.
//!
//! ## Known divergence (documented, not silent)
//!
//! Host errors are phrased for the CLI transport instead of `urllib`: an HTTP status mentioned in
//! the CLI stderr (`HTTP 401/403/404` for `gh`, the `HTTP/1.x <code>` line `tea api --include` writes
//! to stderr) maps to the Python tool's authentication/not-found messages; other failures report the
//! last CLI stderr line. Python's `urllib.error` wording (`API error 500: <body>`, `network error:
//! ...`) is not reproduced byte for byte — the harness compares only the exit code (always 1, as
//! `raise SystemExit(...)` gives Python) for those cases.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use crate::host::{run_command_with_options, tea_http_status, RunError, RunOptions};
use crate::pyjson::{absolute_path, python_json_error, python_strip};

use super::snapshot::{gitea_snapshot_from, github_snapshot_from, Snapshot};

pub(crate) const PER_PAGE: usize = 100;
/// Gitea's `api.MAX_RESPONSE_ITEMS` default caps a page at 50.
pub(crate) const GITEA_PER_PAGE: usize = 50;
pub(crate) const MAX_PAGES: usize = 20;
const GIT_TIMEOUT: Duration = Duration::from_secs(20);

/// The environment the watcher reads (`PR_WAIT_REMOTE`, `PR_WAIT_CONFIG`, tokens) plus its working
/// directory. Tests construct it directly so they never mutate the process environment.
#[derive(Clone)]
pub(crate) struct WaitEnv {
    pub vars: Vec<(String, String)>,
    pub cwd: PathBuf,
}

impl WaitEnv {
    pub(crate) fn capture() -> Self {
        WaitEnv {
            vars: std::env::vars().collect(),
            cwd: absolute_path(&std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))),
        }
    }

    pub(crate) fn get(&self, key: &str) -> Option<&str> {
        self.vars
            .iter()
            .rev()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    }

    fn truthy(&self, key: &str) -> Option<&str> {
        self.get(key).filter(|value| !value.is_empty())
    }

    fn resolve_optional(&self, name: &str) -> Option<PathBuf> {
        if name.contains('/') {
            let path = PathBuf::from(name);
            return crate::host::which_candidate(&path).then_some(path);
        }
        let path = self.get("PATH").unwrap_or("/usr/bin:/bin");
        for directory in path.split(':') {
            let candidate = Path::new(directory).join(name);
            if crate::host::which_candidate(&candidate) {
                return Some(candidate);
            }
        }
        None
    }
}

/// A `SystemExit("pr_wait: ...")` from the Python tool: message already carries the prefix, exit 1.
#[derive(Debug)]
pub(crate) struct WaitError(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HostKind {
    Github,
    Gitea,
}

/// The API context: host kind, repository and (Gitea) server base URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Info {
    pub host: HostKind,
    pub owner: String,
    pub repo: String,
    pub base: String,
}

/// A `success`ful host-list read; the closure receives the API-relative path (with pagination query).
pub(crate) type Fetch<'a> = dyn Fn(&str) -> Result<Value, WaitError> + 'a;

/// Python `run(cmd)`: 20s timeout, stdout.strip on exit 0, empty string otherwise.
fn run(env: &WaitEnv, command: &[&str]) -> String {
    let mut resolved = Vec::with_capacity(command.len());
    resolved.push(
        env.resolve_optional(command[0])
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| command[0].to_string()),
    );
    resolved.extend(command[1..].iter().map(|argument| (*argument).to_string()));
    let options = RunOptions {
        timeout: GIT_TIMEOUT,
        input: None,
        cwd: Some(&env.cwd),
        env: &env.vars,
    };
    match run_command_with_options(&resolved, &options) {
        Ok(output) if output.code == 0 => python_strip(&output.stdout).to_string(),
        _ => String::new(),
    }
}

/// Infer `(owner, repo, url)` from the origin remote (or `PR_WAIT_REMOTE`), like `remote_info`.
pub(crate) fn remote_info(env: &WaitEnv) -> (Option<String>, Option<String>, Option<String>) {
    let url = match env.truthy("PR_WAIT_REMOTE") {
        Some(value) => value.to_string(),
        None => run(env, &["git", "config", "--get", "remote.origin.url"]),
    };
    match match_remote(&url) {
        Some((owner, repo)) => (Some(owner), Some(repo), Some(url)),
        None => (None, None, None),
    }
}

/// Python regex `(?:[:/])([^/:]+)/([^/]+?)(?:\.git)?$`.
fn match_remote(url: &str) -> Option<(String, String)> {
    let trimmed = url.strip_suffix(".git").unwrap_or(url);
    let slash = trimmed.rfind('/')?;
    let repo = &trimmed[slash + 1..];
    if repo.is_empty() || repo.contains('/') || repo.contains(':') {
        return None;
    }
    let before = &trimmed[..slash];
    let separator = before.rfind(['/', ':'])?;
    let owner = &before[separator + 1..];
    if owner.is_empty() || owner.contains('/') || owner.contains(':') {
        return None;
    }
    Some((owner.to_string(), repo.to_string()))
}

/// The parts of a remote URL `parse_url` derives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedUrl {
    pub host: String,
    pub owner: String,
    pub repo: String,
    pub base: String,
}

/// Python regex `^(?:https?://)?(?:[^@]+@)?([^/:]+)(?::(\d+))?[:/](.+?)(?:\.git)?$`.
pub(crate) fn parse_url(url: &str) -> Option<ParsedUrl> {
    let mut rest = url;
    for scheme in ["https://", "http://"] {
        if let Some(stripped) = rest.strip_prefix(scheme) {
            rest = stripped;
            break;
        }
    }
    if let Some(at) = rest.rfind('@') {
        rest = &rest[at + 1..];
    }
    let host_end = rest.find(['/', ':'])?;
    let host = &rest[..host_end];
    if host.is_empty() {
        return None;
    }
    let mut after = &rest[host_end..];
    let mut port: Option<&str> = None;
    if let Some(stripped) = after.strip_prefix(':') {
        let digits_end = stripped
            .char_indices()
            .take_while(|(_, character)| character.is_ascii_digit())
            .map(|(offset, character)| offset + character.len_utf8())
            .last()
            .unwrap_or(0);
        if digits_end > 0 {
            port = Some(&stripped[..digits_end]);
            after = &stripped[digits_end..];
        }
    }
    let path = after.strip_prefix(['/', ':'])?;
    let path = path.strip_suffix(".git").unwrap_or(path);
    let path = path.strip_prefix(':').unwrap_or(path);
    let parts: Vec<&str> = path.split('/').collect();
    if parts.len() < 2 {
        return None;
    }
    let owner = parts[parts.len() - 2];
    let repo = parts[parts.len() - 1];
    let scheme = if host == "localhost" || host == "127.0.0.1" {
        "http"
    } else {
        "https"
    };
    let mut base = format!("{scheme}://{host}");
    if let Some(port) = port {
        base.push(':');
        base.push_str(port);
    }
    Some(ParsedUrl {
        host: host.to_string(),
        owner: owner.to_string(),
        repo: repo.to_string(),
        base,
    })
}

/// Return the API context, or `None` when a Gitea server cannot be derived.
pub(crate) fn resolve_info(
    host: Option<&str>,
    owner: &str,
    repo: &str,
    server: Option<&str>,
    parsed: Option<&ParsedUrl>,
) -> Option<Info> {
    if host == Some("github") {
        return Some(Info {
            host: HostKind::Github,
            owner: owner.to_string(),
            repo: repo.to_string(),
            base: "https://github.com".to_string(),
        });
    }
    let base = match server.filter(|value| !value.is_empty()) {
        Some(server) => server.trim_end_matches('/').to_string(),
        None => parsed?.base.clone(),
    };
    Some(Info {
        host: HostKind::Gitea,
        owner: owner.to_string(),
        repo: repo.to_string(),
        base,
    })
}

/// Required check names from `.crafty.json`: `PR_WAIT_CONFIG`, then the git toplevel, then the
/// current directory. The first readable+valid JSON file decides (it may name no checks).
pub(crate) fn load_required_checks(env: &WaitEnv) -> Vec<String> {
    let mut candidates: Vec<String> = Vec::new();
    if let Some(override_path) = env.truthy("PR_WAIT_CONFIG") {
        candidates.push(override_path.to_string());
    }
    let toplevel = run(env, &["git", "rev-parse", "--show-toplevel"]);
    if !toplevel.is_empty() {
        candidates.push(format!("{toplevel}/.crafty.json"));
    }
    candidates.push(format!("{}/.crafty.json", env.cwd.display()));
    let mut seen: HashSet<String> = HashSet::new();
    for candidate in candidates {
        let resolved = absolute_path(Path::new(&candidate));
        let resolved_text = resolved.display().to_string();
        if !seen.insert(resolved_text.clone()) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&resolved) else {
            continue;
        };
        let Ok(data) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let workflow = data.get("workflow").filter(|value| value.is_object());
        let required = workflow.and_then(|workflow| workflow.get("required_checks"));
        return match required {
            Some(Value::Array(names)) => names
                .iter()
                .filter(|name| name.as_str().is_some_and(|name| !name.is_empty()))
                .map(|name| name.as_str().unwrap_or_default().to_string())
                .collect(),
            _ => Vec::new(),
        };
    }
    Vec::new()
}

// --------------------------------------------------------------------------- host reads

fn host_program(env: &WaitEnv, host: HostKind) -> Result<(String, String), WaitError> {
    let (tool, flag) = match host {
        HostKind::Github => ("gh", "GITHUB_TOKEN / GH_TOKEN"),
        HostKind::Gitea => ("tea", "GITEA_TOKEN"),
    };
    match env.resolve_optional(tool) {
        Some(path) => Ok((path.display().to_string(), flag.to_string())),
        None => Err(WaitError(format!(
            "pr_wait: cannot read the host: {tool} CLI is not installed ({flag})"
        ))),
    }
}

/// Extract `HTTP <code>` from CLI stderr, the CLI's phrasing of an API status.
fn http_status(text: &str) -> Option<u16> {
    let marker = "HTTP ";
    let start = text.find(marker)? + marker.len();
    let digits: String = text[start..]
        .chars()
        .take_while(|character| character.is_ascii_digit())
        .collect();
    if digits.len() == 3 {
        digits.parse().ok()
    } else {
        None
    }
}

fn classify_host_error(program: String, output: &crate::host::CommandOutput) -> WaitError {
    let detail = if output.stderr.is_empty() {
        &output.stdout
    } else {
        &output.stderr
    };
    // `tea api --include` writes the status line/headers to stderr; `gh` phrases the status inside
    // its error line (`gh: HTTP 404: ...`). Prefer the parsed status line, then the CLI text.
    let status = tea_http_status(&output.stdout, &output.stderr).or_else(|| http_status(detail));
    match status {
        Some(code @ (401 | 403)) => WaitError(format!(
            "pr_wait: authentication failed ({code}); set GITHUB_TOKEN / GITEA_TOKEN"
        )),
        Some(404) => WaitError(
            "pr_wait: not found (wrong owner/repo, PR number, or token scope)".to_string(),
        ),
        Some(code) => WaitError(format!(
            "pr_wait: API error {code}: {}",
            python_strip(detail).chars().take(300).collect::<String>()
        )),
        None => WaitError(format!(
            "pr_wait: API error: {program}: {}",
            python_strip(detail).chars().take(300).collect::<String>()
        )),
    }
}

/// One JSON GET through the host CLI (Python `get_json`).
fn fetch_json(env: &WaitEnv, host: HostKind, path: &str) -> Result<Value, WaitError> {
    let (program, _flag) = host_program(env, host)?;
    let mut command = vec![program.clone(), "api".to_string()];
    // `tea` exits 0 on HTTP 4xx/5xx; `--include` is the only way to see the status. `gh api` keeps
    // its status in the error text and takes the flag nowhere else, so only the Gitea host adds it.
    if host == HostKind::Gitea {
        command.push("--include".to_string());
    }
    command.push(path.to_string());
    let options = RunOptions {
        timeout: Duration::from_secs(30),
        input: None,
        cwd: None,
        env: &env.vars,
    };
    let output = run_command_with_options(&command, &options).map_err(|error| match error {
        RunError::NotFound(_) => WaitError(format!(
            "pr_wait: cannot read the host: {program} CLI is not installed"
        )),
        RunError::Timeout { .. } => {
            WaitError(format!("pr_wait: network error: {program} timed out"))
        }
        RunError::Spawn { error, .. } => {
            WaitError(format!("pr_wait: cannot read the host: {program}: {error}"))
        }
    })?;
    let http_failure =
        tea_http_status(&output.stdout, &output.stderr).is_some_and(|code| code >= 400);
    if output.code != 0 || http_failure {
        return Err(classify_host_error(program, &output));
    }
    let text = output.stdout;
    serde_json::from_str(&text).map_err(|error| {
        WaitError(format!(
            "pr_wait: API returned invalid JSON: {}",
            python_json_error(&error, &text)
        ))
    })
}

/// Read every page of a list endpoint, deduplicating a host that ignores pagination. The page loop
/// itself is shared in [`crate::host::read_json_pages`]; the parameters here are the Python tool's
/// `per_page=100` (GitHub) and `limit=50` (Gitea) contract.
pub(crate) fn get_pages(
    path: &str,
    key: Option<&str>,
    param: &str,
    page_size: usize,
    fetch: &Fetch<'_>,
) -> Result<Vec<Value>, WaitError> {
    crate::host::read_json_pages(path, key, param, page_size, MAX_PAGES, |url| fetch(url))
}

fn pull_head(pr: &Value) -> Result<String, WaitError> {
    pr.get("head")
        .and_then(Value::as_object)
        .and_then(|head| head.get("sha"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| WaitError("pr_wait: the host payload has no head SHA".to_string()))
}

/// Fetch and assemble a GitHub snapshot (`github_snapshot` in the Python tool).
pub(crate) fn github_snapshot(
    info: &Info,
    number: i64,
    fetch: &Fetch<'_>,
) -> Result<Snapshot, WaitError> {
    let base = format!("/repos/{}/{}", info.owner, info.repo);
    let pr = fetch(&format!("{base}/pulls/{number}"))?;
    let head = pull_head(&pr)?;
    let check_runs = get_pages(
        &format!("{base}/commits/{head}/check-runs"),
        Some("check_runs"),
        "per_page",
        PER_PAGE,
        fetch,
    )?;
    let statuses = get_pages(
        &format!("{base}/commits/{head}/status"),
        Some("statuses"),
        "per_page",
        PER_PAGE,
        fetch,
    )?;
    let reviews = get_pages(
        &format!("{base}/pulls/{number}/reviews"),
        None,
        "per_page",
        PER_PAGE,
        fetch,
    )?;
    github_snapshot_from(&pr, &check_runs, &statuses, &reviews)
        .ok_or_else(|| WaitError("pr_wait: the host payload has no head SHA".to_string()))
}

/// Fetch and assemble a Gitea snapshot (`gitea_snapshot` in the Python tool).
pub(crate) fn gitea_snapshot(
    info: &Info,
    number: i64,
    fetch: &Fetch<'_>,
) -> Result<Snapshot, WaitError> {
    let base = format!("/repos/{}/{}", info.owner, info.repo);
    let pr = fetch(&format!("{base}/pulls/{number}"))?;
    let head = pull_head(&pr)?;
    let status = fetch(&format!("{base}/commits/{head}/status"))?;
    let statuses = match status.get("statuses") {
        Some(Value::Array(statuses)) => statuses.clone(),
        _ => Vec::new(),
    };
    let reviews = get_pages(
        &format!("{base}/pulls/{number}/reviews"),
        None,
        "limit",
        GITEA_PER_PAGE,
        fetch,
    )?;
    gitea_snapshot_from(&pr, &statuses, &reviews)
        .ok_or_else(|| WaitError("pr_wait: the host payload has no head SHA".to_string()))
}

/// Fetch one snapshot through the real host CLI (the watcher's per-poll read).
pub(crate) fn fetch_snapshot(
    env: &WaitEnv,
    info: &Info,
    number: i64,
) -> Result<Snapshot, WaitError> {
    match info.host {
        HostKind::Github => github_snapshot(info, number, &|path| {
            fetch_json(env, HostKind::Github, path)
        }),
        HostKind::Gitea => {
            gitea_snapshot(info, number, &|path| fetch_json(env, HostKind::Gitea, path))
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::host::CommandOutput;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn unique_directory(label: &str) -> PathBuf {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let count = COUNTER.fetch_add(1, Ordering::SeqCst);
        let directory = std::env::temp_dir().join(format!(
            "crafty-wait-host-{label}-{}-{count}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("create bin directory");
        directory
    }

    fn write_fake(directory: &Path, name: &str, script: &str) {
        let path = directory.join(name);
        std::fs::write(&path, script).expect("write fake host");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }

    fn env_for(directory: &Path, extra: &[(&str, &str)]) -> WaitEnv {
        let mut vars = vec![
            ("PATH".to_string(), directory.display().to_string()),
            (
                "FAKE_WAIT_LOG".to_string(),
                directory.join("calls.log").display().to_string(),
            ),
        ];
        for (key, value) in extra {
            vars.push(((*key).to_string(), (*value).to_string()));
        }
        WaitEnv {
            vars,
            cwd: directory.to_path_buf(),
        }
    }

    /// Retry a fake-host read a few times: the test spawns real `/bin/sh` processes, and under a
    /// loaded shared runner the OS can transiently refuse a spawn (`Resource temporarily
    /// unavailable`). A deterministic defect still fails every attempt, so this only removes the
    /// environmental flake from the gate.
    fn fetch_with_retry(env: &WaitEnv, host: HostKind, path: &str) -> Result<Value, WaitError> {
        let mut last = None;
        for attempt in 0..5 {
            match fetch_json(env, host, path) {
                Ok(value) => return Ok(value),
                Err(error) => {
                    last = Some(error);
                    std::thread::sleep(std::time::Duration::from_millis(20 * (attempt + 1)));
                }
            }
        }
        Err(last.expect("at least one attempt ran"))
    }

    /// Replays the real `tea api --include` shape: status line and headers to stderr, body to stdout,
    /// still exiting 0 on an HTTP error unless the test asks for a network failure.
    const FAKE_HOST: &str = r#"#!/bin/sh
printf '%s\n' "$@" >> "${FAKE_WAIT_LOG:?}"
status="${FAKE_WAIT_STATUS:-200}"
if [ -n "${FAKE_WAIT_FAIL:-}" ]; then
  printf 'connection refused\n' >&2
  exit 1
fi
if [ "$status" -ge 400 ]; then
  printf 'HTTP/1.1 %s Error\r\n\r\n' "$status" >&2
  printf '{"message": "boom"}\n'
  exit 0
fi
printf 'HTTP/1.1 200 OK\r\n\r\n' >&2
printf '{"title": "t"}\n'
"#;

    #[test]
    fn gitea_fetch_adds_include_and_fails_on_an_exit_zero_http_error() {
        let directory = unique_directory("tea");
        write_fake(&directory, "tea", FAKE_HOST);
        let env = env_for(&directory, &[]);
        assert_eq!(
            fetch_with_retry(&env, HostKind::Gitea, "/repos/o/r/issues/7").expect("read"),
            serde_json::json!({"title": "t"})
        );
        let calls = std::fs::read_to_string(directory.join("calls.log")).unwrap_or_default();
        assert!(calls.lines().any(|line| line == "--include"), "{calls}");
        assert!(
            calls.lines().any(|line| line == "/repos/o/r/issues/7"),
            "{calls}"
        );
        // tea exits 0 on 4xx; the parsed status must still become the Python tool's error.
        let env = env_for(&directory, &[("FAKE_WAIT_STATUS", "403")]);
        let error = fetch_json(&env, HostKind::Gitea, "/repos/o/r/issues/7").expect_err("403");
        assert_eq!(
            error.0,
            "pr_wait: authentication failed (403); set GITHUB_TOKEN / GITEA_TOKEN"
        );
        let env = env_for(&directory, &[("FAKE_WAIT_STATUS", "404")]);
        assert_eq!(
            fetch_json(&env, HostKind::Gitea, "/repos/o/r/issues/7")
                .expect_err("404")
                .0,
            "pr_wait: not found (wrong owner/repo, PR number, or token scope)"
        );
        // No status line: the CLI failure keeps its previous wording.
        let env = env_for(&directory, &[("FAKE_WAIT_FAIL", "1")]);
        let error = fetch_json(&env, HostKind::Gitea, "/repos/o/r/issues/7").expect_err("failure");
        assert!(error.0.starts_with("pr_wait: API error: "), "{}", error.0);
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn github_fetch_does_not_request_the_include_flag() {
        let directory = unique_directory("gh");
        write_fake(&directory, "gh", FAKE_HOST);
        let env = env_for(&directory, &[]);
        assert_eq!(
            fetch_with_retry(&env, HostKind::Github, "/repos/o/r/issues/7").expect("read"),
            serde_json::json!({"title": "t"})
        );
        let calls = std::fs::read_to_string(directory.join("calls.log")).unwrap_or_default();
        assert!(!calls.lines().any(|line| line == "--include"), "{calls}");
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn classify_host_error_prefers_the_include_status_line() {
        let output = CommandOutput {
            code: 0,
            stdout: "{\"message\": \"boom\"}".to_string(),
            stderr: "NOTE: no gitea login detected\nHTTP/1.1 500 Internal Server Error\r\n\r\n"
                .to_string(),
        };
        assert!(
            classify_host_error("tea".to_string(), &output)
                .0
                .starts_with("pr_wait: API error 500: "),
            "{}",
            classify_host_error("tea".to_string(), &output).0
        );
        // The gh text shape (`gh: HTTP 404: …`) still classifies without a status line.
        let output = CommandOutput {
            code: 1,
            stdout: String::new(),
            stderr: "gh: HTTP 404: Not Found".to_string(),
        };
        assert_eq!(
            classify_host_error("gh".to_string(), &output).0,
            "pr_wait: not found (wrong owner/repo, PR number, or token scope)"
        );
    }
}
