//! `crafty claim` — read-only duplicate-claim check for one pull request.
//!
//! This is the Phase D1 port of `crafty/templates/tools/claim_check.py`; the Python tool remains the
//! semantic baseline until the Phase F switch. A claim is a draft PR that names an issue; the
//! **lowest-numbered open PR** that claims it wins. The command only reads the open-PR list a host
//! CLI already printed (`gh pr list --json ...` / `tea api /repos/.../pulls?state=open`); it never
//! writes a label, comment or merge and holds no token.
//!
//! Claim detection reproduces the Python regexes without a regex dependency: closing keywords in the
//! body (`Fixes/Closes/Resolves #N`) plus any `#N` in the title. `Refs #N` is a reference, not a
//! claim. Exit codes: 0 no duplicate (or no claimed issue), 1 a smaller-numbered open PR claims the
//! same issue, 2 usage or host-list error.
//!
//! ## Known Phase D1 divergences (documented, not silent)
//!
//! The differential harness (`tests/parity_claim.rs`) runs the Python tool and this port on the same
//! PR-list fixtures and requires byte-identical exit codes, stdout and stderr. Remaining differences:
//!
//! - Usage/help program name: argparse prints `claim_check.py`; the port prints `crafty claim` with
//!   the same option table, wrapping and error wording. The harness compares the `: error:` line
//!   after that substitution.
//! - `\b`/`\d` are ASCII/Unicode-letter approximations instead of CPython's Unicode regex engine:
//!   issue numbers wider than `u64` and Unicode decimal digits (e.g. Arabic-Indic `#٥`) are not
//!   accepted. Real PR bodies and host numbers are ASCII and fit in `u64`.
//! - Invalid UTF-8 in the PR list: Python raises an uncaught `UnicodeDecodeError` traceback (exit 1);
//!   the port reports a clean `cannot read the PR list` error (exit 2). Same for a non-dict PR-list
//!   object holding e.g. a string.
//! - The Python tool prints untestable failure diagnostics differently only on `--self-test` FAIL;
//!   the PASS line and the 11 assertions are identical (`--self-test` also lives in Rust tests).

mod args;

use std::io::Read;

use serde_json::Value;

use crate::pyjson::{py_str, py_str_repr, py_truthy};
use crate::{EXIT_FAIL, EXIT_OK, EXIT_USAGE};

use args::{Args, Parsed};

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

/// Run the subcommand with the real stdin (`--prs -`).
pub fn execute(arguments: &[String]) -> Outcome {
    execute_with(arguments, &mut std::io::stdin())
}

fn execute_with<R: Read>(arguments: &[String], stdin: &mut R) -> Outcome {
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
        Ok(Parsed::Run(parsed)) => run(&parsed, stdin),
    }
}

fn run<R: Read>(args: &Args, stdin: &mut R) -> Outcome {
    if args.self_test {
        return self_test_outcome();
    }
    if args.prs.as_deref().unwrap_or("").is_empty() || args.pr.is_none() {
        return Outcome {
            exit: EXIT_USAGE,
            stdout: String::new(),
            stderr: "claim_check: `--prs` and `--pr` are required (or use --self-test)\n"
                .to_string(),
        };
    }
    let prs_path = args.prs.as_deref().unwrap_or_default();
    let text = if prs_path == "-" {
        let mut buffer = String::new();
        match stdin.read_to_string(&mut buffer) {
            Ok(_) => buffer,
            Err(error) => {
                return Outcome {
                    exit: EXIT_USAGE,
                    stdout: String::new(),
                    stderr: format!("claim_check: cannot read the PR list: {error}\n"),
                };
            }
        }
    } else {
        match std::fs::read_to_string(prs_path) {
            Ok(text) => text,
            Err(error) => {
                return Outcome {
                    exit: EXIT_USAGE,
                    stdout: String::new(),
                    stderr: format!(
                        "claim_check: cannot read the PR list: {}\n",
                        crate::pyjson::python_os_error(&error, prs_path)
                    ),
                };
            }
        }
    };
    let prs = match load_prs(&text) {
        Ok(prs) => prs,
        Err(message) => {
            return Outcome {
                exit: EXIT_USAGE,
                stdout: String::new(),
                stderr: format!("claim_check: cannot read the PR list: {message}\n"),
            };
        }
    };
    let number = args.pr.unwrap_or_default();
    let (code, lines) = duplicate_claims(&prs, number);
    let mut stdout = String::new();
    for line in &lines {
        stdout.push_str(line);
        stdout.push('\n');
    }
    Outcome {
        exit: code,
        stdout,
        stderr: String::new(),
    }
}

