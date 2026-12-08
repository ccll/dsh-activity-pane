//! `crafty check` — the port of `crafty_check.py`: repository mode, `pr`/`state`/`ledger` modes,
//! `--baseline`/`--write-baseline` and `--self-test`.
//!
//! `crafty/scripts/crafty_check.py` (shipped to generated projects as `tools/crafty_check.py`) stays
//! the semantic baseline until the Phase F switch. This module reproduces every mode byte for byte:
//! the same checks in the same order (`repo_check`), the same declaration/state/ledger rules, the
//! same error/warning/info wording, the same `--json` rendering, the same exit codes (0 clean, 1
//! problems, 2 usage/config error) and the same `--self-test` fixture.
//!
//! ## Modes
//!
//! - `repo` (default): structural drift check; `--baseline` filters known problems and
//!   `--write-baseline` records the current ones.
//! - `pr --body-file FILE`: PR declaration lines; `--changed-files FILE` (or the
//!   `CRAFTY_CHANGED_FILES` environment variable) supplies the changed-path list; `-` reads stdin.
//! - `state [--write] [--strict] [--skill-dir DIR] [--skill-version V]`: generation-record check or
//!   write.
//! - `ledger --report JUNIT.xml`: known-failing/quarantined reconciliation against a JUnit report.
//! - `commit [--base SHA] [--head SHA] [--title TITLE] [--language …] [--no-conventional]`: the
//!   commit-subject and PR-title contract — English Conventional-Commit tokens with a project-language
//!   summary (3.3.0 addition; no Python counterpart).
//! - `--self-test`: the fixture's 137 assertions (1 clean fixture + 136 failure checks) run
//!   in Rust.
//!
//! ## Known divergences (documented, not silent)
//!
//! - Program name: Python prints `crafty_check.py` in usage/help; the port prints `crafty check`
//!   (the differential harness normalises that name and compares the `: error:` line).
//! - argparse's `(choose from ...)` list spelling depends on the host Python version (<= 3.12
//!   quotes each name, 3.14+ does not); the port pins one spelling and the differential harness
//!   normalises the quoting on both sides, so the harness is independent of the Python release.
//! - `--self-test`: the PASS line, exit code, failure list and stderr line match Python; the stderr
//!   line embeds the self-test scratch directory, so the harness normalises that path.
//! - Python traceback paths for malformed configuration shapes (e.g. `checks` as a string where a
//!   dict is expected, non-`i64` integers in JSON) are normalised instead of crashing: real
//!   `.crafty.json` files are objects. Shapes Python iterates without crashing (strings/dicts where
//!   a list was expected) are reproduced item for item.
//! - `state --write` rewrites `.crafty.json` through serde, so object keys are sorted instead of
//!   keeping the file's insertion order; the JSON is semantically identical and the timestamp field
//!   differs by construction. `state --write --json` therefore differs only in `written`.
//! - The JUnit reader is a small scanner (the crate has no XML dependency): valid reports have the
//!   same failed/passed semantics as `xml.etree.ElementTree`, a missing report has the same
//!   `[Errno 2] …` message, and malformed-XML error wording falls back to a clean
//!   `cannot parse the JUnit report: malformed XML` instead of CPython's parser text.
//! - `git ls-files` has no timeout in the port (Python uses 30 s); both fall back to a filtered walk
//!   when git is unavailable or the directory is not a repository.
//! - `datetime.date.today()` (ledger expiry) is read from the host `date +%F`, matching the Python
//!   process's local date; a UTC fallback applies when `date` is missing.

mod args;
mod baseline;
mod commit;
mod config;
mod json;
mod ledger;
mod pr;
mod rules;
mod self_test;
mod state;
mod text;

use std::io::Read;
use std::path::{Path, PathBuf};

use crate::{EXIT_FAIL, EXIT_OK, EXIT_USAGE};

use args::{Args, Mode, Parsed};
use json::Json;
use serde_json::Value;

/// One `path: message` problem (the Python report entries).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Problem {
    pub path: String,
    pub message: String,
}

