//! `crafty report` — validate one agent result JSON, render the localized issue/PR comment, plan
//! the labels and print (or apply) the host commands.
//!
//! This is the Phase C1 port of `crafty/templates/tools/agent_report.py`; the Python tool remains
//! the semantic baseline until the Phase F switch. The flow below mirrors its `main` step for
//! step, including the order in which host reads happen and which failures are input errors
//! (exit 1) versus host write failures (exit 2).
//!
//! ## Known Phase C1 divergences (documented, not silent)
//!
//! The 172-case differential run (Python `agent_report.py` vs `crafty report`) is byte-identical
//! for exit codes, stdout, stderr and the fake-host write-back state. The remaining differences are
//! deliberate edge choices or Python traceback paths:
//!
//! - `--help`: same exit code (0) and option set, but the usage/program name is Rust's, not
//!   argparse's `agent_report.py` text.
//! - JSON numbers outside `u64` (`line`, `--target` number): Python's arbitrary-precision integers
//!   are accepted; serde_json parses them as floats and the tool reports the field as invalid.
//!   Unicode decimal digits in `owner/repo#N`/URLs are likewise accepted by Python's `\d`/`int()`
//!   but not here. Both are contrived inputs; real issue numbers and line numbers fit in `u64`.
//! - Python's `json.loads` accepts `NaN`/`Infinity` literals; serde_json rejects them, so such a
//!   result JSON fails at parse time instead of reaching validation.
//! - Invalid UTF-8 result/plan/headings files: Python raises an uncaught `UnicodeDecodeError`
//!   traceback; the Rust tool reports a clean `cannot read ...` error (both exit 1).
//! - Exotic malformed-JSON wording: the common `json.JSONDecodeError` shapes are mapped 1:1 (see
//!   `json::python_json_error`); shapes without a mapping fall back to serde's wording.
//! - Multiple invalid `--headings` keys report the first key in sorted order (serde_json's map)
//!   rather than Python's JSON insertion order.
//! - Real GitHub/Gitea hosts are not contacted by Phase C1 tests: `--apply` is covered against fake
//!   `gh`/`tea` executables (dedupe, label id resolution, review payloads, exit codes). The live
//!   host check stays with the differential harness / later phases; the command lines are the
//!   Python tool's verbatim contract.
//! - The 60-second host command timeout is implemented by polling the child process; the timeout
//!   path is unit-tested with a short timeout but not with a real 60-second command.
//!
//! The plan JSON is emitted by hand (`plan_json`) to preserve Python's dict insertion order, since
//! serde_json's default map sorts keys and enabling `preserve_order` would add the `indexmap`
//! dependency the Phase B ADR froze.

mod args;
mod host;
mod json;
mod labels;
mod render;
mod target;
mod validate;

use std::collections::BTreeSet;
use std::io::Read;

use serde_json::Value;

use crate::report::args::Action;
use crate::report::target::Target;
use crate::report::validate::{Phase, Role};
use crate::{EXIT_FAIL, EXIT_OK, EXIT_USAGE};

/// One invalid result/target/label plan (or a usage error): the Python tool exits 1 for all of
/// them because its `ReportArgumentParser.error` raises the same `ReportError`.
#[derive(Debug)]
pub struct ReportError(pub String);

impl std::fmt::Display for ReportError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

pub(crate) type Result<T> = std::result::Result<T, ReportError>;

/// Captured output of one report invocation, so CLI behaviour is unit-testable without spawning.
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

/// Run the subcommand with the real stdin and environment (`AGENT_PLAN_FILE`).
pub fn execute(arguments: &[String]) -> Outcome {
    let plan_file = std::env::var("AGENT_PLAN_FILE").ok();
    execute_with(arguments, &mut std::io::stdin(), plan_file.as_deref())
}

