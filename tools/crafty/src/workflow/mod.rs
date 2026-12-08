//! `crafty workflow` — deterministic stage/gate checker.
//!
//! This is the Phase C2 port of `crafty/templates/tools/workflow_check.py`; the Python tool remains
//! the semantic baseline until the Phase F switch. `repo|issue|pr|release` keep the Python
//! command's observable behaviour: the same configuration/gate rules, the same rejection/warning
//! wording, and the same exit codes (0 clean, 1 protocol violation/advance refused, 2
//! configuration or host error). Only `pr --online --advance --apply` writes: it posts the
//! `integration` marker and moves the PR to `stage:merge-pending`; every other path is read-only.
//!
//! ## Known Phase C2 divergences (documented, not silent)
//!
//! The differential harness (`tests/parity_workflow.rs`) runs the Python tool and this port against
//! the same fake `gh`/`tea` hosts and requires byte-identical stdout/stderr/exit codes and identical
//! host call logs. The remaining differences are deliberate edge choices or Python traceback paths:
//!
//! - Usage/help program name: argparse prints `workflow_check.py`; the port prints
//!   `crafty workflow` (and `crafty workflow <sub>`), with the same option table, wrapping and
//!   error wording. The harness compares the `: error:` line after that substitution.
//! - `--self-test`: same PASS line and exit code; the failure path is a clean error instead of a
//!   Python traceback. The assertions themselves live in Rust tests too, so `cargo test` covers
//!   them without Python.
//! - The 60-second host command timeout: Python lets `subprocess.TimeoutExpired` escape as a
//!   traceback (exit 1); the port reports `command timed out after 60s` as a host error
//!   (exit 2). No real host call in the harness takes that long.
//! - JSON values Python would only reach through `TypeError`/`ValueError` tracebacks (non-iterable
//!   `workflow.owners`, non-iterable `required_checks`, comment ids that are not integers, integers
//!   wider than `i64`, Unicode decimal digits) are normalized by the port instead of crashing; real
//!   `.crafty.json`/host payloads are strings, lists and integer ids.
//! - Real GitHub/Gitea hosts are not contacted by Phase C2 tests: `--online` runs against fake
//!   `gh`/`tea` executables that replay fixed snapshots. The command lines themselves are the
//!   Python tool's verbatim contract and are compared in the harness's call logs.
//! - `--help` output is hand-rendered: same sections/options, but the Python argparse wrap points
//!   differ because the program name is shorter.
//!
//! Parity inherited from the baseline: `repo` mode checks the presence of `agent.yml` and does not
//! check `gate.yml`, and it validates `workflow.owners`/`required_checks`/legacy `actors`/
//! `role_secrets` but not a `roles` field — the Python checker defines the file/config contract and
//! the port reproduces it exactly rather than adding checks the baseline would not run.

mod args;
mod config;
mod host;
pub(crate) mod rules;

use std::path::Path;

use serde_json::Value;

use crate::pyjson::{pretty_string_array, quote};
use crate::{EXIT_FAIL, EXIT_OK, EXIT_USAGE};

use args::{Args, Command, Parsed};
use config::Config;
use host::Host;

/// A configuration or host/API error (the Python tool's `CheckError`): exit 2.
#[derive(Debug)]
pub struct WorkflowError(pub String);

impl std::fmt::Display for WorkflowError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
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
                exit: EXIT_USAGE,
                stdout: String::new(),
                stderr: format!("workflow_check: {}\n", error.0),
            },
        },
        Err(error) => Outcome {
            exit: EXIT_USAGE,
            stdout: String::new(),
            stderr: format!(
                "{}{}: error: {}\n",
                error.usage, error.program, error.message
            ),
        },
    }
}

