//! `crafty history` — enforce the branch-topology contract for a pull request.
//!
//! This is the Phase D1 port of `crafty/templates/tools/check_pr_history.py`; the Python tool remains
//! the semantic baseline until the Phase F switch. A PR branch forks from the default branch and
//! synchronises with it by **rebase**; it never merges another branch into itself. A dependent PR may
//! target its parent branch temporarily and declares ``Stacked on #N`` in the PR body. The check is
//! read-only and runs `git` subprocesses; exit codes: 0 clean, 1 topology violation, 2 usage error.
//!
//! ## Known Phase D1 divergences (documented, not silent)
//!
//! The differential harness (`tests/parity_history.rs`) builds the same git repositories for the
//! Python tool and this port and requires byte-identical exit codes/stdout/stderr, including the
//! 12-hex SHA prefixes and the exact rejection wording. Remaining differences:
//!
//! - Usage/help program name: argparse prints `check_pr_history.py`; the port prints
//!   `crafty history` with the same option table, wrapping and error wording. The harness compares
//!   the `: error:` line after that substitution.
//! - Fenced-code stripping and `Stacked on #N` detection are hand-written scanners instead of
//!   CPython's regex engine. They match the baseline for realistic PR bodies (fenced `Stacked on`
//!   declarations are ignored, `#0` is rejected, case is ignored, a `-`/`*` bullet is accepted);
//!   only exotic differences remain: Unicode decimal digits, and `\s*$` consuming blank lines after
//!   a closing fence (which cannot change whether a declaration is found).
//! - Missing `git` executable or an invalid UTF-8 git output: Python raises an uncaught traceback;
//!   the port reports the command failure as a check error (still exit 1) or empty output.
//! - A `.crafty.json` whose shape is not `{"hosting": {...}}` makes Python raise `AttributeError`;
//!   the port falls back to `main` instead of crashing.
//! - The Python tool prints untestable failure diagnostics differently only on `--self-test` FAIL;
//!   the PASS line and the 8 topology assertions are identical (`--self-test` also lives in Rust
//!   tests, which build the same temporary repository).

mod args;

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

use crate::pyjson::py_str_repr;
use crate::{EXIT_FAIL, EXIT_OK, EXIT_USAGE};

use args::{Args, Parsed};

const DEFAULT_BRANCH: &str = "main";

/// A failing `git` invocation with the Python tool's message shape
/// (`git <args>: <last stderr line>`).
#[derive(Debug)]
pub(crate) struct GitError(pub String);