fn execute_with<R: Read>(
    arguments: &[String],
    stdin: &mut R,
    plan_file_env: Option<&str>,
) -> Outcome {
    match run(arguments, stdin, plan_file_env) {
        Ok(outcome) => outcome,
        Err(error) => Outcome {
            exit: EXIT_FAIL,
            stdout: String::new(),
            stderr: format!("error: {}\n", error.0),
        },
    }
}

struct Plan<'a> {
    target: &'a Target,
    phase: Option<Phase>,
    marker: &'a str,
    comment: &'a str,
    labels_add: &'a [String],
    labels_remove: &'a [String],
    review: Option<&'a str>,
    commands: &'a [String],
    applied: bool,
}

fn parse_current_labels(raw: &str) -> BTreeSet<String> {
    raw.split(',')
        .map(json::python_strip)
        .filter(|label| !label.is_empty())
        .map(str::to_string)
        .collect()
}

fn dry_run_text(
    comment: &str,
    labels_add: &[String],
    labels_remove: &[String],
    commands: &[String],
) -> String {
    let join = |labels: &[String]| {
        if labels.is_empty() {
            "(none)".to_string()
        } else {
            labels.join(", ")
        }
    };
    format!(
        "=== COMMENT ===\n{comment}\n=== LABELS ===\nadd: {}\nremove: {}\n\n=== COMMANDS (dry-run) ===\n{}\n",
        join(labels_add),
        join(labels_remove),
        commands.join("\n")
    )
}

/// The `--json` plan exactly as Python's `json.dumps(plan, ensure_ascii=False, indent=2)` prints
/// it, including the insertion order of the keys.
fn plan_json(plan: &Plan<'_>) -> String {
    let mut out = String::new();
    out.push_str("{\n  \"target\": {\n");
    out.push_str(&format!(
        "    \"host\": {},\n",
        json::quote(plan.target.host.as_str())
    ));
    out.push_str(&format!(
        "    \"repo\": {},\n",
        json::quote(&plan.target.repo)
    ));
    out.push_str(&format!("    \"number\": {},\n", plan.target.number));
    out.push_str(&format!(
        "    \"kind\": {}\n",
        json::quote(plan.target.kind.as_str())
    ));
    out.push_str("  },\n");
    out.push_str(&format!(
        "  \"phase\": {},\n",
        json::quote_opt(plan.phase.map(Phase::as_str))
    ));
    out.push_str(&format!("  \"marker\": {},\n", json::quote(plan.marker)));
    out.push_str(&format!("  \"comment\": {},\n", json::quote(plan.comment)));
    out.push_str("  \"labels_add\": ");
    json::pretty_string_array(&mut out, plan.labels_add, 2);
    out.push_str(",\n  \"labels_remove\": ");
    json::pretty_string_array(&mut out, plan.labels_remove, 2);
    out.push_str(",\n  \"review\": ");
    out.push_str(&json::quote_opt(plan.review));
    out.push_str(",\n  \"commands\": ");
    json::pretty_string_array(&mut out, plan.commands, 2);
    out.push_str(",\n  \"applied\": ");
    out.push_str(if plan.applied { "true" } else { "false" });
    out.push_str("\n}");
    out
}