fn dispatch(args: &Args) -> Result<Outcome, WorkflowError> {
    if args.self_test {
        return Ok(self_test_outcome());
    }
    let command = args
        .command
        .expect("the parser requires a command unless --self-test is given");
    let root = std::path::PathBuf::from(&args.root);
    let config = config::load_config(&root)?;
    if command == Command::Repo {
        return Ok(repo_outcome(&root, &config, args.json));
    }
    if !config::enabled(&config) {
        return Ok(Outcome {
            exit: EXIT_OK,
            stdout: String::new(),
            stderr: "workflow_check: workflow.enabled=false; no 2.0 enforcement\n".to_string(),
        });
    }
    let cfg = config::workflow_cfg(&config)?;
    let host_kind = config::hosting_kind(&config);
    let Some(kind) = host::HostKind::parse(&host_kind) else {
        return Err(config::invalid_hosting_kind(&host_kind));
    };
    let repo = args.repo.as_deref().unwrap_or_default();
    let host = Host::new(kind, repo)?;
    let number = args.number.unwrap_or_default();
    match command {
        Command::Issue => {
            let errors = command_issue(&host, number, &cfg)?;
            Ok(report_outcome(&errors, &[], args.json))
        }
        Command::Pr => {
            if args.advance {
                command_advance(&host, number, &cfg, args.online, args.apply, args.json)
            } else {
                let errors = command_pr(&host, number, &cfg, args.online)?;
                Ok(report_outcome(&errors, &[], args.json))
            }
        }
        Command::Release => {
            let errors = command_release(&host, number, &cfg)?;
            Ok(report_outcome(&errors, &[], args.json))
        }
        Command::Repo => unreachable!("repo is dispatched before host setup"),
    }
}

fn repo_outcome(root: &Path, config: &Value, json: bool) -> Outcome {
    if !config::enabled(config) {
        // Python prints the note, then falls through to `print_report([], [], args.json)`.
        let report = report_outcome(&[], &[], json);
        return Outcome {
            exit: report.exit,
            stdout: report.stdout,
            stderr: format!(
                "workflow_check: workflow.enabled=false; nothing to check\n{}",
                report.stderr
            ),
        };
    }
    let errors = config::command_repo(root, config);
    report_outcome(&errors, &[], json)
}

fn command_issue(host: &Host, number: i64, cfg: &Config) -> Result<Vec<String>, WorkflowError> {
    let issue = host.issue(number)?;
    let comments = host.comments(number)?;
    Ok(rules::issue_errors(&issue, &comments, cfg))
}

fn command_pr(
    host: &Host,
    number: i64,
    cfg: &Config,
    online: bool,
) -> Result<Vec<String>, WorkflowError> {
    let mut pull = host.pull(number)?;
    let comments = host.comments(number)?;
    let issue = host.linked_issue(&pull.body)?;
    pull.checks = if online {
        Some(host.checks(&pull.head)?)
    } else {
        None
    };
    Ok(rules::pr_errors(
        &pull,
        &comments,
        cfg,
        issue.as_ref(),
        online,
    ))
}

fn command_release(host: &Host, number: i64, cfg: &Config) -> Result<Vec<String>, WorkflowError> {
    let object = host.issue(number)?;
    let comments = host.comments(number)?;
    Ok(rules::release_errors(&object, &comments, cfg))
}

fn command_advance(
    host: &Host,
    number: i64,
    cfg: &Config,
    online: bool,
    apply: bool,
    json: bool,
) -> Result<Outcome, WorkflowError> {
    if !online {
        return Err(WorkflowError("--advance requires --online".to_string()));
    }
    let mut pull = host.pull(number)?;
    pull.checks = Some(host.checks(&pull.head)?);
    let comments = host.comments(number)?;
    let issue = host.linked_issue(&pull.body)?;
    let (errors, remove) = rules::advance_plan(&pull, &comments, cfg, issue.as_ref());
    if !errors.is_empty() {
        return Ok(report_outcome(&errors, &[], json));
    }
    let head = pull.head.clone();
    let mut outcome = Outcome {
        exit: EXIT_OK,
        stdout: String::new(),
        stderr: String::new(),
    };
    if apply {
        host.comment(number, &rules::integration_comment(&head))?;
        host.add_labels(number, &["stage:merge-pending".to_string()])?;
        for label in &remove {
            host.remove_label(number, label)?;
        }
        outcome.stderr.push_str(&format!(
            "advanced {}#{} to stage:merge-pending\n",
            host.repo, number
        ));
    } else {
        outcome.stdout.push_str(&advance_json(
            &head,
            &remove,
            &rules::integration_comment(&head),
        ));
        outcome.stdout.push('\n');
    }
    let report = report_outcome(&[], &[], json);
    outcome.stdout.push_str(&report.stdout);
    outcome.stderr.push_str(&report.stderr);
    outcome.exit = report.exit;
    Ok(outcome)
}