// --------------------------------------------------------------------------- claim detection

/// Python `str(pr.get("body") or "")`: falsy values become the empty string, other JSON values use
/// Python `str()`. Real host payloads carry strings.
fn field_text(pr: &Value, key: &str) -> String {
    match pr.get(key) {
        None => String::new(),
        Some(value) if !py_truthy(value) => String::new(),
        Some(value) => py_str(value),
    }
}

/// Python `bool(value)`: JSON truthiness exactly (empty containers are falsy).
pub(crate) fn py_boundary(character: char) -> bool {
    // CPython's `\b` uses `\w` = Unicode alphanumerics + underscore; approximating with
    // `char::is_alphanumeric` keeps non-Latin text from creating false boundaries.
    character == '_' || character.is_alphanumeric()
}

/// The closing keywords `fix(?:es|ed)?`, `close[sd]?`, `resolve[sd]?`, longest spelling first so a
/// match can be validated against the following `\s+#\d+\b`.
const CLOSING_KEYWORDS: [&str; 9] = [
    "fixes", "fixed", "fix", "closes", "closed", "close", "resolves", "resolved", "resolve",
];

fn matches_keyword_at(text: &str, position: usize, keyword: &str) -> bool {
    let Some(candidate) = text.get(position..position + keyword.len()) else {
        return false;
    };
    candidate.eq_ignore_ascii_case(keyword)
}

fn whitespace_len_at(text: &str, position: usize) -> usize {
    text[position..]
        .char_indices()
        .take_while(|(_, character)| crate::pyjson::python_isspace(*character))
        .map(|(offset, character)| offset + character.len_utf8())
        .last()
        .unwrap_or(0)
}

fn digits_run(text: &str, position: usize) -> Option<(u64, usize)> {
    let mut value: u64 = 0;
    let mut length = 0;
    for character in text[position..].chars() {
        if !character.is_ascii_digit() {
            break;
        }
        value = value
            .checked_mul(10)?
            .checked_add(character.to_digit(10).unwrap() as u64)?;
        length += 1;
    }
    (length > 0).then_some((value, length))
}

/// Python `CLOSING.findall(body)`: closing keywords in the body.
fn closing_issues(body: &str) -> Vec<u64> {
    let mut found = Vec::new();
    let boundaries: Vec<usize> = body
        .char_indices()
        .map(|(offset, _)| offset)
        .chain(std::iter::once(body.len()))
        .collect();
    for &position in &boundaries {
        let previous_is_word = body[..position]
            .chars()
            .next_back()
            .is_some_and(py_boundary);
        if previous_is_word {
            continue;
        }
        for keyword in CLOSING_KEYWORDS {
            if !matches_keyword_at(body, position, keyword) {
                continue;
            }
            let after = position + keyword.len();
            let spaces = whitespace_len_at(body, after);
            if spaces == 0 {
                continue;
            }
            let Some(_hash) = body[after + spaces..].strip_prefix('#') else {
                continue;
            };
            let digits_start = after + spaces + 1;
            let Some((number, length)) = digits_run(body, digits_start) else {
                continue;
            };
            let end = digits_start + length;
            let next_is_word = body[end..].chars().next().is_some_and(py_boundary);
            if next_is_word {
                continue;
            }
            found.push(number);
            break;
        }
    }
    found
}

