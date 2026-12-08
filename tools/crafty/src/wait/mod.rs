//! `crafty wait` — read-only CI/review watcher for a pull request.
//!
//! This is the Phase D1 port of `crafty/templates/tools/pr_wait.py`; the Python tool remains the
//! semantic baseline until the Phase F switch. It prints one line per real state change and exits
//! when there is something to do: 0 the requested state was reached (`green` = every reported check
//! passed; `ready` = green, not draft, mergeable, approved on the current head), 1 attention needed
//! (failing check, conflict, changes requested), 4 still pending when `--timeout` expired (including
//! "no checks reported yet"), 2 configuration error. It never writes to the host, never merges and
//! never re-runs a job.
//!
//! The snapshot/verdict logic lives in `wait::snapshot`, the host reads in `wait::host`, and the
//! migrated 64-check self-test in `wait::self_test` (also run by `cargo test`).
//!
//! ## Known Phase D1 divergences (documented, not silent)
//!
//! The differential harness (`tests/parity_wait.rs`) runs the Python tool with its `get_json` patched
//! to the same fixture payloads a fake `gh`/`tea` serves the Rust port, and compares exit codes,
//! stdout, stderr and the normalized request log (endpoint, page size, page numbers). Remaining
//! differences:
//!
//! - Usage/help program name: argparse prints `pr_wait.py`; the port prints `crafty wait` with the
//!   same option table and error wording. The harness compares the `: error:` line after that
//!   substitution.
//! - argparse's `(choose from ...)` list spelling depends on the host Python version (<= 3.12
//!   quotes each name, 3.14+ does not); the port pins one spelling and the differential harness
//!   normalises the quoting on both sides, so the harness is independent of the Python release.
//! - Transport: Python uses `urllib` (30s timeout); the crate has no HTTP/TLS dependency, so the port
//!   reads through `gh api`/`tea api` with the shared subprocess plumbing. The endpoint paths, page
//!   sizes and `per_page`/`limit` parameter choice are the Python tool's verbatim contract and are
//!   compared in the harness. Host errors map a CLI `HTTP 401/403/404` to the Python tool's
//!   authentication/not-found messages; other transport errors use CLI wording (the Python
//!   `network error`/`API error <code>: <body>` phrasing is not reproduced byte for byte and those
//!   cases compare only the exit code, which is 1 for both).
//! - Git CLI timeout: Python's `run()` uses 20s, the port reuses the same 20s for helper calls; the
//!   API reads use a 30s timeout. A helper timeout is a documented edge (Python would traceback).
//! - `--self-test`: same PASS line and 64 assertions; the failure diagnostics use Rust `Debug`
//!   renderings instead of Python `repr`.
//! - Real GitHub/Gitea hosts are not contacted by Phase D1 tests: fake `gh`/`tea` executables replay
//!   committed snapshot fixtures and record every request, including a pending→green transition.
//! - `CRAFTY_WAIT_POLL` is a Rust-only test hook that replaces `max(60, --interval)` between polls so
//!   the harness can exercise a state transition without waiting a minute. Python has no such
//!   variable; production polling keeps the Python clamp.

mod args;
mod host;
mod self_test;
mod snapshot;

use std::io::Write;
use std::time::{Duration, Instant};

use crate::{EXIT_FAIL, EXIT_OK, EXIT_USAGE};

use args::{Args, Parsed};
use host::{HostKind, Info, WaitEnv, WaitError};
use snapshot::{compact_json, signature, verdict, Snapshot};

/// Captured output of one invocation, so CLI behaviour is unit-testable without spawning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub exit: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Minimum seconds between polls, as in the Python tool.
const MIN_INTERVAL: i64 = 60;

/// Run the subcommand, print its output as it is produced (the watcher streams state changes), and
/// return the process exit code.
pub fn command(arguments: &[String]) -> i32 {
    let env = WaitEnv::capture();
    let mut stdout = std::io::stdout();
    let mut stderr = std::io::stderr();
    run_command(arguments, &env, &mut stdout, &mut stderr)
}

/// Run the subcommand with the real environment and capture its output (tests/diagnostics).
pub fn execute(arguments: &[String]) -> Outcome {
    execute_with_env(arguments, &WaitEnv::capture())
}

fn execute_with_env(arguments: &[String], env: &WaitEnv) -> Outcome {
    let mut stdout: Vec<u8> = Vec::new();
    let mut stderr: Vec<u8> = Vec::new();
    let exit = run_command(arguments, env, &mut stdout, &mut stderr);
    Outcome {
        exit,
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    }
}

