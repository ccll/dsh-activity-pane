//! `crafty merge` — risk-tiered merge decision and (optionally) the merge commit itself.
//!
//! This is the Phase D2 port of `crafty/templates/tools/auto_merge.py` (issue #87); the Python tool
//! remains the semantic baseline until the Phase F switch. The command keeps the Python command's
//! observable behaviour: the same eligibility/risk rules, the same reason ordering and wording, the
//! same `--json` document, the same exit codes (0 eligible/merged/enqueued, 1 not eligible or a
//! `SystemExit`-style configuration/API error, 2 the explicit guards and usage errors) and the same
//! host calls with the same paths and payloads.
//!
//! When `.crafty.json workflow.enabled=true`, the command additionally refuses to merge unless the
//! PR is in `stage:merge-pending`, the latest trusted code-review/verification/integration markers
//! are bound to the current head, the linked issue has no hold/blocked/needs-owner/paused label,
//! and a high-risk path has an owner `crafty:approval` marker. It never writes PR state, never
//! pushes, and refuses anything it cannot evaluate. `--merge` always uses a merge commit
//! (`merge_method: merge` on GitHub, `Do: merge` on Gitea) — never squash or rebase.
//!
//! ## Known Phase D2 divergences (documented, not silent)
//!
//! The differential harness (`tests/parity_merge.rs`) runs the Python tool and this port against
//! the same fake `gh`/`tea` hosts (Python through an `api` monkeypatch, the port through the CLI)
//! and requires byte-identical stdout/stderr/exit codes and identical host call/payload logs. The
//! remaining differences are deliberate or unreachable offline:
//!
//! - Host access: Python calls `https://api.github.com`/the Gitea API with `urllib` and an
//!   `Authorization` header; the port shells out to `gh api`/`tea api` (no HTTP/TLS in the crate)
//!   and authentication is the CLI's own configuration. The Python token-presence guard
//!   (`GITHUB_TOKEN`/`GH_TOKEN`/`GITEA_TOKEN`) is kept for parity, but the token itself is not
//!   forwarded. The port asks for response headers (`--include`) so the HTTP status is still read:
//!   Gitea's 200 (merged) vs 201 (queued) answer and Python's `API <code> on <url>: <body>` error
//!   wording are preserved. Real hosts are not contacted by the Phase D2 tests. With neither
//!   `--server` nor `GITEA_SERVER`, the Python `urllib` path raises a `ValueError` traceback for
//!   its relative URL while the CLI port still asks `tea` (whose own config carries the server).
//! - Timeouts: Python uses 20 s for `git config`, 30 s for API requests and lets
//!   `subprocess.TimeoutExpired` escape as a traceback; the port uses the shared 60 s host-CLI
//!   timeout and reports `network error: command timed out after 60s: <tool>` (exit 1). The
//!   timeout text has no Python equivalent to compare against.
//! - Usage/help program name: argparse prints `auto_merge.py`; the port prints `crafty merge` with
//!   the same option table and `: error:` wording (the harness normalizes the program name).
//! - argparse's `(choose from ...)` list spelling depends on the host Python version (<= 3.12
//!   quotes each name, 3.14+ does not); the port pins one spelling and the differential harness
//!   normalises the quoting on both sides, so the harness is independent of the Python release.
//!   Argparse's short-option attachment edge forms (`-help`, `-h=x`) are not reproduced; the
//!   documented long options and `--flag=value` are.
//! - `--self-test`: byte-identical PASS line (66 checks) and exit code; the failure path is a clean
//!   FAIL list instead of Python's list (same shape) and the assertions also live in Rust tests.
//! - Malformed host payloads Python would only reach through tracebacks (missing `head.sha`, a
//!   page body that is not a list, non-object `risk`/`auto_merge`/`workflow` config values,
//!   non-iterable `high_paths`/`require_checks`/`owners`, an id that is not an ASCII-decimal
//!   integer (Python's `int()` also accepts Unicode decimal digits), integers wider than `i64`)
//!   are normalized by the port and reported as a clean host/config error where
//!   evidence is missing. Real `.crafty.json` and host payloads are strings, lists, objects and
//!   integer ids.
//! - A host body that is not JSON after a successful status is Python's `JSONDecodeError`
//!   traceback; the port reports `host returned non-JSON for <url>: <python wording>` (exit 1).
//! - `--help` output is hand-rendered: same sections/options, different argparse wrapping because
//!   the program name is shorter.
//! - Python's docstring advertises exit 2 for configuration/API errors, but `load_config` and `api`
//!   raise `SystemExit(message)`, which exits 1; the port mirrors the observable code (1) and uses
//!   2 only where `main()` explicitly returns it (missing origin remote, wrong host for
//!   `--enqueue`, missing token, argparse/usage errors).
//!
//! Parity inherited from the baseline: `risk.auto_merge.allow_risk` is parsed by the Python
//! `policy()` but never consulted by `classify()`; the port does not carry it. `--check` is
//! accepted and decides only (the default), and `--precheck` only drops the state-label
//! requirement — every `--merge`/`--enqueue` re-checks the label.