/// Python `TITLE_CLAIM.findall(title)`: every `#N` in the title.
fn title_issues(title: &str) -> Vec<u64> {
    let mut found = Vec::new();
    let bytes = title.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'#' && index + 1 < bytes.len() && bytes[index + 1].is_ascii_digit() {
            if let Some((number, length)) = digits_run(title, index + 1) {
                found.push(number);
                index += 1 + length;
                continue;
            }
        }
        index += 1;
    }
    found
}

/// Issue numbers a PR claims: closing keywords in the body plus `#N` in the title.
pub(crate) fn claimed_issues(pr: &Value) -> Vec<u64> {
    let mut found = closing_issues(&field_text(pr, "body"));
    found.extend(title_issues(&field_text(pr, "title")));
    found.sort_unstable();
    found.dedup();
    found
}

/// Python `int(value)` for the `number`/`index` keys (see [`crate::pyjson::python_int`]).
pub(crate) fn pr_number(pr: &Value) -> Option<i64> {
    for key in ["number", "index"] {
        let Some(value) = pr.get(key) else {
            continue;
        };
        if value.is_null() {
            continue;
        }
        return crate::pyjson::python_int(value);
    }
    None
}

/// Python `author(pr)`: `author.login`/`author.username`, a bare string author, or `"?"`.
pub(crate) fn author(pr: &Value) -> String {
    for key in ["author", "user"] {
        let Some(value) = pr.get(key) else {
            continue;
        };
        match value {
            Value::Object(map) => {
                for login_key in ["login", "username"] {
                    if let Some(login) = map.get(login_key).filter(|item| py_truthy(item)) {
                        return py_str(login);
                    }
                }
            }
            Value::String(text) if !text.is_empty() => return text.clone(),
            _ => {}
        }
    }
    "?".to_string()
}

/// True/False when the list carries the draft flag; `None` when a summary list dropped it.
pub(crate) fn is_draft(pr: &Value) -> Option<bool> {
    let map = pr.as_object()?;
    if let Some(value) = map.get("isDraft") {
        return Some(py_truthy(value));
    }
    if let Some(value) = map.get("draft") {
        return Some(py_truthy(value));
    }
    None
}

/// Parse the host's open-PR dump: a JSON array, or an object wrapping one under a common key.
pub(crate) fn load_prs(text: &str) -> Result<Vec<Value>, String> {
    let mut data: Value = serde_json::from_str(text)
        .map_err(|error| crate::pyjson::python_json_error(&error, text))?;
    if let Value::Object(map) = &data {
        for key in ["results", "items", "data", "pulls", "issues"] {
            if let Some(Value::Array(_)) = map.get(key) {
                data = map.get(key).cloned().unwrap_or(Value::Array(Vec::new()));
                break;
            }
        }
    }
    match data {
        Value::Array(items) => Ok(items.into_iter().filter(Value::is_object).collect()),
        _ => Err("the PR list must be a JSON array (or an object holding one)".to_string()),
    }
}

/// `(code, lines)` for PR `number` against the open-PR list.
pub(crate) fn duplicate_claims(prs: &[Value], number: i64) -> (i32, Vec<String>) {
    let Some(target) = prs.iter().find(|item| pr_number(item) == Some(number)) else {
        return (
            EXIT_USAGE,
            vec![format!(
                "PR #{number} is not in the open-PR list; check the list or the number"
            )],
        );
    };
    let issues = claimed_issues(target);
    if issues.is_empty() {
        return (
            EXIT_OK,
            vec![format!(
                "PR #{number} claims no issue (no closing keyword in the body, no #N in the title): nothing to compare"
            )],
        );
    }
    let mut lines = Vec::new();
    let mut code = EXIT_OK;
    for issue in &issues {
        let mut rivals: Vec<&Value> = prs
            .iter()
            .filter(|item| {
                pr_number(item)
                    .is_some_and(|other| other < number && claimed_issues(item).contains(issue))
            })
            .collect();
        if rivals.is_empty() {
            lines.push(format!("#{issue}: no lower-numbered open PR claims it"));
            continue;
        }
        code = EXIT_FAIL;
        rivals.sort_by_key(|item| pr_number(item).unwrap_or(0));
        for rival in rivals {
            lines.push(format!(
                "conflict on #{issue}: PR #{} ({}) claims it and is lower-numbered; the lowest open PR wins",
                pr_number(rival).unwrap_or(0),
                author(rival)
            ));
        }
    }
    if is_draft(target) == Some(false) {
        lines.push(format!(
            "note: PR #{number} is not a draft; the claim convention opens a draft first"
        ));
    }
    (code, lines)
}

