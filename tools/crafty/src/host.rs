//! Shared host-CLI plumbing for `report --apply` and `workflow --online`.
//!
//! The Python tools shell out to the host CLI (`gh`/`tea`); both ports need the same subprocess
//! semantics (the Python tools' 60-second timeout, missing-binary/exit-code classification), the
//! same Python `json`/`str` rendering of host values, the same "is this marker the latest one"
//! dedupe rule, the same paginated-list reads, the same Gitea label-id lookup, and the same
//! classification of a `tea api --include` HTTP status (tea exits 0 on 4xx/5xx). Exactly one
//! implementation lives here; the command that owns a host API contract keeps building its own
//! command lines and paths.

use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::pyjson;

pub(crate) const COMMAND_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone)]
pub(crate) struct CommandOutput {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Why a host command could not be run to completion.
#[derive(Debug)]
pub(crate) enum RunError {
    /// The executable is not on `PATH` (`subprocess.run` raises `FileNotFoundError`).
    NotFound(String),
    /// The process could not be spawned for another reason (permissions, resource limits).
    Spawn {
        program: String,
        error: std::io::Error,
    },
    /// The child exceeded the timeout and was killed.
    Timeout { program: String, seconds: u64 },
}

impl RunError {
    /// Wording used by `agent_report.py::run_command` (exit 1 input error there).
    pub(crate) fn report_message(&self) -> String {
        match self {
            RunError::NotFound(program) => format!("command not found: {program}"),
            RunError::Spawn { program, error } => format!("cannot run {program}: {error}"),
            RunError::Timeout { program, seconds } => {
                format!("command timed out after {seconds}s: {program}")
            }
        }
    }

    /// Wording used by `workflow_check.py::_run`, which converts `OSError` into a `CheckError`
    /// (exit 2). The timeout path is a documented divergence: the Python tool lets
    /// `subprocess.TimeoutExpired` escape as a traceback, the port reports a host error instead.
    pub(crate) fn python_message(&self) -> String {
        match self {
            RunError::NotFound(program) => format!(
                "cannot run {program}: [Errno 2] No such file or directory: {}",
                pyjson::py_str_repr(program)
            ),
            RunError::Spawn { program, error } => {
                format!(
                    "cannot run {program}: {}",
                    pyjson::python_os_error(error, program)
                )
            }
            RunError::Timeout { program, seconds } => {
                format!("command timed out after {seconds}s: {program}")
            }
        }
    }
}

/// Options for a host command that needs more than the shared defaults: a timeout, stdin, a working
/// directory or extra environment variables (the `runtime` subcommands run their external command in
/// the project root with the request context exported).
pub(crate) struct RunOptions<'a> {
    pub timeout: Duration,
    pub input: Option<&'a str>,
    pub cwd: Option<&'a std::path::Path>,
    pub env: &'a [(String, String)],
}

/// Run a host command with the Python tools' 60-second timeout and text output.
pub(crate) fn run_command(command: &[String]) -> Result<CommandOutput, RunError> {
    run_command_full(command, COMMAND_TIMEOUT, None, None, &[])
}

/// Run a host command with `input` fed to its stdin (the `gh api --input -` payload).
pub(crate) fn run_command_with_stdin(
    command: &[String],
    input: Option<&str>,
) -> Result<CommandOutput, RunError> {
    run_command_full(command, COMMAND_TIMEOUT, input, None, &[])
}

/// Run a host command with explicit timeout, stdin, working directory and environment overrides.
pub(crate) fn run_command_with_options(
    command: &[String],
    options: &RunOptions<'_>,
) -> Result<CommandOutput, RunError> {
    run_command_full(
        command,
        options.timeout,
        options.input,
        options.cwd,
        options.env,
    )
}

#[cfg(test)]
fn run_command_with_timeout(
    command: &[String],
    timeout: Duration,
) -> Result<CommandOutput, RunError> {
    run_command_full(command, timeout, None, None, &[])
}