mod args;
mod config;
mod host;
mod rules;
mod selftest;

use std::path::PathBuf;

use crate::pyjson::{python_strip, quote};
use crate::{EXIT_FAIL, EXIT_OK, EXIT_USAGE};

use args::{Args, Parsed};
use config::{policy, python_abspath};

/// A credential/config or host/API error (the Python tool's `SystemExit` strings): exit code 1.
#[derive(Debug)]
pub(crate) struct MergeError(pub String);

impl From<config::ConfigError> for MergeError {
    fn from(error: config::ConfigError) -> Self {
        MergeError(error.0)
    }
}

/// Captured output of one invocation, so CLI behaviour is unit-testable without spawning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub exit: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Run the subcommand, print its output, and return the process exit code.
pub fn command(arguments: &[String]) -> i32 {
    let outcome = execute(arguments);
    print!("{}", outcome.stdout);
    eprint!("{}", outcome.stderr);
    outcome.exit
}

/// Run the subcommand with the real environment (no stdin input is needed).
pub fn execute(arguments: &[String]) -> Outcome {
    match args::parse_args(arguments) {
        Ok(Parsed::Help(text)) => Outcome {
            exit: EXIT_OK,
            stdout: text,
            stderr: String::new(),
        },
        Ok(Parsed::Run(parsed)) => match dispatch(&parsed) {
            Ok(outcome) => outcome,
            Err(error) => Outcome {
                exit: EXIT_FAIL,
                stdout: String::new(),
                stderr: format!("auto_merge: {}\n", error.0),
            },
        },
        Err(error) => Outcome {
            exit: EXIT_USAGE,
            stdout: String::new(),
            stderr: format!(
                "{}crafty merge: error: {}\n",
                args::MAIN_USAGE,
                error.message
            ),
        },
    }
}

/// One `parser.error(...)` from the Python `main()`: usage block plus `crafty merge: error: ...`.
fn usage_error(message: &str) -> Outcome {
    Outcome {
        exit: EXIT_USAGE,
        stdout: String::new(),
        stderr: format!("{}crafty merge: error: {message}\n", args::MAIN_USAGE),
    }
}

/// The explicit `return 2` guards of the Python `main()`: `auto_merge: <message>` on stderr.
fn guard_error(message: &str) -> Outcome {
    Outcome {
        exit: EXIT_USAGE,
        stdout: String::new(),
        stderr: format!("auto_merge: {message}\n"),
    }
}