fn run_command(args: &[String], env: &WaitEnv, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    match args::parse_args(args) {
        Err(error) => {
            let _ = err.write_all(error.stderr().as_bytes());
            EXIT_USAGE
        }
        Ok(Parsed::Help(text)) => {
            let _ = out.write_all(text.as_bytes());
            EXIT_OK
        }
        Ok(Parsed::Run(parsed)) => run_main(&parsed, env, out, err),
    }
}

fn run_main(args: &Args, env: &WaitEnv, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    if args.self_test {
        return self_test_outcome(out);
    }
    // Python `if not args.pr: parser.error("--pr is required")` (0 is falsy too).
    if args.pr.is_none() || args.pr == Some(0) {
        let _ = err.write_all(args::MAIN_USAGE.as_bytes());
        let _ = err.write_all(b"crafty wait: error: --pr is required\n");
        return EXIT_USAGE;
    }
    let (owner, repo, remote) = host::remote_info(env);
    let (Some(owner), Some(repo), Some(remote)) = (owner, repo, remote) else {
        let _ = err.write_all(
            b"pr_wait: cannot read the origin remote; set PR_WAIT_REMOTE or run inside the repo\n",
        );
        return EXIT_USAGE;
    };
    let host_name = match args.host.as_deref() {
        Some(host) => host.to_string(),
        None => {
            if remote.contains("github.com") {
                "github".to_string()
            } else {
                "gitea".to_string()
            }
        }
    };
    let parsed = host::parse_url(&remote);
    let info = host::resolve_info(
        Some(&host_name),
        &owner,
        &repo,
        args.server.as_deref(),
        parsed.as_ref(),
    );
    let Some(info) = info else {
        let _ = err.write_all(b"pr_wait: cannot derive the Gitea server; pass --server\n");
        return EXIT_USAGE;
    };
    let required = host::load_required_checks(env);
    watch(env, &info, args, &required, out, err)
}

fn watch(
    env: &WaitEnv,
    info: &Info,
    args: &Args,
    required: &[String],
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let token = env.get("GITEA_TOKEN");
    if info.host == HostKind::Gitea && token.is_none_or(str::is_empty) {
        let _ = err.write_all(b"pr_wait: set GITEA_TOKEN (read-only is enough)\n");
        return EXIT_FAIL;
    }
    let number = args.pr.unwrap_or_default();
    let mut fetch = || host::fetch_snapshot(env, info, number);
    let options = WatchOptions {
        number,
        until: &args.until,
        timeout: args.timeout,
        as_json: args.json,
        required,
        poll_seconds: poll_seconds(env, args.interval),
    };
    watch_loop(&options, &mut fetch, out, err)
}

fn poll_seconds(env: &WaitEnv, interval: i64) -> u64 {
    if let Some(value) = env.get("CRAFTY_WAIT_POLL") {
        if let Ok(seconds) = value.parse::<u64>() {
            return seconds;
        }
    }
    u64::try_from(interval.max(MIN_INTERVAL)).unwrap_or(0)
}

/// One watcher configuration; grouped so the polling loop stays readable.
struct WatchOptions<'a> {
    number: i64,
    until: &'a str,
    timeout: i64,
    as_json: bool,
    required: &'a [String],
    poll_seconds: u64,
}