fn run_command_full(
    command: &[String],
    timeout: Duration,
    input: Option<&str>,
    cwd: Option<&std::path::Path>,
    env: &[(String, String)],
) -> Result<CommandOutput, RunError> {
    let Some(program) = command.first() else {
        return Err(RunError::NotFound(String::new()));
    };
    let mut builder = Command::new(program);
    builder.args(&command[1..]);
    if let Some(directory) = cwd {
        builder.current_dir(directory);
    }
    for (key, value) in env {
        builder.env(key, value);
    }
    if input.is_some() {
        builder.stdin(Stdio::piped());
    }
    let mut child = builder
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                RunError::NotFound(program.clone())
            } else {
                RunError::Spawn {
                    program: program.clone(),
                    error,
                }
            }
        })?;
    let stdin_handle = input.map(|text| {
        let mut pipe = child.stdin.take().expect("stdin was piped above");
        let bytes = text.as_bytes().to_vec();
        std::thread::spawn(move || {
            let _ = pipe.write_all(&bytes);
        })
    });
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_handle = stdout_pipe.map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buffer = Vec::new();
            let _ = pipe.read_to_end(&mut buffer);
            buffer
        })
    });
    let stderr_handle = stderr_pipe.map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buffer = Vec::new();
            let _ = pipe.read_to_end(&mut buffer);
            buffer
        })
    });

    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    let _ = child.kill();
                    break child.wait().unwrap_or_default();
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(RunError::Spawn {
                    program: program.clone(),
                    error,
                });
            }
        }
    };
    if let Some(handle) = stdin_handle {
        let _ = handle.join();
    }
    let stdout = stdout_handle
        .map(|handle| handle.join().unwrap_or_default())
        .unwrap_or_default();
    let stderr = stderr_handle
        .map(|handle| handle.join().unwrap_or_default())
        .unwrap_or_default();
    if timed_out {
        return Err(RunError::Timeout {
            program: program.clone(),
            seconds: timeout.as_secs(),
        });
    }
    Ok(CommandOutput {
        code: status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&stdout).to_string(),
        stderr: String::from_utf8_lossy(&stderr).to_string(),
    })
}

#[cfg(unix)]
fn is_executable(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(path: &std::path::Path) -> bool {
    path.is_file()
}

/// Whether an already-resolved path is an executable file (the `runtime` adapter resolves CLI
/// names against its test-provided `PATH`).
pub(crate) fn which_candidate(path: &std::path::Path) -> bool {
    is_executable(path)
}

/// Python `shutil.which` for the host CLI a write-back step needs.
pub(crate) fn which(tool: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|directory| directory.join(tool))
        .find(|candidate| is_executable(candidate))
}

/// Python `is_latest_marker`: the marker prefix identifies the gate/role slot, and only the last
/// body carrying that prefix decides whether the comment already exists.
pub(crate) fn is_latest_marker(bodies: &[String], marker: &str) -> bool {
    let prefix = marker
        .rsplit_once(" run=")
        .map(|(prefix, _)| prefix)
        .unwrap_or(marker);
    let matching: Vec<&String> = bodies.iter().filter(|body| body.contains(prefix)).collect();
    matching.last().is_some_and(|body| body.contains(marker))
}

/// Python `str(value)` for JSON scalar values (Gitea `id`, label names).
pub(crate) fn json_value_to_str(value: Option<&Value>) -> String {
    match value {
        None => pyjson::py_str(&Value::Null),
        Some(value) => pyjson::py_str(value),
    }
}

/// Decode host stdout as JSON, substituting `empty_default` for empty output. The error string is
/// Python `json.JSONDecodeError`'s wording; callers add their own context prefix.
pub(crate) fn parse_json(raw: &str, empty_default: &str) -> Result<Value, String> {
    let text = if raw.is_empty() {
        empty_default.to_string()
    } else {
        raw.to_string()
    };
    serde_json::from_str(&text).map_err(|error| pyjson::python_json_error(&error, &text))
}