fn dispatch(parsed: &Args) -> Result<Outcome, MergeError> {
    if parsed.self_test {
        return Ok(selftest::self_test_outcome());
    }
    // The manual post-parse checks run before anything else in the Python `main()`.
    if parsed.merge && parsed.enqueue {
        return Ok(usage_error("--merge and --enqueue are mutually exclusive"));
    }
    if parsed.check && (parsed.merge || parsed.enqueue) {
        return Ok(usage_error("--check decides only; drop it to act"));
    }
    if parsed.precheck && (parsed.merge || parsed.enqueue) {
        return Ok(usage_error(
            "--precheck decides only; a merge would re-check the missing label",
        ));
    }
    if parsed.pr.is_none_or(|pr| pr == 0) {
        return Ok(usage_error("--pr is required"));
    }
    let root = PathBuf::from(python_abspath(&parsed.root));
    let config = config::load_config(&root)?;
    let pol = policy(&config);

    let (owner, repo) = remote();
    let (Some(owner), Some(repo)) = (owner, repo) else {
        return Ok(guard_error("cannot read the origin remote"));
    };
    let configured_url = git_config_url();
    let default_host = if configured_url.contains("github") {
        "github"
    } else {
        "gitea"
    };
    let host_name = parsed.host.as_deref().unwrap_or(default_host);
    let kind = host::HostKind::parse(host_name).expect("the parser only accepts github/gitea");
    if parsed.enqueue && kind != host::HostKind::Gitea {
        return Ok(guard_error(
            "--enqueue is Gitea-only; a GitHub merge queue takes the PR from its ruleset \
             (use `gh pr merge --auto` or the queue UI)",
        ));
    }
    let token = token_for(kind);
    if token.is_none() {
        let variable = match kind {
            host::HostKind::Github => "GITHUB_TOKEN",
            host::HostKind::Gitea => "GITEA_TOKEN",
        };
        return Ok(guard_error(&format!("set {variable}")));
    }
    let server = match &parsed.server {
        Some(server) if !server.is_empty() => server.clone(),
        _ => std::env::var("GITEA_SERVER").unwrap_or_default(),
    };
    let host = host::Host::new(kind, &owner, &repo, &server);
    let number = parsed.pr.expect("checked above");
    let snapshot = host.snapshot(number)?;
    let (mut eligible, mut reasons, risk, gate_change) =
        rules::classify(&snapshot, &pol, parsed.precheck);
    let mut merged = false;
    let mut enqueued = false;
    if eligible && parsed.enqueue {
        enqueued = rules::enqueue(&snapshot)?;
        if !enqueued {
            eligible = false;
            reasons.push("the merge queue API refused the enqueue".to_string());
        }
    } else if eligible && parsed.merge {
        let outcome = rules::merge(&snapshot)?;
        merged = outcome.merged;
        enqueued = outcome.queued;
        if !merged && !enqueued {
            eligible = false;
            reasons.push("the merge API refused the merge".to_string());
        }
    }
    let decision = Decision {
        eligible,
        risk,
        gate_change,
        reasons,
        head: snapshot.head.clone(),
        pr: number,
        merged,
        enqueued,
    };
    let stdout = if parsed.json {
        decision.render_json()
    } else {
        decision.render_text(host_name, parsed)
    };
    Ok(Outcome {
        exit: if decision.eligible {
            EXIT_OK
        } else {
            EXIT_FAIL
        },
        stdout,
        stderr: String::new(),
    })
}

fn token_for(kind: host::HostKind) -> Option<String> {
    let variable = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
    match kind {
        host::HostKind::Github => variable("GITHUB_TOKEN").or_else(|| variable("GH_TOKEN")),
        host::HostKind::Gitea => variable("GITEA_TOKEN"),
    }
}

/// Python `run(["git", "config", "--get", "remote.origin.url"])`: stdout stripped on exit 0, else "".
fn git_config_url() -> String {
    let command = vec![
        "git".to_string(),
        "config".to_string(),
        "--get".to_string(),
        "remote.origin.url".to_string(),
    ];
    match crate::host::run_command(&command) {
        Ok(output) if output.code == 0 => python_strip(&output.stdout).to_string(),
        _ => String::new(),
    }
}

/// Python `remote()`: `AUTO_MERGE_REMOTE` or the origin URL, parsed to `(owner, repo)`.
fn remote() -> (Option<String>, Option<String>) {
    let url = match std::env::var("AUTO_MERGE_REMOTE") {
        Ok(value) if !value.is_empty() => value,
        _ => git_config_url(),
    };
    parse_remote(&url)
}

/// Python `re.search(r"(?:[:/])([^/:]+)/([^/]+?)(?:\.git)?$", url)`.
fn parse_remote(url: &str) -> (Option<String>, Option<String>) {
    let trimmed = url.strip_suffix(".git").unwrap_or(url);
    let Some(slash) = trimmed.rfind('/') else {
        return (None, None);
    };
    let (left, repo) = trimmed.split_at(slash);
    let repo = &repo[1..];
    if repo.is_empty() {
        return (None, None);
    }
    let owner = left
        .rsplit_once([':', '/'])
        .map(|(_, owner)| owner)
        .unwrap_or("");
    if owner.is_empty() {
        return (None, None);
    }
    (Some(owner.to_string()), Some(repo.to_string()))
}