fn run<R: Read>(
    arguments: &[String],
    stdin: &mut R,
    plan_file_env: Option<&str>,
) -> Result<Outcome> {
    let Action::Run(args) = args::parse_args(arguments)? else {
        return Ok(Outcome {
            exit: EXIT_OK,
            stdout: args::HELP.to_string(),
            stderr: String::new(),
        });
    };

    if args.role == Role::Reviewer && args.phase.is_none() {
        return Err(ReportError(
            "--role reviewer requires --phase plan or --phase code".to_string(),
        ));
    }
    if args.role != Role::Reviewer && args.phase.is_some() {
        return Err(ReportError(
            "--phase is only valid with --role reviewer".to_string(),
        ));
    }

    let mut raw = validate::load_result(&args.result, stdin)?;

    let plan_file_argument = args.plan_file.as_deref().filter(|path| !path.is_empty());
    if plan_file_argument.is_some()
        && !(args.role == Role::Reviewer && args.phase == Some(Phase::Plan))
    {
        return Err(ReportError(
            "--plan-file is only valid for reviewer --phase plan".to_string(),
        ));
    }
    if args.role == Role::Reviewer && args.phase == Some(Phase::Plan) {
        let plan_file =
            plan_file_argument.or_else(|| plan_file_env.filter(|path| !path.is_empty()));
        let Some(plan_file) = plan_file else {
            return Err(ReportError(
                "reviewer phase=plan requires --plan-file or AGENT_PLAN_FILE; plan_sha must be computed from the plan section"
                    .to_string(),
            ));
        };
        let plan_text = std::fs::read_to_string(plan_file).map_err(|error| {
            ReportError(format!(
                "cannot read plan file: {}",
                json::python_os_error(&error, plan_file)
            ))
        })?;
        raw.insert(
            "plan_sha".to_string(),
            Value::String(crate::protocol::plan_digest(&plan_text)),
        );
    }

    let status_hint = raw
        .get("status")
        .and_then(Value::as_str)
        .map(str::to_string);
    let mut target = target::parse_target(
        &args.target,
        args.host,
        args.repo.as_deref().filter(|repo| !repo.is_empty()),
        args.kind,
    )?;
    if args.kind.is_none() && target.url.is_none() {
        if let Some(inferred) =
            validate::expected_kind(args.role, args.phase, status_hint.as_deref())
        {
            if inferred != target.kind {
                target.kind = inferred;
            }
        }
    }
    let result = validate::validate_result(args.role, args.phase, &raw, &target)?;
    let headings = render::load_headings(args.headings.as_deref().filter(|path| !path.is_empty()))?;
    let marker = render::marker_for(args.role, args.phase, &result);
    let comment = render::render_comment(args.role, args.phase, &result, &marker, &headings);

    let current_labels = if args.apply {
        // Host is authoritative; a caller-supplied list cannot turn off the guard.
        Some(host::fetch_current_labels(&target)?)
    } else {
        args.current_labels.as_deref().map(parse_current_labels)
    };
    let (labels_add, mut labels_remove) =
        labels::label_plan(&result, current_labels.as_ref(), args.apply)?;
    if args.apply {
        let current = current_labels
            .as_ref()
            .expect("apply reads the labels from the host above");
        labels_remove.retain(|label| current.contains(label));
    }
    let commands = host::host_commands(
        &target,
        &marker,
        &comment,
        &labels_add,
        &labels_remove,
        result.review.as_deref(),
    );
    let plan = Plan {
        target: &target,
        phase: args.phase,
        marker: &marker,
        comment: &comment,
        labels_add: &labels_add,
        labels_remove: &labels_remove,
        review: result.review.as_deref(),
        commands: &commands,
        applied: args.apply,
    };

    if args.apply {
        return match host::apply_plan(
            &target,
            &marker,
            &comment,
            &labels_add,
            &labels_remove,
            result.review.as_deref(),
        ) {
            Ok(()) => Ok(Outcome {
                exit: EXIT_OK,
                stdout: format!(
                    "applied {} report to {} {}#{}\n",
                    args.role.as_str(),
                    target.host.as_str(),
                    target.repo,
                    target.number
                ),
                stderr: String::new(),
            }),
            Err(error) => Ok(Outcome {
                exit: EXIT_USAGE,
                stdout: String::new(),
                stderr: format!("error: {}\n", error.0),
            }),
        };
    }

    let text = dry_run_text(&comment, &labels_add, &labels_remove, &commands);
    if let Some(output) = args.output.as_deref().filter(|path| !path.is_empty()) {
        std::fs::write(output, &text).map_err(|error| {
            ReportError(format!(
                "cannot write --output: {}",
                json::python_os_error(&error, output)
            ))
        })?;
    }
    let stdout = if args.json {
        format!("{}\n", plan_json(&plan))
    } else {
        format!("{text}\n")
    };
    Ok(Outcome {
        exit: EXIT_OK,
        stdout,
        stderr: String::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

    struct Workspace {
        directory: std::path::PathBuf,
    }

    impl Workspace {
        fn new(tag: &str) -> Self {
            use std::sync::atomic::{AtomicUsize, Ordering};
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let counter = COUNTER.fetch_add(1, Ordering::SeqCst);
            let directory = std::env::temp_dir().join(format!(
                "crafty-report-{tag}-{}-{counter}",
                std::process::id()
            ));
            std::fs::create_dir_all(&directory).expect("create test workspace");
            Self { directory }
        }

        fn write(&self, name: &str, contents: &str) -> String {
            let path = self.directory.join(name);
            std::fs::write(&path, contents).expect("write fixture");
            path.display().to_string()
        }

        fn path(&self, name: &str) -> String {
            self.directory.join(name).display().to_string()
        }
    }

    impl Drop for Workspace {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.directory);
        }
    }

    fn run_ok(arguments: &[String], stdin: &str, plan_env: Option<&str>) -> Outcome {
        let outcome = execute_with(arguments, &mut Cursor::new(stdin.to_string()), plan_env);
        assert_eq!(
            outcome.exit, EXIT_OK,
            "expected success for {arguments:?}, got {}",
            outcome.stderr
        );
        assert_eq!(outcome.stderr, String::new());
        outcome
    }

    fn run_err(arguments: &[String], stdin: &str) -> (i32, String) {
        let outcome = execute_with(arguments, &mut Cursor::new(stdin.to_string()), None);
        assert_ne!(outcome.exit, EXIT_OK, "expected failure: {arguments:?}");
        (outcome.exit, outcome.stderr)
    }

    fn planner_result(workspace: &Workspace) -> String {
        workspace.write(
            "planner.json",
            r#"{"status":"pass","summary":"Plan written: two files, one test module, no schema change.","next_stage":"planned","evidence":["read issue body -> acceptance is testable"]}"#,
        )
    }

    fn plan_review_pass_result(workspace: &Workspace) -> String {
        workspace.write(
            "plan-review-pass.json",
            r#"{"status":"pass","summary":"Plan covers acceptance, failure path, and rollback.","next_stage":"ready","plan_sha":"aaaaaaaaaaaa","evidence":["checked Plan against Acceptance -> all items mapped"]}"#,
        )
    }

    #[test]
    fn planner_dry_run_matches_python_golden() {
        let workspace = Workspace::new("planner");
        let result = planner_result(&workspace);
        let outcome = run_ok(
            &[
                "--role".to_string(),
                "planner".to_string(),
                "--target".to_string(),
                "owner/repo#12".to_string(),
                "--result".to_string(),
                result,
                "--current-labels".to_string(),
                "stage:backlog".to_string(),
            ],
            "",
            None,
        );
        let comment = "<!-- agent:planner run=5fb3daca35b5 -->\n\
                       <!-- crafty:section plan -->\n\
                       ## Plan — pass\n\
                       \n\
                       Plan written: two files, one test module, no schema change.\n\
                       \n\
                       ### Evidence\n\
                       - read issue body -> acceptance is testable\n\
                       \n\
                       No findings.\n";
        let expected = format!(
            "=== COMMENT ===\n{comment}\n=== LABELS ===\nadd: stage:planned\n\
             remove: stage:backlog, stage:building, stage:ready, stage:verifying\n\
             \n=== COMMANDS (dry-run) ===\n\
             gh issue comment 12 --repo owner/repo --body-file <comment.md>\n\
             gh issue edit 12 --repo owner/repo --add-label stage:planned \
             --remove-label stage:backlog,stage:building,stage:ready,stage:verifying\n\n"
        );
        assert_eq!(outcome.stdout, expected);
    }

    #[test]
    fn plan_review_dry_run_json_matches_python_golden() {
        let workspace = Workspace::new("plan-json");
        let result = plan_review_pass_result(&workspace);
        let plan_file = workspace.write("plan.txt", "# Plan\n\n- item one\n");
        let outcome = run_ok(
            &[
                "--role".to_string(),
                "reviewer".to_string(),
                "--phase".to_string(),
                "plan".to_string(),
                "--target".to_string(),
                "owner/repo#12".to_string(),
                "--result".to_string(),
                result,
                "--plan-file".to_string(),
                plan_file,
                "--current-labels".to_string(),
                "stage:planned".to_string(),
                "--json".to_string(),
            ],
            "",
            None,
        );
        let comment = "<!-- agent:reviewer phase=plan run=dbcc0ec77b69 -->\n\
                       <!-- crafty:section plan-review -->\n\
                       <!-- crafty:gate plan-review verdict=pass plan-sha=a122b3646223 -->\n\
                       ## Plan review — pass\n\
                       \n\
                       Plan covers acceptance, failure path, and rollback.\n\
                       \n\
                       ### Evidence\n\
                       - checked Plan against Acceptance -> all items mapped\n\
                       \n\
                       No findings.\n";
        let expected = format!(
            "{{\n  \"target\": {{\n    \"host\": \"github\",\n    \"repo\": \"owner/repo\",\n    \"number\": 12,\n    \"kind\": \"issue\"\n  }},\n  \"phase\": \"plan\",\n  \"marker\": \"<!-- agent:reviewer phase=plan run=dbcc0ec77b69 -->\",\n  \"comment\": {},\n  \"labels_add\": [\n    \"stage:ready\"\n  ],\n  \"labels_remove\": [\n    \"stage:backlog\",\n    \"stage:building\",\n    \"stage:planned\",\n    \"stage:verifying\"\n  ],\n  \"review\": null,\n  \"commands\": [\n    \"gh issue comment 12 --repo owner/repo --body-file <comment.md>\",\n    \"gh issue edit 12 --repo owner/repo --add-label stage:ready --remove-label stage:backlog,stage:building,stage:planned,stage:verifying\"\n  ],\n  \"applied\": false\n}}\n",
            json::quote(comment)
        );
        assert_eq!(outcome.stdout, expected);
    }

    #[test]
    fn gitea_dry_run_prints_tea_commands() {
        let workspace = Workspace::new("gitea");
        let result = plan_review_pass_result(&workspace);
        let plan_file = workspace.write("plan.txt", "# Plan\n\n- item one\n");
        let outcome = run_ok(
            &[
                "--role".to_string(),
                "reviewer".to_string(),
                "--phase".to_string(),
                "plan".to_string(),
                "--target".to_string(),
                "owner/repo#12".to_string(),
                "--result".to_string(),
                result,
                "--plan-file".to_string(),
                plan_file,
                "--current-labels".to_string(),
                "stage:planned".to_string(),
                "--host".to_string(),
                "gitea".to_string(),
            ],
            "",
            None,
        );
        assert!(outcome
            .stdout
            .contains("tea api -X POST /repos/owner/repo/issues/12/comments"));
        assert!(outcome.stdout.contains(
            "tea api -X POST /repos/owner/repo/issues/12/labels -d '{\"labels\": [\"stage:ready\"]}'"
        ));
        assert!(outcome
            .stdout
            .contains("tea api -X DELETE /repos/owner/repo/issues/12/labels/<label-id>"));
        assert!(outcome
            .stdout
            .contains("<!-- crafty:gate plan-review verdict=pass plan-sha=a122b3646223 -->"));
    }

    #[test]
    fn output_file_contains_the_dry_run_text() {
        let workspace = Workspace::new("output");
        let result = planner_result(&workspace);
        let output = workspace.path("plan.md");
        let outcome = run_ok(
            &[
                "--role".to_string(),
                "planner".to_string(),
                "--target".to_string(),
                "owner/repo#12".to_string(),
                "--result".to_string(),
                result,
                "--current-labels".to_string(),
                "stage:backlog".to_string(),
                "--output".to_string(),
                output.clone(),
            ],
            "",
            None,
        );
        let written = std::fs::read_to_string(&output).expect("output file");
        // print(text) adds one newline on stdout; the file receives the text as built.
        assert_eq!(format!("{written}\n"), outcome.stdout);
        assert!(written.starts_with("=== COMMENT ===\n"));
    }

    #[test]
    fn result_can_be_read_from_stdin() {
        let outcome = run_ok(
            &[
                "--role".to_string(),
                "researcher".to_string(),
                "--target".to_string(),
                "owner/repo#12".to_string(),
                "--result".to_string(),
                "-".to_string(),
            ],
            r#"{"status":"pass","summary":"Research complete.","evidence":["src"]}"#,
            None,
        );
        assert!(outcome.stdout.contains("<!-- crafty:section research -->"));
        assert!(outcome.stdout.contains("add: (none)"));
    }

    #[test]
    fn plan_file_can_come_from_the_environment() {
        let workspace = Workspace::new("plan-env");
        let result = plan_review_pass_result(&workspace);
        let plan_file = workspace.write("plan.txt", "# Plan\n\n- item one\n");
        let outcome = run_ok(
            &[
                "--role".to_string(),
                "reviewer".to_string(),
                "--phase".to_string(),
                "plan".to_string(),
                "--target".to_string(),
                "owner/repo#12".to_string(),
                "--result".to_string(),
                result,
                "--current-labels".to_string(),
                "stage:planned".to_string(),
            ],
            "",
            Some(&plan_file),
        );
        assert!(outcome
            .stdout
            .contains("<!-- crafty:gate plan-review verdict=pass plan-sha=a122b3646223 -->"));
        // The environment variable is not a substitute for a valid reviewer phase.
    }

    #[test]
    fn usage_and_input_errors_exit_one() {
        let (code, stderr) = run_err(&[], "");
        assert_eq!(code, EXIT_FAIL);
        assert_eq!(
            stderr,
            "error: the following arguments are required: --role, --target, --result\n"
        );
        let (code, stderr) = run_err(
            &[
                "--role".to_string(),
                "planner".to_string(),
                "--target".to_string(),
                "owner/repo#12".to_string(),
                "--result".to_string(),
                "/no/such/result.json".to_string(),
            ],
            "",
        );
        assert_eq!(code, EXIT_FAIL);
        assert_eq!(
            stderr,
            "error: cannot read result: [Errno 2] No such file or directory: '/no/such/result.json'\n"
        );
        // The role/phase checks run before the result is read, exactly like the Python main().
        let (code, stderr) = run_err(
            &[
                "--role".to_string(),
                "reviewer".to_string(),
                "--target".to_string(),
                "owner/repo#12".to_string(),
                "--result".to_string(),
                "/no/such/result.json".to_string(),
            ],
            "",
        );
        assert_eq!(code, EXIT_FAIL);
        assert_eq!(
            stderr,
            "error: --role reviewer requires --phase plan or --phase code\n"
        );
        let workspace = Workspace::new("reviewer-nophase");
        let result = workspace.write(
            "r.json",
            r#"{"status":"pass","summary":"s","plan_sha":"0123456789ab","next_stage":"ready"}"#,
        );
        let (code, stderr) = run_err(
            &[
                "--role".to_string(),
                "reviewer".to_string(),
                "--target".to_string(),
                "owner/repo#12".to_string(),
                "--result".to_string(),
                result,
            ],
            "",
        );
        assert_eq!(code, EXIT_FAIL);
        assert_eq!(
            stderr,
            "error: --role reviewer requires --phase plan or --phase code\n"
        );
    }

    #[test]
    fn plan_file_is_only_valid_for_reviewer_plan() {
        let workspace = Workspace::new("planfile-wrong");
        let result = planner_result(&workspace);
        let plan_file = workspace.write("plan.txt", "plan");
        let (code, stderr) = run_err(
            &[
                "--role".to_string(),
                "planner".to_string(),
                "--target".to_string(),
                "owner/repo#12".to_string(),
                "--result".to_string(),
                result,
                "--plan-file".to_string(),
                plan_file,
                "--current-labels".to_string(),
                "stage:backlog".to_string(),
            ],
            "",
        );
        assert_eq!(code, EXIT_FAIL);
        assert_eq!(
            stderr,
            "error: --plan-file is only valid for reviewer --phase plan\n"
        );
    }

    #[test]
    fn missing_current_labels_and_stage_guards_are_input_errors() {
        let workspace = Workspace::new("guards");
        let result = planner_result(&workspace);
        let arguments = |labels: Option<&str>| {
            let mut args = vec![
                "--role".to_string(),
                "planner".to_string(),
                "--target".to_string(),
                "owner/repo#12".to_string(),
                "--result".to_string(),
                result.clone(),
            ];
            if let Some(labels) = labels {
                args.push("--current-labels".to_string());
                args.push(labels.to_string());
            }
            args
        };
        let (code, stderr) = run_err(&arguments(None), "");
        assert_eq!(code, EXIT_FAIL);
        assert!(stderr.contains("require --current-labels"));
        let (code, stderr) = run_err(&arguments(Some("stage:ready")), "");
        assert_eq!(code, EXIT_FAIL);
        assert!(stderr.contains("planner can set planned only from backlog/planned"));
        let (code, stderr) = run_err(&arguments(Some("stage:done")), "");
        assert_eq!(code, EXIT_FAIL);
        assert!(stderr.contains("planner can set planned only"));
    }

    #[test]
    fn target_host_and_kind_conflicts_are_input_errors() {
        let workspace = Workspace::new("targets");
        let result = planner_result(&workspace);
        let base = |target: &str| {
            vec![
                "--role".to_string(),
                "planner".to_string(),
                "--target".to_string(),
                target.to_string(),
                "--result".to_string(),
                result.clone(),
                "--current-labels".to_string(),
                "stage:backlog".to_string(),
            ]
        };
        let (_, stderr) = run_err(&base("bad"), "");
        assert_eq!(stderr, "error: cannot parse target: 'bad'\n");
        let (_, stderr) = run_err(&base("https://gitea.example.com/owner/repo/issues/1"), "");
        assert_eq!(
            stderr,
            "error: cannot infer host from 'gitea.example.com'; pass --host github or --host gitea\n"
        );
        // A Gitea host on a bare target is legal and renders the tea command lines.
        let mut arguments = base("owner/repo#12");
        arguments.push("--host".to_string());
        arguments.push("gitea".to_string());
        let outcome = run_ok(&arguments, "", None);
        assert!(outcome.stdout.contains("tea api -X POST"));
    }

    #[test]
    fn headings_and_output_errors_use_python_wording() {
        let workspace = Workspace::new("headings");
        let result = planner_result(&workspace);
        let arguments = |extra: Vec<&str>| {
            let mut args = vec![
                "--role".to_string(),
                "planner".to_string(),
                "--target".to_string(),
                "owner/repo#12".to_string(),
                "--result".to_string(),
                result.clone(),
                "--current-labels".to_string(),
                "stage:backlog".to_string(),
            ];
            args.extend(extra.iter().map(|item| (*item).to_string()));
            args
        };
        let (_, stderr) = run_err(&arguments(vec!["--headings", "/no/such/headings.json"]), "");
        assert_eq!(
            stderr,
            "error: cannot load --headings: [Errno 2] No such file or directory: '/no/such/headings.json'\n"
        );
        let (_, stderr) = run_err(&arguments(vec!["--output", "/no/such/dir/plan.md"]), "");
        assert_eq!(
            stderr,
            "error: cannot write --output: [Errno 2] No such file or directory: '/no/such/dir/plan.md'\n"
        );
    }

    #[test]
    fn localized_headings_reach_the_comment() {
        let workspace = Workspace::new("localized");
        let result = planner_result(&workspace);
        let headings = workspace.write(
            "headings.json",
            r#"{"plan":"方案","evidence":"证据","no-findings":"无发现。"}"#,
        );
        let outcome = run_ok(
            &[
                "--role".to_string(),
                "planner".to_string(),
                "--target".to_string(),
                "owner/repo#12".to_string(),
                "--result".to_string(),
                result,
                "--current-labels".to_string(),
                "stage:backlog".to_string(),
                "--headings".to_string(),
                headings,
            ],
            "",
            None,
        );
        assert!(outcome.stdout.contains("## 方案 — pass"));
        assert!(outcome.stdout.contains("### 证据"));
        assert!(outcome.stdout.contains("无发现。"));
        assert!(!outcome.stdout.contains("## Plan — pass"));
    }

    #[test]
    fn resolver_never_generates_terminal_stage_or_gate_labels() {
        let workspace = Workspace::new("no-terminal");
        let result = workspace.write(
            "verifier.json",
            &format!(
                r#"{{"status":"pass","summary":"ok","next_stage":"verifying","head_sha":"{HEAD}","evidence":["x"]}}"#
            ),
        );
        let outcome = run_ok(
            &[
                "--role".to_string(),
                "verifier".to_string(),
                "--target".to_string(),
                "owner/repo#34".to_string(),
                "--kind".to_string(),
                "pr".to_string(),
                "--result".to_string(),
                result,
                "--current-labels".to_string(),
                "stage:verifying".to_string(),
            ],
            "",
            None,
        );
        assert!(!outcome.stdout.contains("stage:done"));
        assert!(!outcome.stdout.contains("stage:merge-pending"));
        assert!(!outcome.stdout.contains("crafty:gate integration"));
        assert!(!outcome.stdout.contains("verified"));
        assert!(outcome.stdout.contains("add: stage:verifying"));
    }

    #[test]
    fn dry_run_text_format_uses_python_section_layout() {
        let text = dry_run_text(
            "comment\n",
            &[],
            &[],
            &["gh issue comment 12 --repo owner/repo --body-file <comment.md>".to_string()],
        );
        assert_eq!(
            text,
            "=== COMMENT ===\ncomment\n\n=== LABELS ===\nadd: (none)\nremove: (none)\n\n\
             === COMMANDS (dry-run) ===\n\
             gh issue comment 12 --repo owner/repo --body-file <comment.md>\n"
        );
    }

    #[test]
    fn current_labels_parsing_strips_and_drops_empty_items() {
        let labels = parse_current_labels(" stage:building , hold:info ,, ");
        assert_eq!(
            labels.iter().cloned().collect::<Vec<_>>(),
            vec!["hold:info", "stage:building"]
        );
        assert!(parse_current_labels("").is_empty());
    }

    #[test]
    fn review_role_on_pr_url_emits_review_command() {
        let workspace = Workspace::new("code-review");
        let result = workspace.write(
            "code.json",
            &format!(
                r#"{{"status":"pass","summary":"Review approved.","next_stage":"verifying","review":"approve","head_sha":"{HEAD}"}}"#
            ),
        );
        let outcome = run_ok(
            &[
                "--role".to_string(),
                "reviewer".to_string(),
                "--phase".to_string(),
                "code".to_string(),
                "--target".to_string(),
                "https://github.com/owner/repo/pull/34".to_string(),
                "--result".to_string(),
                result,
                "--current-labels".to_string(),
                "stage:verifying".to_string(),
            ],
            "",
            None,
        );
        assert!(outcome.stdout.contains("gh pr comment 34"));
        assert!(outcome
            .stdout
            .contains("gh pr review 34 --repo owner/repo --approve --body-file <comment.md>"));
        assert!(outcome
            .stdout
            .contains("<!-- crafty:gate code-review verdict=approve head=0123456789abcdef0123456789abcdef01234567 -->"));
    }
}