impl std::fmt::Display for GitError {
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

pub fn execute(arguments: &[String]) -> Outcome {
    match args::parse_args(arguments) {
        Err(error) => Outcome {
            exit: EXIT_USAGE,
            stdout: String::new(),
            stderr: error.stderr(),
        },
        Ok(Parsed::Help(text)) => Outcome {
            exit: EXIT_OK,
            stdout: text,
            stderr: String::new(),
        },
        Ok(Parsed::Run(parsed)) => run(&parsed),
    }
}

fn run(args: &Args) -> Outcome {
    if args.self_test {
        return self_test_outcome();
    }
    if args.base.as_deref().unwrap_or("").is_empty()
        || args.head.as_deref().unwrap_or("").is_empty()
    {
        return Outcome {
            exit: EXIT_USAGE,
            stdout: String::new(),
            stderr: format!(
                "{}crafty history: error: --base and --head are required\n",
                args::MAIN_USAGE
            ),
        };
    }
    let root = crate::pyjson::absolute_path(Path::new(&args.root));
    let default_tip = if args.default_tip.is_empty() {
        None
    } else {
        Some(args.default_tip.as_str())
    };
    let errors = check(
        &root,
        args.base.as_deref().unwrap_or_default(),
        args.head.as_deref().unwrap_or_default(),
        &args.base_ref,
        &read_body(args.body_file.as_deref()),
        default_tip,
    );
    if errors.is_empty() {
        Outcome {
            exit: EXIT_OK,
            stdout: "check_pr_history: PASS (rebase-only branch topology)\n".to_string(),
            stderr: String::new(),
        }
    } else {
        let mut stdout = String::from("check_pr_history: FAIL\n");
        for error in errors {
            stdout.push_str("  - ");
            stdout.push_str(&error);
            stdout.push('\n');
        }
        Outcome {
            exit: EXIT_FAIL,
            stdout,
            stderr: String::new(),
        }
    }
}

// --------------------------------------------------------------------------- git helpers

/// `subprocess.run(["git", *args], cwd=root, text=True, capture_output=True)`; on a nonzero exit
/// with `check`, raise the Python tool's `GitError`.
fn git(root: &Path, args: &[&str], check: bool) -> Result<String, GitError> {
    let output = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .map_err(|error| GitError(format!("git {}: {error}", args.join(" "))))?;
    if !output.status.success() {
        if !check {
            return Ok(String::new());
        }
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        let source = if stderr.is_empty() { &stdout } else { &stderr };
        let stripped = crate::pyjson::python_strip(source);
        let detail = stripped
            .split('\n')
            .map(|line| line.trim_end_matches('\r'))
            .next_back()
            .unwrap_or("failed");
        let detail = if stripped.is_empty() {
            "failed"
        } else {
            detail
        };
        return Err(GitError(format!("git {}: {detail}", args.join(" "))));
    }
    Ok(crate::pyjson::python_strip(&String::from_utf8_lossy(&output.stdout)).to_string())
}

fn is_ancestor(root: &Path, ancestor: &str, descendant: &str) -> bool {
    Command::new("git")
        .args(["merge-base", "--is-ancestor", ancestor, descendant])
        .current_dir(root)
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

fn default_branch(root: &Path) -> String {
    let path = root.join(".crafty.json");
    let Ok(text) = std::fs::read_to_string(path) else {
        return DEFAULT_BRANCH.to_string();
    };
    let Ok(config) = serde_json::from_str::<Value>(&text) else {
        return DEFAULT_BRANCH.to_string();
    };
    let Some(hosting) = config.get("hosting") else {
        return DEFAULT_BRANCH.to_string();
    };
    let Some(branch) = hosting.get("default_branch") else {
        return DEFAULT_BRANCH.to_string();
    };
    if crate::pyjson::py_truthy(branch) {
        crate::pyjson::py_str(branch)
    } else {
        DEFAULT_BRANCH.to_string()
    }
}

fn read_body(path: Option<&str>) -> String {
    let Some(path) = path else {
        return String::new();
    };
    match std::fs::read(path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(_) => String::new(),
    }
}

fn resolve_default_tip(root: &Path, branch: &str) -> Option<String> {
    let candidates = [
        format!("refs/remotes/origin/{branch}"),
        format!("origin/{branch}"),
        format!("refs/heads/{branch}"),
        branch.to_string(),
    ];
    for reference in candidates {
        let query = format!("{reference}^{{commit}}");
        let sha = git(root, &["rev-parse", "--verify", &query], false).unwrap_or_default();
        if !sha.is_empty() {
            return Some(sha);
        }
    }
    None
}

// --------------------------------------------------------------------------- fences / stacked

/// Python `str.startswith(fence)` at a line start: return the three-character fence marker.
fn fence_marker(line: &str) -> Option<&'static str> {
    if line.starts_with("```") {
        Some("```")
    } else if line.starts_with("~~~") {
        Some("~~~")
    } else {
        None
    }
}

fn line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (offset, character) in text.char_indices() {
        if character == '\n' {
            starts.push(offset + 1);
        }
    }
    starts
}