/// The HTTP status of a `tea api --include` answer, or `None` when the CLI printed no status line.
///
/// `tea` writes the status line and headers to **stderr** (the body stays on stdout) and may print a
/// `NOTE:` line before them ("no gitea login detected, ..."), so the status line is not the first
/// line. Scan every line, ignore anything that is not a header status line, and return the last one:
/// a redirect chain or a second block must not hide the final status. `stdout` is part of the shared
/// signature for symmetry with [`tea_status_error`] but plays no role in the parse.
pub(crate) fn tea_http_status(_stdout: &str, stderr: &str) -> Option<u16> {
    let line = stderr
        .lines()
        .map(str::trim)
        .rfind(|line| line.starts_with("HTTP/"))?;
    line.split_whitespace()
        .nth(1)
        .and_then(|token| token.parse::<u16>().ok())
        .filter(|status| (100..600).contains(status))
}

/// Render an HTTP failure from a `tea api --include` answer: `API <status>: <response body>`, falling
/// back to the CLI's last line when the body is empty. The body is truncated to the same 300
/// characters the merge adapter's `API <code> on <url>` message uses. No credential reaches this
/// text: `tea` prints neither the token nor the `Authorization` header.
pub(crate) fn tea_status_error(status: u16, stdout: &str, stderr: &str) -> String {
    let body = pyjson::python_strip(stdout);
    let detail = if body.is_empty() {
        last_output_line(stdout, stderr).unwrap_or_default()
    } else {
        body.chars().take(300).collect()
    };
    format!("API {status}: {detail}")
}

/// The last line of a nonzero host-command run, as `workflow_check.py::_run` reports it:
/// `(stderr or stdout).strip().splitlines()[-1]`.
pub(crate) fn last_output_line(stdout: &str, stderr: &str) -> Option<String> {
    let source = if stderr.is_empty() { stdout } else { stderr };
    let stripped = pyjson::python_strip(source);
    if stripped.is_empty() {
        return None;
    }
    stripped
        .split('\n')
        .map(|line| line.trim_end_matches('\r'))
        .next_back()
        .map(str::to_string)
}

/// Flatten the pages `gh api --paginate --slurp` returns (`[[...], [...]]`) the way the Python
/// tools do; a plain list is returned unchanged.
pub(crate) fn flatten_slurped(data: Value) -> Vec<Value> {
    match data {
        Value::Array(items) if matches!(items.first(), Some(Value::Array(_))) => items
            .into_iter()
            .flat_map(|page| match page {
                Value::Array(inner) => inner,
                other => vec![other],
            })
            .collect(),
        Value::Array(items) => items,
        _ => Vec::new(),
    }
}

/// Read every page of a host JSON list endpoint, as `pr_wait.py::get_pages` does: append
/// `param=<page_size>&page=<n>`, stop on an empty batch or when a page adds nothing new (a host that
/// ignores pagination repeats its items), and never read more than `max_pages` pages. `key` selects
/// the list inside a wrapper object (`check_runs`, `statuses`); `None` reads a plain array reply.
/// The fetcher's error type is left to the caller, so `wait::self_test` can inject a fake host.
pub(crate) fn read_json_pages<E, F>(
    path: &str,
    key: Option<&str>,
    param: &str,
    page_size: usize,
    max_pages: usize,
    fetch: F,
) -> Result<Vec<Value>, E>
where
    F: Fn(&str) -> Result<Value, E>,
{
    let mut items: Vec<Value> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for page in 1..=max_pages {
        let separator = if path.contains('?') { "&" } else { "?" };
        let payload = fetch(&format!("{path}{separator}{param}={page_size}&page={page}"))?;
        let batch: Vec<Value> = match key {
            None => match payload {
                Value::Array(items) => items,
                _ => break,
            },
            Some(key) => match payload.get(key) {
                Some(Value::Array(items)) => items.clone(),
                _ => break,
            },
        };
        if batch.is_empty() {
            break;
        }
        let mut fresh = Vec::new();
        for item in batch {
            let marker = if item.is_object() || item.is_array() {
                serde_json::to_string(&item).unwrap_or_default()
            } else {
                pyjson::py_str(&item)
            };
            if seen.insert(marker) {
                fresh.push(item);
            }
        }
        if fresh.is_empty() {
            break;
        }
        items.extend(fresh);
    }
    Ok(items)
}