/// `json.dumps({"apply": False, "head": ..., "add": [...], "remove": [...], "comment": ...},
/// ensure_ascii=False, indent=2)` with Python's key insertion order.
fn advance_json(head: &str, remove: &[String], comment: &str) -> String {
    let add = ["stage:merge-pending".to_string()];
    let mut out = String::from("{\n  \"apply\": false,\n  \"head\": ");
    out.push_str(&quote(head));
    out.push_str(",\n  \"add\": ");
    pretty_string_array(&mut out, &add, 2);
    out.push_str(",\n  \"remove\": ");
    pretty_string_array(&mut out, remove, 2);
    out.push_str(",\n  \"comment\": ");
    out.push_str(&quote(comment));
    out.push_str("\n}");
    out
}

/// `json.dumps({"ok": ..., "errors": [...], "warnings": [...]}, ensure_ascii=False, indent=2)`.
fn report_json(errors: &[String], warnings: &[String]) -> String {
    let mut out = String::from("{\n  \"ok\": ");
    out.push_str(if errors.is_empty() { "true" } else { "false" });
    out.push_str(",\n  \"errors\": ");
    pretty_string_array(&mut out, errors, 2);
    out.push_str(",\n  \"warnings\": ");
    pretty_string_array(&mut out, warnings, 2);
    out.push_str("\n}");
    out
}

/// Python `print_report`: errors/warnings on stderr unless `--json`, the verdict line on stdout.
fn report_outcome(errors: &[String], warnings: &[String], as_json: bool) -> Outcome {
    let mut stdout = String::new();
    let mut stderr = String::new();
    if as_json {
        stdout.push_str(&report_json(errors, warnings));
        stdout.push('\n');
    } else {
        for message in errors {
            stderr.push_str(&format!("ERROR: {message}\n"));
        }
        for message in warnings {
            stderr.push_str(&format!("WARNING: {message}\n"));
        }
        if errors.is_empty() {
            stdout.push_str("OK\n");
        } else {
            stdout.push_str(&format!("{} problem(s)\n", errors.len()));
        }
    }
    Outcome {
        exit: if errors.is_empty() {
            EXIT_OK
        } else {
            EXIT_FAIL
        },
        stdout,
        stderr,
    }
}