/// Python `FENCE_RE.sub("\n", body)`: ignore declarations that live inside a fenced code block.
///
/// The baseline pattern is `(?ms)^(```|~~~)[^\n]*\n.*?^\1\s*$`; the scanner keeps the same
/// line-oriented semantics (only closed, same-marker fences are removed).
pub(crate) fn strip_fences(body: &str) -> String {
    let starts = line_starts(body);
    let mut out = String::new();
    let mut cursor = 0usize;
    let mut index = 0usize;
    while index < starts.len() {
        let open = starts[index];
        if open < cursor {
            index += 1;
            continue;
        }
        let Some(marker) = fence_marker(&body[open..]) else {
            index += 1;
            continue;
        };
        let Some(relative_end) = body[open..].find('\n') else {
            break;
        };
        let content_start = open + relative_end + 1;
        // Find the first later line that consists of the same fence marker plus whitespace.
        let mut close = None;
        for &start in starts.iter().filter(|start| **start >= content_start) {
            let line = &body[start..];
            if let Some(rest) = line.strip_prefix(marker) {
                let rest = match rest.find('\n') {
                    Some(end) => &rest[..end],
                    None => rest,
                };
                if rest.chars().all(crate::pyjson::python_isspace) {
                    close = Some(start);
                    break;
                }
            }
        }
        let Some(close) = close else {
            // Python's engine keeps searching after an unclosed fence; later fences may close.
            index += 1;
            continue;
        };
        out.push_str(&body[cursor..open]);
        out.push('\n');
        cursor = close + marker.len();
        // Python's `\s*$` consumes trailing whitespace on the closing line; the following blank
        // lines are whitespace too, but skipping them cannot change a `Stacked on #N` search.
        while let Some(character) = body[cursor..].chars().next() {
            if character == '\n' {
                break;
            }
            if !crate::pyjson::python_isspace(character) {
                break;
            }
            cursor += character.len_utf8();
        }
        index = starts.partition_point(|start| *start < cursor);
    }
    out.push_str(&body[cursor..]);
    out
}

fn is_word_char(character: char) -> bool {
    character == '_' || character.is_alphanumeric()
}

/// Python `STACKED_RE.search`: `(?im)^\s*(?:[-*]\s*)?Stacked on #([1-9]\d*)\b`.
pub(crate) fn stacked_on(body: &str) -> bool {
    const NEEDLE: &str = "Stacked on #";
    for start in line_starts(body) {
        let mut position = start;
        // `^\s*` (Python whitespace includes newlines, so this may cross blank lines).
        while position < body.len() {
            let character = body[position..].chars().next().expect("in bounds");
            if !crate::pyjson::python_isspace(character) {
                break;
            }
            position += character.len_utf8();
        }
        if let Some(character) = body[position..].chars().next() {
            if character == '-' || character == '*' {
                position += 1;
                while position < body.len() {
                    let character = body[position..].chars().next().expect("in bounds");
                    if !crate::pyjson::python_isspace(character) {
                        break;
                    }
                    position += character.len_utf8();
                }
            }
        }
        let Some(candidate) = body.get(position..position + NEEDLE.len()) else {
            continue;
        };
        if !candidate.eq_ignore_ascii_case(NEEDLE) {
            continue;
        }
        let digits_start = position + NEEDLE.len();
        let Some(first) = body[digits_start..].chars().next() else {
            continue;
        };
        if !('1'..='9').contains(&first) {
            continue;
        }
        let mut end = digits_start + 1;
        while let Some(character) = body[end..].chars().next() {
            if !character.is_ascii_digit() {
                break;
            }
            end += 1;
        }
        let boundary = body[end..]
            .chars()
            .next()
            .map(|character| !is_word_char(character))
            .unwrap_or(true);
        if boundary {
            return true;
        }
    }
    false
}

// --------------------------------------------------------------------------- topology checks

pub(crate) fn history_errors(
    root: &Path,
    base: &str,
    head: &str,
    default_tip: Option<&str>,
) -> (Vec<String>, Option<String>) {
    let mut errors: Vec<String> = Vec::new();
    for (label, sha) in [("base", base), ("head", head)] {
        if sha.is_empty() {
            errors.push(format!("the {label} commit SHA is empty"));
        } else if sha.chars().all(|character| character == '0') {
            errors.push(format!(
                "the {label} commit is the all-zero placeholder (the PR is not materialised yet)"
            ));
        } else {
            let query = format!("{sha}^{{commit}}");
            let resolved = git(root, &["rev-parse", "--verify", &query], false).unwrap_or_default();
            if resolved.is_empty() {
                let short: String = sha.chars().take(12).collect();
                errors.push(format!(
                    "the {label} commit {short} is not available in this checkout (fetch depth?)"
                ));
            }
        }
    }
    if !errors.is_empty() {
        return (errors, None);
    }
    let merge_base = match git(root, &["merge-base", base, head], true) {
        Ok(value) => value,
        Err(error) => {
            return (
                vec![format!(
                    "cannot find a merge base between base and head (unrelated histories?): {error}"
                )],
                None,
            );
        }
    };
    let branch = default_branch(root);
    let range = format!("{merge_base}..{head}");
    let merges = match git(root, &["rev-list", "--merges", "--parents", &range], true) {
        Ok(value) => value,
        Err(error) => return (vec![error.0], Some(merge_base)),
    };
    for line in merges.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 2 {
            continue;
        }
        let sha = parts[0];
        // A merge commit that already landed on the default branch (or on the PR's base branch) is
        // inherited history, not a branch-internal merge. Rebasing a stacked child onto the default
        // branch legitimately brings those commits into its ancestry.
        let inherited = [default_tip, Some(base)]
            .into_iter()
            .flatten()
            .any(|reference| is_ancestor(root, sha, reference));
        if inherited {
            continue;
        }
        let short: String = sha.chars().take(12).collect();
        errors.push(format!(
            "merge commit {short} is inside the PR branch history; feature branches are rebase-only — sync with `git rebase origin/{branch}` and do not merge {branch} or another feature branch into yours"
        ));
    }
    (errors, Some(merge_base))
}