/// Resolve a label name to its Gitea numeric id, paginating the repository label list exactly like
/// `agent_report.py` (50 per page). The error strings are that tool's wording.
pub(crate) fn gitea_label_id(repo: &str, label: &str) -> Result<String, String> {
    let mut page = 1;
    loop {
        let command = vec![
            "tea".to_string(),
            "api".to_string(),
            "--include".to_string(),
            format!("/repos/{repo}/labels?limit=50&page={page}"),
        ];
        let output = run_command(&command).map_err(|error| error.report_message())?;
        if let Some(status) = tea_http_status(&output.stdout, &output.stderr) {
            if status >= 400 {
                return Err(format!(
                    "cannot read labels: {}",
                    tea_status_error(status, &output.stdout, &output.stderr)
                ));
            }
        }
        if output.code != 0 {
            return Err(format!("cannot read labels: {}", output.stderr.trim()));
        }
        let data = parse_json(&output.stdout, "[]")
            .map_err(|message| format!("labels are not valid JSON: {message}"))?;
        if let Value::Array(items) = &data {
            for item in items {
                if item.get("name").and_then(Value::as_str) == Some(label) {
                    return Ok(json_value_to_str(item.get("id")));
                }
            }
            if items.len() < 50 {
                break;
            }
        } else {
            break;
        }
        page += 1;
    }
    Err(format!(
        "Gitea label not found: {}",
        pyjson::py_str_repr(label)
    ))
}