/// The decision document printed by `--json` (Python's insertion order and `indent=2`).
struct Decision {
    eligible: bool,
    risk: &'static str,
    gate_change: bool,
    reasons: Vec<String>,
    head: String,
    pr: i64,
    merged: bool,
    enqueued: bool,
}

fn python_bool(value: bool) -> &'static str {
    if value {
        "True"
    } else {
        "False"
    }
}

fn json_bool(value: bool) -> &'static str {
    if value {
        "true"
    } else {
        "false"
    }
}

impl Decision {
    fn render_text(&self, host_name: &str, parsed: &Args) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "PR #{} ({}): risk={}, gate_change={}, eligible={}\n",
            self.pr,
            host_name,
            self.risk,
            python_bool(self.gate_change),
            python_bool(self.eligible)
        ));
        for reason in &self.reasons {
            out.push_str(&format!("  - {reason}\n"));
        }
        if self.merged {
            out.push_str("  merged (merge commit)\n");
        } else if self.enqueued {
            out.push_str(
                "  accepted into the merge queue; the queue runs the required checks and merges\n",
            );
        } else if self.eligible && !parsed.merge && !parsed.enqueue {
            out.push_str("  eligible; run with --merge to land it\n");
        }
        out
    }

    /// Python `json.dumps(decision, ensure_ascii=False, indent=2)` for this fixed document shape.
    fn render_json(&self) -> String {
        let mut out = String::new();
        out.push_str("{\n");
        out.push_str(&format!("  \"eligible\": {},\n", json_bool(self.eligible)));
        out.push_str(&format!("  \"risk\": {},\n", quote(self.risk)));
        out.push_str(&format!(
            "  \"gate_change\": {},\n",
            json_bool(self.gate_change)
        ));
        if self.reasons.is_empty() {
            out.push_str("  \"reasons\": [],\n");
        } else {
            out.push_str("  \"reasons\": [\n");
            for (index, reason) in self.reasons.iter().enumerate() {
                let comma = if index + 1 == self.reasons.len() {
                    ""
                } else {
                    ","
                };
                out.push_str(&format!("    {}{comma}\n", quote(reason)));
            }
            out.push_str("  ],\n");
        }
        out.push_str(&format!("  \"head\": {},\n", quote(&self.head)));
        out.push_str(&format!("  \"pr\": {},\n", self.pr));
        out.push_str(&format!("  \"merged\": {},\n", json_bool(self.merged)));
        out.push_str(&format!("  \"enqueued\": {}\n", json_bool(self.enqueued)));
        out.push_str("}\n");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_remote_matches_python_regex() {
        assert_eq!(
            parse_remote("git@github.com:owner/repo.git"),
            (Some("owner".to_string()), Some("repo".to_string()))
        );
        assert_eq!(
            parse_remote("https://gitea.example.com/owner/repo.git"),
            (Some("owner".to_string()), Some("repo".to_string()))
        );
        assert_eq!(
            parse_remote("ssh://git@host:2222/owner/repo"),
            (Some("owner".to_string()), Some("repo".to_string()))
        );
        assert_eq!(parse_remote(""), (None, None));
        assert_eq!(parse_remote("repo-only"), (None, None));
        assert_eq!(parse_remote("owner/"), (None, None));
    }

    #[test]
    fn json_document_matches_python_indent_two() {
        let decision = Decision {
            eligible: true,
            risk: "low",
            gate_change: false,
            reasons: Vec::new(),
            head: "abc".to_string(),
            pr: 7,
            merged: false,
            enqueued: false,
        };
        assert_eq!(
            decision.render_json(),
            "{\n  \"eligible\": true,\n  \"risk\": \"low\",\n  \"gate_change\": false,\n  \
             \"reasons\": [],\n  \"head\": \"abc\",\n  \"pr\": 7,\n  \"merged\": false,\n  \
             \"enqueued\": false\n}\n"
        );
        let decision = Decision {
            eligible: false,
            reasons: vec!["reason one".to_string(), "reason `two`".to_string()],
            ..decision
        };
        assert_eq!(
            decision.render_json(),
            "{\n  \"eligible\": false,\n  \"risk\": \"low\",\n  \"gate_change\": false,\n  \
             \"reasons\": [\n    \"reason one\",\n    \"reason `two`\"\n  ],\n  \"head\": \"abc\",\n  \
             \"pr\": 7,\n  \"merged\": false,\n  \"enqueued\": false\n}\n"
        );
    }
}