pub(crate) fn check(
    root: &Path,
    base: &str,
    head: &str,
    base_ref: &str,
    body: &str,
    default_tip: Option<&str>,
) -> Vec<String> {
    let mut errors: Vec<String> = Vec::new();
    let branch = default_branch(root);
    // An empty payload must not silently disable the base rule.
    let actual_ref = if base_ref.is_empty() {
        branch.clone()
    } else {
        base_ref.to_string()
    };
    if actual_ref != branch && !stacked_on(&strip_fences(body)) {
        errors.push(format!(
            "PR base is {}, expected {}; a PR may target another branch only when its body declares `Stacked on #N` (rebase it onto {} before merging)",
            py_str_repr(&actual_ref),
            py_str_repr(&branch),
            py_str_repr(&branch)
        ));
    }
    let tip = default_tip
        .map(str::to_string)
        .or_else(|| resolve_default_tip(root, &branch));
    let range = format!("{base}..{head}");
    if tip.is_none()
        && !git(root, &["rev-list", "--merges", "--parents", &range], false)
            .unwrap_or_default()
            .is_empty()
    {
        errors.push(format!(
            "cannot resolve the {} tip (fetch it: git fetch origin {})",
            py_str_repr(&branch),
            branch
        ));
    }
    let (history, _) = history_errors(root, base, head, tip.as_deref());
    errors.extend(history);
    errors
}

// --------------------------------------------------------------------------- self-test

fn self_test_outcome() -> Outcome {
    let (checks, failures) = self_test_cases();
    if failures.is_empty() {
        Outcome {
            exit: EXIT_OK,
            stdout: format!("check_pr_history self-test: PASS ({checks} checks)\n"),
            stderr: String::new(),
        }
    } else {
        let mut stdout = String::from("check_pr_history self-test: FAIL\n");
        for failure in failures {
            stdout.push_str("  - ");
            stdout.push_str(&failure);
            stdout.push('\n');
        }
        Outcome {
            exit: EXIT_FAIL,
            stdout,
            stderr: String::new(),
        }
    }
}