/// Run a host command with extra environment variables. Used for `tea logins add`, which must take
/// the token from `GITEA_SERVER_TOKEN` (never argv) and for the isolated tea config directory that
/// keeps the resolved admin token out of the owner's ambient tea configuration.
pub(crate) fn run_command_with_env(
    command: &[String],
    environment: &[(String, String)],
) -> Result<CommandOutput, RunError> {
    run_command_full(command, COMMAND_TIMEOUT, None, None, environment)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latest_marker_semantics_match_python() {
        let old_pass = "<!-- agent:reviewer phase=plan run=pass00000000 -->";
        let fail = "<!-- agent:reviewer phase=plan run=fail00000000 -->";
        let bodies = vec![old_pass.to_string(), fail.to_string()];
        assert!(!is_latest_marker(&bodies, old_pass));
        assert!(is_latest_marker(&bodies, fail));
        assert!(!is_latest_marker(&[], fail));
        // A prefix match alone is not enough: the latest body must carry the exact marker.
        let latest_other = vec![format!("{fail}\nnote")];
        assert!(is_latest_marker(&latest_other, fail));
        // Longer history: only the last matching body decides.
        let mut many = vec![fail.to_string()];
        for index in 0..58 {
            many.push(format!("note {index}"));
        }
        many.push(old_pass.to_string());
        assert!(is_latest_marker(&many, old_pass));
        assert!(!is_latest_marker(&many, fail));
    }

    #[cfg(unix)]
    #[test]
    fn run_command_captures_output_and_exit_code() {
        let output = run_command(&[
            "sh".to_string(),
            "-c".to_string(),
            "printf hi; printf err >&2; exit 3".to_string(),
        ])
        .expect("runs");
        assert_eq!(output.code, 3);
        assert_eq!(output.stdout, "hi");
        assert_eq!(output.stderr, "err");
        let missing = run_command(&["definitely-not-a-real-binary-xyz".to_string()])
            .expect_err("missing binary");
        assert_eq!(
            missing.report_message(),
            "command not found: definitely-not-a-real-binary-xyz"
        );
        assert_eq!(
            missing.python_message(),
            "cannot run definitely-not-a-real-binary-xyz: [Errno 2] No such file or directory: 'definitely-not-a-real-binary-xyz'"
        );
    }

    #[cfg(unix)]
    #[test]
    fn run_command_feeds_stdin_when_requested() {
        let output = run_command_with_stdin(
            &[
                "sh".to_string(),
                "-c".to_string(),
                "cat; printf done".to_string(),
            ],
            Some("payload"),
        )
        .expect("runs");
        assert_eq!(output.code, 0);
        assert_eq!(output.stdout, "payloaddone");
    }

    #[cfg(unix)]
    #[test]
    fn run_command_times_out() {
        let error = run_command_with_timeout(
            &["sh".to_string(), "-c".to_string(), "sleep 5".to_string()],
            Duration::from_millis(100),
        )
        .expect_err("must time out");
        assert_eq!(error.report_message(), "command timed out after 0s: sh");
    }

    #[test]
    fn json_value_to_str_matches_python_str() {
        assert_eq!(json_value_to_str(Some(&Value::from(123))), "123");
        assert_eq!(json_value_to_str(Some(&Value::from("x"))), "x");
        assert_eq!(json_value_to_str(Some(&Value::Null)), "None");
        assert_eq!(json_value_to_str(Some(&Value::from(true))), "True");
        assert_eq!(json_value_to_str(None), "None");
    }

    #[test]
    fn last_output_line_matches_python() {
        assert_eq!(
            last_output_line("out\n", "first\nlast\n"),
            Some("last".to_string())
        );
        // Python's `stderr or stdout`: an empty stderr falls back to stdout.
        assert_eq!(last_output_line("only\r\n", ""), Some("only".to_string()));
        assert_eq!(last_output_line("  \n", ""), None);
    }

    #[test]
    fn tea_http_status_skips_note_lines_and_takes_the_last_status() {
        // tea 0.14.1 prints the login note before the `--include` header block on stderr.
        let note = "NOTE: no gitea login detected, using the default login\n";
        let created =
            format!("{note}HTTP/1.1 201 Created\r\nContent-Type: application/json\r\n\r\n");
        assert_eq!(tea_http_status("", &created), Some(201));
        let not_found = format!("{note}HTTP/1.0 404 Not Found\r\n\r\n");
        assert_eq!(tea_http_status("", &not_found), Some(404));
        let forbidden = format!("{note}HTTP/2.0 403 Forbidden\r\n\r\n");
        assert_eq!(tea_http_status("", &forbidden), Some(403));
        // A redirect chain: the final status is the one that counts.
        assert_eq!(
            tea_http_status("", "HTTP/1.1 301 Moved Permanently\r\nHTTP/1.1 200 OK\r\n"),
            Some(200)
        );
        // No status line at all (network error, missing binary output, a plain stderr message).
        assert_eq!(
            tea_http_status("", "NOTE: no gitea login detected\nboom\n"),
            None
        );
        assert_eq!(tea_http_status("", ""), None);
        // `stdout` never decides the status; `tea` writes headers to stderr only.
        assert_eq!(
            tea_http_status("HTTP/1.1 500 Internal Server Error", ""),
            None
        );
    }

    #[test]
    fn tea_status_error_names_the_status_and_the_body() {
        let stderr = "NOTE: no gitea login detected\nHTTP/1.1 403 Forbidden\r\n\r\n";
        let stdout = "{\"message\":\"user does not have permission\"}\n";
        let message = tea_status_error(403, stdout, stderr);
        assert!(message.starts_with("API 403: "), "{message}");
        assert!(message.contains("does not have permission"), "{message}");
        // An empty body falls back to the CLI's last non-empty line, never the token.
        let message = tea_status_error(404, "", "NOTE: no login\nHTTP/1.1 404 Not Found\r\n");
        assert!(message.starts_with("API 404: "), "{message}");
        assert!(!message.contains("NOTE:"), "{message}");
    }

    #[test]
    fn flatten_slurped_matches_python() {
        let pages = serde_json::json!([[{"a": 1}], [{"b": 2}, {"c": 3}]]);
        assert_eq!(flatten_slurped(pages).len(), 3);
        let plain = serde_json::json!([{"a": 1}]);
        assert_eq!(flatten_slurped(plain).len(), 1);
        assert_eq!(flatten_slurped(serde_json::json!({"a": 1})).len(), 0);
    }
}