fn watch_loop<F>(
    options: &WatchOptions<'_>,
    fetch: &mut F,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32
where
    F: FnMut() -> Result<Snapshot, WaitError>,
{
    let deadline =
        Instant::now() + Duration::from_secs(u64::try_from(options.timeout.max(0)).unwrap_or(0));
    let mut last = String::new();
    loop {
        let snapshot = match fetch() {
            Ok(snapshot) => snapshot,
            Err(error) => {
                let _ = err.write_all(error.0.as_bytes());
                let _ = err.write_all(b"\n");
                return EXIT_FAIL;
            }
        };
        let (code, state_word, lines) = verdict(&snapshot, options.until, options.required);
        let current = signature(&snapshot, state_word);
        if current != last {
            last = current;
            if options.as_json {
                let text = json_line(&snapshot, state_word, code, &lines);
                let _ = out.write_all(text.as_bytes());
                let _ = out.write_all(b"\n");
            } else {
                for line in &lines {
                    let _ = out.write_all(line.as_bytes());
                    let _ = out.write_all(b"\n");
                }
            }
            let _ = out.flush();
        }
        if code == EXIT_OK || code == EXIT_FAIL {
            return code;
        }
        if Instant::now() >= deadline {
            if !options.as_json {
                let _ = out.write_all(
                    format!(
                        "pending PR #{} after {}s; run again or check the host UI for a stuck runner\n",
                        options.number, options.timeout
                    )
                    .as_bytes(),
                );
            }
            return 4;
        }
        std::thread::sleep(Duration::from_secs(options.poll_seconds));
    }
}

/// `json.dumps({"state": ..., "exit": ..., "head": ..., "checks": ..., "review": ..., "draft": ...,
/// "mergeable": ..., "lines": [...]}, ensure_ascii=False)`: Python insertion order and separators.
fn json_line(snapshot: &Snapshot, state_word: &str, code: i32, lines: &[String]) -> String {
    let mut out = format!(
        "{{\"state\": {}, \"exit\": {code}, \"head\": {}, \"checks\": {{",
        crate::pyjson::quote(state_word),
        crate::pyjson::quote(&snapshot.head)
    );
    for (index, (name, state)) in snapshot.checks.iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        out.push_str(&crate::pyjson::quote(name));
        out.push_str(": ");
        out.push_str(&crate::pyjson::quote(state));
    }
    out.push_str("}, \"review\": ");
    out.push_str(&crate::pyjson::quote(snapshot.review));
    out.push_str(", \"draft\": ");
    out.push_str(if snapshot.draft { "true" } else { "false" });
    out.push_str(", \"mergeable\": ");
    out.push_str(&compact_json(&snapshot.mergeable));
    out.push_str(", \"lines\": [");
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        out.push_str(&crate::pyjson::quote(line));
    }
    out.push_str("]}");
    out
}