struct Scratch {
    directory: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let counter = COUNTER.fetch_add(1, Ordering::SeqCst);
        let directory = std::env::temp_dir().join(format!(
            "crafty-history-selftest-{}-{counter}",
            std::process::id()
        ));
        std::fs::create_dir_all(&directory).expect("create self-test directory");
        Scratch { directory }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

/// The 8 topology assertions `check_pr_history.py --self-test` performs, so `cargo test` covers
/// them without Python and `--self-test` keeps its PASS line.
pub(crate) fn self_test_cases() -> (usize, Vec<String>) {
    struct SelfTest {
        checks: usize,
        failures: Vec<String>,
    }

    impl SelfTest {
        fn record(&mut self, name: &str, ok: bool, detail: &str) {
            self.checks += 1;
            if !ok {
                self.failures.push(format!("{name}: {detail}"));
            }
        }
    }

    let mut test = SelfTest {
        checks: 0,
        failures: Vec::new(),
    };
    let scratch = Scratch::new();
    let repo = scratch.directory.join("repo");
    std::fs::create_dir_all(&repo).expect("create repo");
    let setup = || -> Result<(), GitError> {
        let root = repo.as_path();
        git(root, &["init", "-q", "-b", "main"], true)?;
        git(
            root,
            &["config", "user.email", "self-test@example.invalid"],
            true,
        )?;
        git(root, &["config", "user.name", "self-test"], true)?;
        std::fs::write(root.join("file.txt"), "one\n").expect("write base file");
        git(root, &["add", "file.txt"], true)?;
        git(root, &["commit", "-q", "-m", "base"], true)?;
        Ok(())
    };
    if let Err(error) = setup() {
        return (0, vec![format!("self-test setup: {error}")]);
    }
    let git_out = |args: &[&str]| git(&repo, args, true).unwrap_or_default();

    let base = git_out(&["rev-parse", "HEAD"]);
    git_out(&["checkout", "-q", "-b", "feature"]);
    let feature_path = repo.join("feature.txt");
    for text in ["two", "three"] {
        let mut contents = std::fs::read_to_string(&feature_path).unwrap_or_default();
        contents.push_str(text);
        contents.push('\n');
        std::fs::write(&feature_path, contents).expect("write feature file");
        git_out(&["add", "feature.txt"]);
        git_out(&["commit", "-q", "-m", text]);
    }
    let head = git_out(&["rev-parse", "HEAD"]);
    let clean = check(&repo, &base, &head, "main", "", None);
    test.record("clean-rebase-only", clean.is_empty(), &clean.join(", "));
    let clean = check(&repo, &base, &head, "", "", None);
    test.record("clean-base-main-missing-ref", clean.is_empty(), "");

    git_out(&["checkout", "-q", "-b", "merged", &base]);
    std::fs::write(repo.join("merged.txt"), "merged\n").expect("write merged file");
    git_out(&["add", "merged.txt"]);
    git_out(&["commit", "-q", "-m", "merged work"]);
    let merged_head = git_out(&["rev-parse", "HEAD"]);
    git_out(&[
        "merge",
        "-q",
        "--no-ff",
        "feature",
        "-m",
        "merge feature into merged",
    ]);
    let polluted = git_out(&["rev-parse", "HEAD"]);
    let errors = check(&repo, &merged_head, &polluted, "main", "", None);
    test.record(
        "merge-commit-in-feature-rejected",
        !errors.is_empty() && errors[0].contains("merge commit"),
        &errors.join(", "),
    );

    let errors = check(&repo, &base, &head, "release/1.x", "", None);
    test.record("non-default-base-rejected", !errors.is_empty(), "");
    let errors = check(&repo, &base, &head, "release/1.x", "Stacked on #12", None);
    test.record("stacked-base-allowed", errors.is_empty(), "");

    // A stacked child rebased onto the default branch legitimately carries the default branch's
    // merge commits in its ancestry; those are inherited history, not branch-internal merges.
    git_out(&["checkout", "-q", "-b", "parent", &base]);
    std::fs::write(repo.join("parent.txt"), "parent\n").expect("write parent file");
    git_out(&["add", "parent.txt"]);
    git_out(&["commit", "-q", "-m", "parent work"]);
    let parent = git_out(&["rev-parse", "HEAD"]);
    git_out(&["checkout", "-q", "-b", "child", &parent]);
    std::fs::write(repo.join("child.txt"), "child\n").expect("write child file");
    git_out(&["add", "child.txt"]);
    git_out(&["commit", "-q", "-m", "child work"]);
    git_out(&["checkout", "-q", "-b", "side", &base]);
    std::fs::write(repo.join("side.txt"), "side\n").expect("write side file");
    git_out(&["add", "side.txt"]);
    git_out(&["commit", "-q", "-m", "side work"]);
    git_out(&["checkout", "-q", "main"]);
    git_out(&[
        "merge",
        "-q",
        "--no-ff",
        "side",
        "-m",
        "Merge pull request #99",
    ]);
    git_out(&["checkout", "-q", "child"]);
    git_out(&["rebase", "-q", "main"]);
    let rebased = git_out(&["rev-parse", "HEAD"]);
    let errors = check(&repo, &parent, &rebased, "parent", "Stacked on #12", None);
    test.record(
        "stacked-rebase-over-default-merge-allowed",
        errors.is_empty(),
        &errors.join(", "),
    );

    let fenced = "```\nStacked on #12\n```";
    let errors = check(&repo, &base, &head, "release/1.x", fenced, None);
    test.record("stacked-in-code-fence-rejected", !errors.is_empty(), "");
    let errors = check(&repo, &base, &head, "release/1.x", "Stacked on #0", None);
    test.record("stacked-zero-rejected", !errors.is_empty(), "");

    (test.checks, test.failures)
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
    fn migrated_self_test_passes_all_eight_checks() {
        let (checks, failures) = self_test_cases();
        assert_eq!(checks, 8);
        assert!(failures.is_empty(), "failures: {failures:?}");
        let outcome = self_test_outcome();
        assert_eq!(outcome.exit, EXIT_OK);
        assert_eq!(
            outcome.stdout,
            "check_pr_history self-test: PASS (8 checks)\n"
        );
    }

    #[test]
    fn stacked_on_scanner_matches_python_regex() {
        assert!(stacked_on("Stacked on #12"));
        assert!(stacked_on("body\n\nStacked on #1\nmore"));
        assert!(stacked_on("- Stacked on #12"));
        assert!(stacked_on("* Stacked on #12"));
        assert!(stacked_on("stacked ON #7"));
        assert!(!stacked_on("Stacked on #0"));
        assert!(!stacked_on("Stacked on #x"));
        assert!(!stacked_on("Stacked on #12x"));
        assert!(!stacked_on("Refs #12"));
        assert!(stacked_on("prefix\n   Stacked on #99 "));
        assert!(!stacked_on("Not Stacked on #12"));
    }

    #[test]
    fn fence_stripping_matches_python() {
        assert_eq!(
            strip_fences("a\n```\nStacked on #12\n```\nb\n"),
            "a\n\n\nb\n"
        );
        assert_eq!(strip_fences("~~~\nStacked on #12\n~~~"), "\n");
        // An unclosed fence is left alone (the Python pattern requires a closing fence).
        assert_eq!(strip_fences("```\nStacked on #12"), "```\nStacked on #12");
        // A closing fence of the other marker does not close the block.
        assert_eq!(
            strip_fences("```\nStacked on #12\n~~~\n"),
            "```\nStacked on #12\n~~~\n"
        );
        assert!(!stacked_on(&strip_fences("```\nStacked on #12\n```")));
        assert!(stacked_on(&strip_fences("```\ncode\n```\nStacked on #12")));
    }

    #[test]
    fn absolute_paths_match_python_abspath() {
        let current = std::env::current_dir().expect("cwd");
        assert_eq!(crate::pyjson::absolute_path(Path::new(".")), current);
        assert_eq!(
            crate::pyjson::absolute_path(Path::new("sub/../file")),
            current.join("file")
        );
        assert_eq!(
            crate::pyjson::absolute_path(Path::new("/tmp/x")),
            PathBuf::from("/tmp/x")
        );
    }

    #[test]
    fn default_branch_reads_crafty_config() {
        let scratch = Scratch::new();
        assert_eq!(default_branch(&scratch.directory), "main");
        std::fs::write(
            scratch.directory.join(".crafty.json"),
            r#"{"hosting": {"default_branch": "trunk"}}"#,
        )
        .expect("write config");
        assert_eq!(default_branch(&scratch.directory), "trunk");
        std::fs::write(
            scratch.directory.join(".crafty.json"),
            r#"{"hosting": {"default_branch": ""}}"#,
        )
        .expect("write config");
        assert_eq!(default_branch(&scratch.directory), "main");
        std::fs::write(scratch.directory.join(".crafty.json"), "not json").expect("write config");
        assert_eq!(default_branch(&scratch.directory), "main");
    }

    #[test]
    fn missing_sha_flags_are_usage_errors() {
        let outcome = execute(&args(&["--base", "a"]));
        assert_eq!(outcome.exit, EXIT_USAGE);
        assert!(outcome.stderr.starts_with("usage: crafty history"));
        assert!(outcome
            .stderr
            .ends_with("crafty history: error: --base and --head are required\n"));
        let outcome = execute(&args(&["--self-test"]));
        assert_eq!(outcome.exit, EXIT_OK);
        assert_eq!(
            outcome.stdout,
            "check_pr_history self-test: PASS (8 checks)\n"
        );
    }
}