/// Python `Report`: ordered errors/warnings and an ordered info dict.
#[derive(Debug, Default)]
pub(crate) struct Report {
    pub errors: Vec<Problem>,
    pub warnings: Vec<Problem>,
    pub info: Vec<(String, Json)>,
}

impl Report {
    pub(crate) fn new() -> Self {
        Report::default()
    }

    pub(crate) fn error(&mut self, path: impl Into<String>, message: impl Into<String>) {
        self.errors.push(Problem {
            path: path.into(),
            message: message.into(),
        });
    }

    pub(crate) fn warn(&mut self, path: impl Into<String>, message: impl Into<String>) {
        self.warnings.push(Problem {
            path: path.into(),
            message: message.into(),
        });
    }

    pub(crate) fn ok(&self) -> bool {
        self.errors.is_empty()
    }

    /// Python `report.info[key] = value` (insertion order kept on overwrite).
    pub(crate) fn info_set(&mut self, key: &str, value: Json) {
        match self.info.iter_mut().find(|(name, _)| name == key) {
            Some(entry) => entry.1 = value,
            None => self.info.push((key.to_string(), value)),
        }
    }

    /// Python `report.info.setdefault(key, [])` for list-valued info.
    pub(crate) fn info_array(&mut self, key: &str) -> &mut Vec<Json> {
        let position = match self.info.iter().position(|(name, _)| name == key) {
            Some(position) => position,
            None => {
                self.info.push((key.to_string(), Json::Array(Vec::new())));
                self.info.len() - 1
            }
        };
        if !matches!(self.info[position].1, Json::Array(_)) {
            self.info[position].1 = Json::Array(Vec::new());
        }
        match &mut self.info[position].1 {
            Json::Array(entries) => entries,
            _ => unreachable!("just replaced with an array"),
        }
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

/// Run the subcommand with the real environment.
pub fn execute(arguments: &[String]) -> Outcome {
    match args::parse(arguments) {
        Err(error) => Outcome {
            exit: EXIT_USAGE,
            stdout: String::new(),
            stderr: error.render(),
        },
        Ok(Parsed::Help(text)) => Outcome {
            exit: EXIT_OK,
            stdout: text,
            stderr: String::new(),
        },
        Ok(Parsed::Run(args)) => dispatch(&args),
    }
}

fn dispatch(args: &Args) -> Outcome {
    if args.self_test {
        return self_test::self_test_outcome();
    }
    let root = abspath(&args.root);
    if !root.is_dir() {
        return Outcome {
            exit: EXIT_USAGE,
            stdout: String::new(),
            stderr: format!(
                "crafty_check: {} is not a directory\n",
                text::path_string(&root)
            ),
        };
    }
    match args.mode {
        Mode::Repo => dispatch_repo(&root, args),
        Mode::Pr => dispatch_pr(&root, args),
        Mode::State => dispatch_state(&root, args),
        Mode::Ledger => dispatch_ledger(&root, args),
        Mode::Commit => dispatch_commit(&root, args),
    }
}

/// A mode-level error the Python tool prints as `crafty_check: <message>` on stderr (exit 2).
fn cli_error(message: impl Into<String>) -> Outcome {
    Outcome {
        exit: EXIT_USAGE,
        stdout: String::new(),
        stderr: format!("crafty_check: {}\n", message.into()),
    }
}

/// Strict `.crafty.json` read for the `pr`/`state`/`ledger` modes: a missing file is `None`, an
/// unreadable/invalid file is a usage error (exit 2). Those modes never write a parse-error marker
/// back over the project's configuration. Repo mode keeps its tolerant [`config::load_config`]
/// path.
fn config_value(root: &Path) -> Result<Option<Value>, String> {
    match config::load_config(root) {
        config::ConfigLoad::Missing => Ok(None),
        config::ConfigLoad::Value(value) => Ok(Some(value)),
        config::ConfigLoad::Invalid(message) => Err(format!("cannot read .crafty.json: {message}")),
    }
}

/// Python `main`'s repo branch, including `--baseline` replay and `--write-baseline`.
fn dispatch_repo(root: &Path, args: &Args) -> Outcome {
    let mut report = rules::repo_check_with_load(
        root,
        config::load_config(root),
        args.skill_dir.as_deref().map(Path::new),
    );
    if let Some(baseline_path) = &args.baseline {
        if !Path::new(baseline_path).is_file() {
            return cli_error(format!("baseline {baseline_path} does not exist"));
        }
        let (errors, warnings) = baseline::load_baseline(Path::new(baseline_path));
        baseline::apply_baseline(&mut report, errors, warnings, Some(root));
    }
    if let Some(target) = &args.write_baseline {
        if let Err(message) = baseline::write_baseline(&report, Path::new(target), Some(root)) {
            return cli_error(message);
        }
        if args.json {
            let payload = Json::Object(vec![
                ("ok".to_string(), Json::Bool(true)),
                ("written".to_string(), Json::String(target.clone())),
                ("errors".to_string(), Json::int(report.errors.len())),
                ("warnings".to_string(), Json::int(report.warnings.len())),
            ]);
            return Outcome {
                exit: EXIT_OK,
                stdout: format!("{}\n", json::pretty_dumps(&payload)),
                stderr: String::new(),
            };
        }
        if args.quiet {
            return Outcome {
                exit: EXIT_OK,
                stdout: String::new(),
                stderr: String::new(),
            };
        }
        return Outcome {
            exit: EXIT_OK,
            stdout: format!(
                "baseline written: {} error(s), {} warning(s) → {target}\n",
                report.errors.len(),
                report.warnings.len()
            ),
            stderr: String::new(),
        };
    }
    report_outcome(&report, args.json, args.quiet)
}

/// Python `main`'s `pr` branch.
fn dispatch_pr(root: &Path, args: &Args) -> Outcome {
    let Some(body_file) = args.body_file.as_deref() else {
        return cli_error("`pr` mode needs --body-file");
    };
    let body = if body_file == "-" {
        let mut bytes = Vec::new();
        if std::io::stdin().read_to_end(&mut bytes).is_err() {
            return cli_error("cannot read -");
        }
        String::from_utf8_lossy(&bytes).into_owned()
    } else {
        match text::read_text(Path::new(body_file)) {
            Some(body) => body,
            None => return cli_error(format!("cannot read {body_file}")),
        }
    };
    let changed = if let Some(path) = args.changed_files.as_deref() {
        changed_lines(&text::read_text(Path::new(path)).unwrap_or_default())
    } else if let Ok(env_path) = std::env::var("CRAFTY_CHANGED_FILES") {
        if env_path.is_empty() {
            Vec::new()
        } else {
            changed_lines(&text::read_text(Path::new(&env_path)).unwrap_or_default())
        }
    } else {
        Vec::new()
    };
    let cfg = match config_value(root) {
        Ok(cfg) => cfg,
        Err(message) => return cli_error(message),
    };
    let report = pr::pr_check(&body, cfg.as_ref(), Some(&changed), root);
    report_outcome(&report, args.json, args.quiet)
}

/// Python `main`'s `state` branch.
fn dispatch_state(root: &Path, args: &Args) -> Outcome {
    let cfg = match config_value(root) {
        Ok(cfg) => cfg,
        Err(message) => return cli_error(message),
    };
    let skill_dir = args.skill_dir.as_deref().map(Path::new);
    if args.write {
        let state = match state::state_write(
            root,
            cfg.as_ref(),
            skill_dir,
            args.skill_version.as_deref(),
        ) {
            Ok(state) => state,
            Err(message) => return cli_error(message),
        };
        if args.json {
            let payload = Json::Object(vec![
                ("ok".to_string(), Json::Bool(true)),
                ("written".to_string(), state::state_json(&state)),
            ]);
            return Outcome {
                exit: EXIT_OK,
                stdout: format!("{}\n", json::pretty_dumps(&payload)),
                stderr: String::new(),
            };
        }
        let artifacts = state
            .get("artifacts")
            .and_then(|value| value.as_object())
            .map(|artifacts| artifacts.len())
            .unwrap_or(0);
        let contract = match state.get("contract") {
            Some(Value::String(text)) => text.chars().take(12).collect::<String>(),
            Some(other) => crate::pyjson::py_str(other)
                .chars()
                .take(12)
                .collect::<String>(),
            None => "None".to_string(),
        };
        let skill = match state.get("skill_version") {
            Some(value) => crate::pyjson::py_str(value),
            None => "None".to_string(),
        };
        return Outcome {
            exit: EXIT_OK,
            stdout: format!(
                "state written: {artifacts} artifact(s), contract {contract}, skill {skill}\n"
            ),
            stderr: String::new(),
        };
    }
    let report = state::state_check(root, cfg.as_ref(), skill_dir, args.strict);
    report_outcome(&report, args.json, args.quiet)
}

/// Python `main`'s `ledger` branch.
fn dispatch_ledger(root: &Path, args: &Args) -> Outcome {
    let Some(report_path) = args.report.as_deref() else {
        return cli_error("`ledger` mode needs --report <junit.xml>");
    };
    let cfg = match config_value(root) {
        Ok(cfg) => cfg,
        Err(message) => return cli_error(message),
    };
    let report = ledger::ledger_check(root, cfg.as_ref(), Path::new(report_path));
    report_outcome(&report, args.json, args.quiet)
}

/// The 3.3.0 `commit` mode: the commit-subject and PR-title contract.
fn dispatch_commit(root: &Path, args: &Args) -> Outcome {
    let cfg = match config_value(root) {
        Ok(cfg) => cfg,
        Err(message) => return cli_error(message),
    };
    match commit::commit_check(
        root,
        cfg.as_ref(),
        args.base.as_deref(),
        args.head.as_deref(),
        args.title.as_deref(),
        args.language.as_deref(),
        args.conventional,
    ) {
        Ok(report) => report_outcome(&report, args.json, args.quiet),
        Err(message) => cli_error(message),
    }
}

/// Python's changed-path list: `line.strip()` for every non-empty line.
fn changed_lines(text: &str) -> Vec<String> {
    text::python_splitlines(text)
        .into_iter()
        .map(text::py_strip)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

/// Python `emit(report, as_json, quiet)`'s stdout.
pub(crate) fn emit(report: &Report, as_json: bool, quiet: bool) -> String {
    if as_json {
        let entries = |problems: &[Problem]| -> Json {
            Json::Array(
                problems
                    .iter()
                    .map(|problem| {
                        Json::Object(vec![
                            ("path".to_string(), Json::String(problem.path.clone())),
                            ("message".to_string(), Json::String(problem.message.clone())),
                        ])
                    })
                    .collect(),
            )
        };
        let payload = Json::Object(vec![
            ("ok".to_string(), Json::Bool(report.ok())),
            ("errors".to_string(), entries(&report.errors)),
            ("warnings".to_string(), entries(&report.warnings)),
            ("info".to_string(), Json::Object(report.info.clone())),
        ]);
        return format!("{}\n", json::pretty_dumps(&payload));
    }
    if quiet && report.ok() {
        return String::new();
    }
    let mut out = String::new();
    for problem in &report.errors {
        out.push_str(&format!("error   {}: {}\n", problem.path, problem.message));
    }
    for problem in &report.warnings {
        out.push_str(&format!("warning {}: {}\n", problem.path, problem.message));
    }
    if !report.info.is_empty() {
        let mut bits = Vec::new();
        for (key, value) in &report.info {
            bits.push(format!("{}={}", key, value.python_str()));
        }
        out.push_str("info    ");
        out.push_str(&bits.join(" "));
        out.push('\n');
    }
    if report.ok() {
        let suppressed = info_int(report, "baseline_suppressed_errors");
        let suppressed_warnings = info_int(report, "baseline_suppressed_warnings");
        if suppressed != 0 || suppressed_warnings != 0 {
            out.push_str(&format!(
                "crafty_check: clean under baseline ({suppressed} error(s), {suppressed_warnings} warning(s) suppressed)\n"
            ));
        } else {
            out.push_str(&format!(
                "crafty_check: clean ({} warning(s))\n",
                report.warnings.len()
            ));
        }
    } else {
        out.push_str(&format!(
            "crafty_check: {} error(s), {} warning(s)\n",
            report.errors.len(),
            report.warnings.len()
        ));
        out.push_str("Fix the errors above; CI runs the same check as a required gate.\n");
    }
    out
}

fn info_int(report: &Report, key: &str) -> i64 {
    report
        .info
        .iter()
        .find(|(name, _)| name == key)
        .and_then(|(_, value)| match value {
            Json::Int(number) => Some(*number),
            _ => None,
        })
        .unwrap_or(0)
}

fn report_outcome(report: &Report, as_json: bool, quiet: bool) -> Outcome {
    Outcome {
        exit: if report.ok() { EXIT_OK } else { EXIT_FAIL },
        stdout: emit(report, as_json, quiet),
        stderr: String::new(),
    }
}

/// Python `os.path.abspath`.
pub(crate) fn abspath(value: &str) -> PathBuf {
    if text::is_absolute(value) {
        return PathBuf::from(text::normpath(value));
    }
    let Ok(current) = std::env::current_dir() else {
        return PathBuf::from(text::normpath(value));
    };
    let joined = text::join_path(&text::path_string(&current), value);
    PathBuf::from(text::normpath(&joined))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(arguments: &[&str]) -> Vec<String> {
        arguments
            .iter()
            .map(|argument| (*argument).to_string())
            .collect()
    }

    #[test]
    fn emit_renders_python_text_and_json_shapes() {
        let mut report = Report::new();
        report.error("a.md", "boom");
        report.warn("b.md", "careful");
        report.info_set("load_sets", Json::Int(1));
        assert_eq!(
            emit(&report, false, false),
            "error   a.md: boom\nwarning b.md: careful\ninfo    load_sets=1\ncrafty_check: 1 error(s), 1 warning(s)\nFix the errors above; CI runs the same check as a required gate.\n"
        );
        let json = emit(&report, true, false);
        assert!(json.contains("\"ok\": false"));
        assert!(json.contains("\"errors\": ["));
        assert!(json.ends_with("}\n"));
        let clean = Report::new();
        assert_eq!(
            emit(&clean, false, false),
            "crafty_check: clean (0 warning(s))\n"
        );
        assert_eq!(emit(&clean, false, true), "");
    }

    #[test]
    fn mode_argument_errors_match_python() {
        let outcome = execute(&args(&["pr"]));
        assert_eq!(outcome.exit, 2);
        assert_eq!(outcome.stdout, "");
        assert_eq!(
            outcome.stderr,
            "crafty_check: `pr` mode needs --body-file\n"
        );
        let outcome = execute(&args(&["ledger"]));
        assert_eq!(outcome.exit, 2);
        assert_eq!(
            outcome.stderr,
            "crafty_check: `ledger` mode needs --report <junit.xml>\n"
        );
        let outcome = execute(&args(&["--baseline", "missing-baseline.json"]));
        assert_eq!(outcome.exit, 2);
        assert_eq!(
            outcome.stderr,
            "crafty_check: baseline missing-baseline.json does not exist\n"
        );
    }

    #[test]
    fn state_write_records_and_rechecks_the_tree() {
        let workspace = std::env::temp_dir().join(format!(
            "crafty-check-state-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(workspace.join("skill/references")).expect("create workspace");
        std::fs::write(workspace.join("AGENTS.md"), "# agents\n").expect("write AGENTS.md");
        std::fs::write(
            workspace.join("skill/SKILL.md"),
            "---\nname: x\ndescription: y\n---\n",
        )
        .expect("write skill");
        std::fs::write(workspace.join("skill/references/00.md"), "ref\n").expect("write reference");
        let root = workspace.display().to_string();
        let skill = workspace.join("skill").display().to_string();
        let written = execute(&args(&[
            "state",
            "--root",
            &root,
            "--write",
            "--skill-dir",
            &skill,
            "--skill-version",
            "9.9.9",
        ]));
        assert_eq!(written.exit, 0, "stderr: {}", written.stderr);
        assert!(written
            .stdout
            .starts_with("state written: 1 artifact(s), contract "));
        assert!(
            written.stdout.ends_with(", skill 9.9.9\n"),
            "{}",
            written.stdout
        );
        let checked = execute(&args(&["state", "--root", &root, "--skill-dir", &skill]));
        assert_eq!(checked.exit, 0, "stderr: {}", checked.stderr);
        assert!(checked.stdout.contains("crafty_check: clean"));
        let _ = std::fs::remove_dir_all(&workspace);
    }

    #[test]
    fn self_test_in_process_passes() {
        let result = self_test::run_self_test();
        assert!(result.failures.is_empty(), "{:?}", result.failures);
        assert_eq!(result.checks, 138);
    }

    #[test]
    fn invalid_config_is_a_usage_error_and_is_never_overwritten() {
        let workspace = std::env::temp_dir().join(format!(
            "crafty-check-invalid-config-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&workspace).expect("create workspace");
        let config = workspace.join(".crafty.json");
        std::fs::write(&config, "{ nope").expect("write invalid config");
        let root = workspace.display().to_string();
        let written = execute(&args(&["state", "--root", &root, "--write"]));
        assert_eq!(
            written.exit, 2,
            "stdout: {} stderr: {}",
            written.stdout, written.stderr
        );
        assert_eq!(written.stdout, "");
        assert!(
            written
                .stderr
                .starts_with("crafty_check: cannot read .crafty.json:"),
            "{}",
            written.stderr
        );
        assert_eq!(
            std::fs::read_to_string(&config).expect("config readable"),
            "{ nope"
        );
        let body = workspace.join("body.md");
        std::fs::write(&body, "Fixes #1\nSpec change: no\nEvidence: x\n").expect("write body");
        let pr = execute(&args(&[
            "pr",
            "--root",
            &root,
            "--body-file",
            &body.display().to_string(),
        ]));
        assert_eq!(pr.exit, 2, "{}", pr.stderr);
        assert!(
            pr.stderr
                .starts_with("crafty_check: cannot read .crafty.json:"),
            "{}",
            pr.stderr
        );
        let ledger = execute(&args(&[
            "ledger",
            "--root",
            &root,
            "--report",
            "report.xml",
        ]));
        assert_eq!(ledger.exit, 2, "{}", ledger.stderr);
        assert!(
            ledger
                .stderr
                .starts_with("crafty_check: cannot read .crafty.json:"),
            "{}",
            ledger.stderr
        );
        let _ = std::fs::remove_dir_all(&workspace);
    }

    #[test]
    fn blocked_writes_are_usage_errors_not_success() {
        let workspace = std::env::temp_dir().join(format!(
            "crafty-check-write-failure-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(workspace.join(".crafty.json")).expect("block the config path");
        std::fs::write(workspace.join(".crafty"), "not a directory").expect("block baseline dir");
        let root = workspace.display().to_string();
        let state = execute(&args(&["state", "--root", &root, "--write"]));
        assert_eq!(
            state.exit, 2,
            "stdout: {} stderr: {}",
            state.stdout, state.stderr
        );
        assert_eq!(state.stdout, "");
        assert!(
            state.stderr.starts_with("crafty_check: [Errno 21]"),
            "{}",
            state.stderr
        );
        let baseline_path = workspace
            .join(".crafty/baseline.json")
            .display()
            .to_string();
        let baseline = execute(&args(&[
            "--root",
            &root,
            "--write-baseline",
            &baseline_path,
        ]));
        assert_eq!(
            baseline.exit, 2,
            "stdout: {} stderr: {}",
            baseline.stdout, baseline.stderr
        );
        assert_eq!(baseline.stdout, "");
        assert!(
            baseline.stderr.starts_with("crafty_check: [Errno 17]"),
            "{}",
            baseline.stderr
        );
        let _ = std::fs::remove_dir_all(&workspace);
    }
}