fn self_test_outcome(out: &mut dyn Write) -> i32 {
    let (checks, failures) = self_test::self_test_cases();
    if failures.is_empty() {
        let _ = out
            .write_all(format!("pr_wait self-test: PASS ({checks} verdict checks)\n").as_bytes());
        EXIT_OK
    } else {
        let _ = out.write_all(b"pr_wait self-test: FAIL\n");
        for failure in failures {
            let _ = out.write_all(format!("  - {failure}\n").as_bytes());
        }
        EXIT_FAIL
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> std::path::PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let counter = COUNTER.fetch_add(1, Ordering::SeqCst);
        let directory = std::env::temp_dir().join(format!(
            "crafty-wait-{label}-{}-{counter}",
            std::process::id()
        ));
        std::fs::create_dir_all(&directory).expect("create test directory");
        directory
    }

    fn args(arguments: &[&str]) -> Vec<String> {
        arguments
            .iter()
            .map(|argument| (*argument).to_string())
            .collect()
    }

    fn env_with(cwd: &std::path::Path, vars: &[(&str, &str)]) -> WaitEnv {
        WaitEnv {
            vars: vars
                .iter()
                .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
                .collect(),
            cwd: cwd.to_path_buf(),
        }
    }

    #[test]
    fn self_test_prints_the_python_pass_line() {
        let directory = temp_dir("self-test");
        let env = env_with(&directory, &[]);
        let outcome = execute_with_env(&args(&["--self-test"]), &env);
        assert_eq!(outcome.exit, EXIT_OK);
        assert_eq!(
            outcome.stdout,
            "pr_wait self-test: PASS (64 verdict checks)\n"
        );
    }

    #[test]
    fn missing_pr_is_a_usage_error() {
        let directory = temp_dir("missing-pr");
        let env = env_with(&directory, &[("PR_WAIT_REMOTE", "git@host:owner/repo.git")]);
        let outcome = execute_with_env(&args(&[]), &env);
        assert_eq!(outcome.exit, EXIT_USAGE);
        assert!(outcome.stderr.starts_with("usage: crafty wait"));
        assert!(outcome
            .stderr
            .ends_with("crafty wait: error: --pr is required\n"));
    }

    #[test]
    fn remote_and_server_errors_exit_two() {
        let directory = temp_dir("remote");
        let env = env_with(&directory, &[]);
        let outcome = execute_with_env(&args(&["--pr", "7"]), &env);
        assert_eq!(outcome.exit, EXIT_USAGE);
        assert_eq!(
            outcome.stderr,
            "pr_wait: cannot read the origin remote; set PR_WAIT_REMOTE or run inside the repo\n"
        );
        let env = env_with(&directory, &[("PR_WAIT_REMOTE", "https://host/repo.git")]);
        let outcome = execute_with_env(&args(&["--pr", "7"]), &env);
        assert_eq!(outcome.exit, EXIT_USAGE);
        assert_eq!(
            outcome.stderr,
            "pr_wait: cannot derive the Gitea server; pass --server\n"
        );
    }

    #[test]
    fn missing_gitea_token_is_a_system_exit_message() {
        let directory = temp_dir("token");
        let env = env_with(
            &directory,
            &[("PR_WAIT_REMOTE", "git@gitea.example.com:owner/repo.git")],
        );
        let outcome = execute_with_env(&args(&["--pr", "7"]), &env);
        assert_eq!(outcome.exit, EXIT_FAIL);
        assert_eq!(
            outcome.stderr,
            "pr_wait: set GITEA_TOKEN (read-only is enough)\n"
        );
    }

    #[test]
    fn watch_loop_streams_state_changes_and_reports_transitions() {
        let snapshots = [
            snapshot::github_snapshot_from(
                &serde_json::json!({"head": {"sha": "a".repeat(40)}, "draft": false, "mergeable": true, "number": 7}),
                &[],
                &[serde_json::json!({"context": "ci", "state": "pending"})],
                &[],
            )
            .expect("pending snapshot"),
            snapshot::github_snapshot_from(
                &serde_json::json!({"head": {"sha": "a".repeat(40)}, "draft": false, "mergeable": true, "number": 7}),
                &[],
                &[serde_json::json!({"context": "ci", "state": "success"})],
                &[],
            )
            .expect("green snapshot"),
        ];
        let mut index = 0;
        let mut fetch = || {
            let snapshot = snapshots[index.min(snapshots.len() - 1)].clone();
            index += 1;
            Ok::<Snapshot, WaitError>(snapshot)
        };
        let mut out: Vec<u8> = Vec::new();
        let mut err: Vec<u8> = Vec::new();
        let options = WatchOptions {
            number: 7,
            until: "green",
            timeout: 60,
            as_json: false,
            required: &[],
            poll_seconds: 0,
        };
        let code = watch_loop(&options, &mut fetch, &mut out, &mut err);
        assert_eq!(code, EXIT_OK);
        let text = String::from_utf8_lossy(&out);
        assert!(
            text.contains("waiting aaaaaaaaaa: pending checks: ci"),
            "{text}"
        );
        assert!(
            text.contains("green   aaaaaaaaaa: every reported check passed (1 check(s))"),
            "{text}"
        );
        assert_eq!(err.len(), 0);
    }

    #[test]
    fn watch_loop_times_out_with_the_pending_note() {
        let snapshot = snapshot::github_snapshot_from(
            &serde_json::json!({"head": {"sha": "a".repeat(40)}, "draft": false, "mergeable": true, "number": 7}),
            &[],
            &[serde_json::json!({"context": "ci", "state": "pending"})],
            &[],
        )
        .expect("pending snapshot");
        let mut fetch = || Ok::<Snapshot, WaitError>(snapshot.clone());
        let mut out: Vec<u8> = Vec::new();
        let mut err: Vec<u8> = Vec::new();
        let options = WatchOptions {
            number: 7,
            until: "green",
            timeout: 0,
            as_json: false,
            required: &[],
            poll_seconds: 0,
        };
        let code = watch_loop(&options, &mut fetch, &mut out, &mut err);
        assert_eq!(code, 4);
        assert_eq!(
            String::from_utf8_lossy(&out),
            "waiting aaaaaaaaaa: pending checks: ci\npending PR #7 after 0s; run again or check the host UI for a stuck runner\n"
        );
    }

    #[test]
    fn json_output_matches_python_separators() {
        let snapshot = snapshot::github_snapshot_from(
            &serde_json::json!({"head": {"sha": "a".repeat(40)}, "draft": false, "mergeable": true, "number": 1}),
            &[],
            &[serde_json::json!({"context": "ci", "state": "success"})],
            &[],
        )
        .expect("snapshot");
        let (code, word, lines) = verdict(&snapshot, "green", &[]);
        assert_eq!(
            json_line(&snapshot, word, code, &lines),
            "{\"state\": \"green\", \"exit\": 0, \"head\": \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\", \"checks\": {\"ci\": \"success\"}, \"review\": \"pending\", \"draft\": false, \"mergeable\": true, \"lines\": [\"green   aaaaaaaaaa: every reported check passed (1 check(s))\"]}"
        );
    }
}