// --------------------------------------------------------------------------- self-test

fn self_test_outcome() -> Outcome {
    let (checks, failures) = self_test_cases();
    if failures.is_empty() {
        Outcome {
            exit: EXIT_OK,
            stdout: format!("claim_check self-test: PASS ({checks} failure checks)\n"),
            stderr: String::new(),
        }
    } else {
        let mut stdout = String::from("claim_check self-test: FAIL\n");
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

fn github(number: i64, title: &str, body: &str, login: &str, draft: bool) -> Value {
    serde_json::json!({
        "number": number,
        "title": title,
        "body": body,
        "author": {"login": login},
        "isDraft": draft,
    })
}

fn gitea(number: i64, title: &str, body: &str, user: &str, draft: bool) -> Value {
    serde_json::json!({
        "index": number,
        "title": title,
        "body": body,
        "user": {"login": user},
        "draft": draft,
    })
}

fn summary(index: i64, title: &str, author: &str) -> Value {
    serde_json::json!({"index": index, "title": title, "author": author})
}

/// The 11 assertions `claim_check.py --self-test` performs, so `cargo test` covers them without
/// Python and `--self-test` keeps its PASS line.
pub(crate) fn self_test_cases() -> (usize, Vec<String>) {
    struct SelfTest {
        checks: usize,
        failures: Vec<String>,
    }

    impl SelfTest {
        fn expect(
            &mut self,
            name: &str,
            prs: &[Value],
            number: i64,
            wanted_code: i32,
            wanted_text: &str,
        ) {
            self.checks += 1;
            let (code, lines) = duplicate_claims(prs, number);
            let text = lines.join("\n");
            if code != wanted_code || (!wanted_text.is_empty() && !text.contains(wanted_text)) {
                self.failures.push(format!(
                    "{name}: expected exit {wanted_code} and {}, got {code}: {text}",
                    py_str_repr(wanted_text)
                ));
            }
        }
    }

    let mut test = SelfTest {
        checks: 0,
        failures: Vec::new(),
    };
    test.expect(
        "lower-numbered winner",
        &[
            github(10, "Work (#5)", "", "agent", true),
            github(7, "Fix (#5)", "", "agent", true),
        ],
        10,
        EXIT_FAIL,
        "PR #7",
    );
    test.expect(
        "no rival",
        &[
            github(10, "Work (#5)", "", "agent", true),
            github(7, "Other (#8)", "", "agent", true),
        ],
        10,
        EXIT_OK,
        "no lower-numbered open PR",
    );
    test.expect(
        "refs-is-not-a-claim",
        &[
            github(10, "Work", "Refs #5", "agent", true),
            github(7, "Fix #5", "Fixes #5", "agent", true),
        ],
        10,
        EXIT_OK,
        "claims no issue",
    );
    test.expect(
        "body-closing-keyword",
        &[
            github(10, "Work", "Closes #5", "agent", true),
            github(4, "Fix #5", "Fixes #5", "agent", true),
        ],
        10,
        EXIT_FAIL,
        "PR #4",
    );
    test.expect(
        "gitea-shape",
        &[
            gitea(10, "Work (#5)", "", "agent", true),
            gitea(6, "Fix #5", "Fixes #5", "agent", true),
        ],
        10,
        EXIT_FAIL,
        "PR #6",
    );
    test.expect(
        "unknown-pr",
        &[github(10, "Work (#5)", "", "agent", true)],
        99,
        EXIT_USAGE,
        "not in the open-PR list",
    );
    test.expect(
        "higher-numbered-rival-ignored",
        &[
            github(10, "Work (#5)", "", "agent", true),
            github(12, "Fix #5", "Fixes #5", "agent", true),
        ],
        10,
        EXIT_OK,
        "no lower-numbered open PR",
    );
    test.checks += 1;
    let wrapped = load_prs(r#"{"results": [{"number": 10, "title": "x (#5)"}]}"#);
    if wrapped != Ok(vec![serde_json::json!({"number": 10, "title": "x (#5)"})]) {
        test.failures
            .push("a wrapped host dump should unwrap its rows".to_string());
    }
    test.checks += 1;
    if claimed_issues(&github(10, "#3 and #4", "Fixes #5", "agent", true)) != vec![3, 4, 5] {
        test.failures
            .push("title and body claims should be merged".to_string());
    }
    // A host summary list (tea pulls list --output json) has neither body nor a draft flag: the title
    // claim still works, no draft note is invented, and a string author renders in the conflict line.
    test.expect(
        "summary-shape-title-claim",
        &[
            summary(10, "Work (#5)", "agent"),
            summary(7, "Fix #5", "agent"),
        ],
        10,
        EXIT_FAIL,
        "PR #7 (agent)",
    );
    test.expect(
        "summary-shape-no-draft-note",
        &[summary(10, "Work (#5)", "agent")],
        10,
        EXIT_OK,
        "no lower-numbered open PR",
    );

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
    fn migrated_self_test_passes_all_eleven_checks() {
        let (checks, failures) = self_test_cases();
        assert_eq!(checks, 11);
        assert!(failures.is_empty(), "failures: {failures:?}");
        let outcome = self_test_outcome();
        assert_eq!(outcome.exit, EXIT_OK);
        assert_eq!(
            outcome.stdout,
            "claim_check self-test: PASS (11 failure checks)\n"
        );
    }

    #[test]
    fn closing_keywords_match_python_regex() {
        assert_eq!(closing_issues("Fixes #5"), vec![5]);
        assert_eq!(closing_issues("fix #5"), vec![5]);
        assert_eq!(closing_issues("FIXED\n#12"), vec![12]);
        assert_eq!(closing_issues("closes #7 and resolves #8"), vec![7, 8]);
        assert_eq!(closing_issues("Refs #5"), Vec::<u64>::new());
        assert_eq!(closing_issues("prefix#5"), Vec::<u64>::new());
        assert_eq!(closing_issues("Fixes #5abc"), Vec::<u64>::new());
        assert_eq!(closing_issues("Fixes#5"), Vec::<u64>::new());
        assert_eq!(closing_issues("Fixes  #5."), vec![5]);
        assert_eq!(closing_issues("fixeds #5"), Vec::<u64>::new());
        assert_eq!(closing_issues("正文 fixes #5"), vec![5]);
    }

    #[test]
    fn title_claims_are_every_hash_number() {
        assert_eq!(title_issues("Work (#5)"), vec![5]);
        assert_eq!(title_issues("#3 and #4"), vec![3, 4]);
        assert_eq!(title_issues("no number"), Vec::<u64>::new());
        assert_eq!(title_issues("#5a"), vec![5]);
    }

    #[test]
    fn duplicate_claims_reports_draft_note_and_multiple_issues() {
        let prs = vec![
            github(10, "#3 (#5)", "", "agent", false),
            github(4, "Fix #3", "", "rival", true),
        ];
        let (code, lines) = duplicate_claims(&prs, 10);
        assert_eq!(code, EXIT_FAIL);
        assert_eq!(
            lines,
            vec![
                "conflict on #3: PR #4 (rival) claims it and is lower-numbered; the lowest open PR wins".to_string(),
                "#5: no lower-numbered open PR claims it".to_string(),
                "note: PR #10 is not a draft; the claim convention opens a draft first".to_string(),
            ]
        );
        // Issue numbers are reported in ascending order.
        let prs = vec![github(10, "#9 (#2)", "", "agent", true)];
        let (_, lines) = duplicate_claims(&prs, 10);
        assert_eq!(
            lines,
            vec![
                "#2: no lower-numbered open PR claims it".to_string(),
                "#9: no lower-numbered open PR claims it".to_string()
            ]
        );
    }

    #[test]
    fn load_prs_accepts_wrapped_objects_and_filters_non_dicts() {
        let prs = load_prs(r#"{"pulls": [{"number": 1}, 2, null]}"#).expect("wrapped");
        assert_eq!(prs, vec![serde_json::json!({"number": 1})]);
        // Python keeps only dict rows from the array.
        assert_eq!(load_prs("[1, 2]").expect("array"), Vec::<Value>::new());
        assert!(load_prs("{\"a\": 1}").is_err());
        assert!(load_prs("nope").is_err());
    }

    #[test]
    fn python_int_number_coercion_matches_python() {
        assert_eq!(pr_number(&serde_json::json!({"number": 1.5})), Some(1));
        assert_eq!(pr_number(&serde_json::json!({"number": " 42 "})), Some(42));
        assert_eq!(pr_number(&serde_json::json!({"number": true})), Some(1));
        assert_eq!(
            pr_number(&serde_json::json!({"number": null, "index": 3})),
            Some(3)
        );
        assert_eq!(pr_number(&serde_json::json!({"number": "x"})), None);
        assert_eq!(pr_number(&serde_json::json!({})), None);
    }

    #[test]
    fn author_and_draft_match_python() {
        assert_eq!(
            author(&serde_json::json!({"author": {"login": "a"}})),
            "a".to_string()
        );
        assert_eq!(
            author(&serde_json::json!({"user": {"username": "u"}})),
            "u".to_string()
        );
        assert_eq!(
            author(&serde_json::json!({"author": "plain"})),
            "plain".to_string()
        );
        assert_eq!(author(&serde_json::json!({})), "?".to_string());
        assert_eq!(
            is_draft(&serde_json::json!({"isDraft": false})),
            Some(false)
        );
        assert_eq!(is_draft(&serde_json::json!({"draft": 1})), Some(true));
        assert_eq!(is_draft(&serde_json::json!({"title": "x"})), None);
    }

    #[test]
    fn cli_reads_a_file_and_prints_lines() {
        let directory = std::env::temp_dir().join(format!("crafty-claim-{}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("create directory");
        let path = directory.join("prs.json");
        std::fs::write(
            &path,
            r#"[{"number": 10, "title": "Work (#5)"},
                {"number": 7, "title": "Fix (#5)"}]"#,
        )
        .expect("write fixture");
        let outcome = execute(&args(&["--prs", &path.display().to_string(), "--pr", "10"]));
        assert_eq!(outcome.exit, EXIT_FAIL);
        assert_eq!(
            outcome.stdout,
            "conflict on #5: PR #7 (?) claims it and is lower-numbered; the lowest open PR wins\n"
        );
        assert_eq!(outcome.stderr, "");
        std::fs::remove_dir_all(&directory).ok();
    }

    #[test]
    fn stdin_and_missing_arguments() {
        let mut stdin = std::io::Cursor::new(r#"[{"number": 10, "title": "Work (#5)"}]"#);
        let outcome = execute_with(&args(&["--prs", "-", "--pr", "10"]), &mut stdin);
        assert_eq!(outcome.exit, EXIT_OK);
        assert_eq!(outcome.stdout, "#5: no lower-numbered open PR claims it\n");
        let outcome = execute_with(&args(&["--prs", "-"]), &mut std::io::Cursor::new(""));
        assert_eq!(outcome.exit, EXIT_USAGE);
        assert_eq!(
            outcome.stderr,
            "claim_check: `--prs` and `--pr` are required (or use --self-test)\n"
        );
        let outcome = execute_with(
            &args(&["--prs", "/no/such/list.json", "--pr", "10"]),
            &mut std::io::Cursor::new(""),
        );
        assert_eq!(outcome.exit, EXIT_USAGE);
        assert_eq!(
            outcome.stderr,
            "claim_check: cannot read the PR list: [Errno 2] No such file or directory: '/no/such/list.json'\n"
        );
    }
}