fn self_test_outcome() -> Outcome {
    match rules::self_test() {
        Ok(()) => Outcome {
            exit: EXIT_OK,
            stdout: "workflow_check self-test: PASS\n".to_string(),
            stderr: String::new(),
        },
        Err(message) => Outcome {
            exit: EXIT_FAIL,
            stdout: String::new(),
            stderr: format!("workflow_check self-test: FAIL: {message}\n"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Workspace {
        directory: std::path::PathBuf,
    }

    impl Workspace {
        fn new(tag: &str) -> Self {
            use std::sync::atomic::{AtomicUsize, Ordering};
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let counter = COUNTER.fetch_add(1, Ordering::SeqCst);
            let directory = std::env::temp_dir().join(format!(
                "crafty-workflow-{tag}-{}-{counter}",
                std::process::id()
            ));
            std::fs::create_dir_all(&directory).expect("create test workspace");
            Self { directory }
        }

        fn write(&self, relative: &str, contents: &str) {
            let path = self.directory.join(relative);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("create fixture parent");
            }
            std::fs::write(path, contents).expect("write fixture");
        }

        fn root(&self) -> String {
            self.directory.display().to_string()
        }
    }

    impl Drop for Workspace {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.directory);
        }
    }

    fn args(arguments: &[&str]) -> Vec<String> {
        arguments
            .iter()
            .map(|argument| (*argument).to_string())
            .collect()
    }

    const VALID_CONFIG: &str = r#"{
  "hosting": {"kind": "github"},
  "workflow": {"enabled": true, "owners": ["@owner-login"], "required_checks": ["ci"]},
  "agent_runtime": {"mode": "actions"}
}"#;

    fn valid_workspace(tag: &str) -> Workspace {
        let workspace = Workspace::new(tag);
        workspace.write(".crafty.json", VALID_CONFIG);
        workspace.write("docs/spec/workflow.md", "# workflow\n");
        workspace.write(
            ".github/labels.md",
            "- stage:backlog\n- stage:planned\n- stage:ready\n- hold:info\n- needs-owner\n",
        );
        workspace.write(".github/workflows/agent.yml", "name: agent\n");
        workspace
    }

    #[test]
    fn repo_mode_is_clean_for_a_complete_tree() {
        let workspace = valid_workspace("repo-ok");
        let outcome = execute(&args(&["--root", &workspace.root(), "repo"]));
        assert_eq!(outcome.exit, EXIT_OK, "stderr: {}", outcome.stderr);
        assert_eq!(outcome.stdout, "OK\n");
        assert_eq!(outcome.stderr, "");
    }

    #[test]
    fn repo_mode_json_and_problem_output() {
        let workspace = valid_workspace("repo-json");
        let outcome = execute(&args(&["--root", &workspace.root(), "--json", "repo"]));
        assert_eq!(outcome.exit, EXIT_OK);
        assert_eq!(
            outcome.stdout,
            "{\n  \"ok\": true,\n  \"errors\": [],\n  \"warnings\": []\n}\n"
        );
        std::fs::remove_file(workspace.directory.join(".github/workflows/agent.yml"))
            .expect("remove agent.yml");
        let outcome = execute(&args(&["--root", &workspace.root(), "repo"]));
        assert_eq!(outcome.exit, EXIT_FAIL);
        assert_eq!(
            outcome.stderr,
            "ERROR: agent_runtime.mode=actions but agent.yml is missing\n"
        );
        assert_eq!(outcome.stdout, "1 problem(s)\n");
    }

    #[test]
    fn disabled_workflow_paths_match_python() {
        let workspace = Workspace::new("disabled");
        workspace.write(
            ".crafty.json",
            r#"{"workflow": {"enabled": false, "owners": ["o"]}}"#,
        );
        let outcome = execute(&args(&["--root", &workspace.root(), "repo"]));
        assert_eq!(outcome.exit, EXIT_OK);
        assert_eq!(outcome.stdout, "OK\n");
        assert_eq!(
            outcome.stderr,
            "workflow_check: workflow.enabled=false; nothing to check\n"
        );
        let outcome = execute(&args(&[
            "--root",
            &workspace.root(),
            "issue",
            "--repo",
            "o/r",
            "--number",
            "1",
        ]));
        assert_eq!(outcome.exit, EXIT_OK);
        assert_eq!(outcome.stdout, "");
        assert_eq!(
            outcome.stderr,
            "workflow_check: workflow.enabled=false; no 2.0 enforcement\n"
        );
    }

    #[test]
    fn configuration_errors_exit_two() {
        let missing = Workspace::new("missing-config");
        let outcome = execute(&args(&["--root", &missing.root(), "repo"]));
        assert_eq!(outcome.exit, EXIT_USAGE);
        assert_eq!(outcome.stderr, "workflow_check: .crafty.json is missing\n");

        let invalid = Workspace::new("invalid-config");
        invalid.write(".crafty.json", "{bad json");
        let outcome = execute(&args(&["--root", &invalid.root(), "repo"]));
        assert_eq!(outcome.exit, EXIT_USAGE);
        assert_eq!(
            outcome.stderr,
            "workflow_check: .crafty.json is invalid JSON: Expecting property name enclosed in double quotes: line 1 column 2 (char 1)\n"
        );

        let not_object = Workspace::new("array-config");
        not_object.write(".crafty.json", "[]");
        let outcome = execute(&args(&["--root", &not_object.root(), "repo"]));
        assert_eq!(outcome.exit, EXIT_USAGE);
        assert_eq!(
            outcome.stderr,
            "workflow_check: .crafty.json must be an object\n"
        );
    }

    #[test]
    fn repo_mode_reports_configuration_violations_as_problems() {
        let workspace = Workspace::new("legacy");
        workspace.write(
            ".crafty.json",
            r#"{"workflow": {"enabled": true, "owners": ["o"], "actors": {"planner": ["legacy-bot"]}}}"#,
        );
        let outcome = execute(&args(&["--root", &workspace.root(), "repo"]));
        assert_eq!(outcome.exit, EXIT_FAIL);
        assert_eq!(
            outcome.stderr,
            "ERROR: workflow.actors is legacy per-role bot configuration; remove it (every Actions job writes with the built-in token, roles are job/marker provenance)\n"
        );
        assert_eq!(outcome.stdout, "1 problem(s)\n");
    }

    #[test]
    fn hosting_kind_and_repo_argument_are_validated() {
        let workspace = Workspace::new("hosting");
        workspace.write(
            ".crafty.json",
            r#"{"hosting": {"kind": "gitlab"}, "workflow": {"enabled": true, "owners": ["o"]}}"#,
        );
        let outcome = execute(&args(&[
            "--root",
            &workspace.root(),
            "issue",
            "--repo",
            "owner/repo",
            "--number",
            "1",
        ]));
        assert_eq!(outcome.exit, EXIT_USAGE);
        assert_eq!(
            outcome.stderr,
            "workflow_check: hosting.kind 'gitlab' is not github/gitea\n"
        );
        let workspace = valid_workspace("repo-arg");
        let outcome = execute(&args(&[
            "--root",
            &workspace.root(),
            "issue",
            "--repo",
            "nope",
            "--number",
            "1",
        ]));
        assert_eq!(outcome.exit, EXIT_USAGE);
        assert_eq!(
            outcome.stderr,
            "workflow_check: --repo must be owner/name\n"
        );
        let outcome = execute(&args(&[
            "--root",
            &workspace.root(),
            "pr",
            "--repo",
            "owner/repo",
            "--number",
            "1",
            "--advance",
        ]));
        assert_eq!(outcome.exit, EXIT_USAGE);
        assert_eq!(
            outcome.stderr,
            "workflow_check: --advance requires --online\n"
        );
    }

    #[test]
    fn usage_errors_print_argparse_shaped_output() {
        let outcome = execute(&args(&[]));
        assert_eq!(outcome.exit, EXIT_USAGE);
        assert_eq!(
            outcome.stderr,
            "usage: crafty workflow [-h] [--root ROOT] [--json] [--self-test]\n                       {issue,pr,release,repo} ...\ncrafty workflow: error: choose issue, pr, release, repo, or --self-test\n"
        );
        let outcome = execute(&args(&["issue", "--number", "1"]));
        assert_eq!(outcome.exit, EXIT_USAGE);
        assert!(outcome.stderr.starts_with("usage: crafty workflow issue"));
        assert!(outcome.stderr.ends_with(
            "crafty workflow issue: error: the following arguments are required: --repo\n"
        ));
    }

    #[test]
    fn self_test_and_help_exit_zero() {
        let outcome = execute(&args(&["--self-test"]));
        assert_eq!(outcome.exit, EXIT_OK);
        assert_eq!(outcome.stdout, "workflow_check self-test: PASS\n");
        let outcome = execute(&args(&["--help"]));
        assert_eq!(outcome.exit, EXIT_OK);
        assert!(outcome.stdout.starts_with("usage: crafty workflow"));
        assert!(outcome.stdout.contains("--root ROOT"));
        let outcome = execute(&args(&["pr", "--help"]));
        assert_eq!(outcome.exit, EXIT_OK);
        assert!(outcome.stdout.contains("--advance"));
    }

    #[test]
    fn report_json_matches_python_indent() {
        let errors = vec!["a".to_string(), "b".to_string()];
        assert_eq!(
            report_json(&errors, &[]),
            "{\n  \"ok\": false,\n  \"errors\": [\n    \"a\",\n    \"b\"\n  ],\n  \"warnings\": []\n}"
        );
    }

    #[test]
    fn advance_json_preserves_python_key_order() {
        assert_eq!(
            advance_json(
                "0123456789abcdef0123456789abcdef01234567",
                &["stage:verifying".to_string()],
                "comment\n"
            ),
            "{\n  \"apply\": false,\n  \"head\": \"0123456789abcdef0123456789abcdef01234567\",\n  \"add\": [\n    \"stage:merge-pending\"\n  ],\n  \"remove\": [\n    \"stage:verifying\"\n  ],\n  \"comment\": \"comment\\n\"\n}"
        );
    }
}
