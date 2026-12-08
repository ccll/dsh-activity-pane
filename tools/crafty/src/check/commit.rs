//! `crafty check commit` — the commit-subject and PR-title contract.
//!
//! A crafty-generated project's merge history is its PR titles (one merge commit per PR, the PR
//! title becomes the merge subject) and the branch commits it keeps, so the project's language
//! contract applies to both. This mode checks the commits in `<base>..<head>` and, with `--title`,
//! the PR title itself:
//!
//! - every non-merge commit subject is a Conventional Commit with English tokens:
//!   `type(scope): summary` (`scope` optional, `!` marks a breaking change);
//! - the summary is written in the project language (`language.business` in `.crafty.json`; an
//!   English-first project requires a Latin-letter summary, a Chinese-first project requires a CJK
//!   summary; `--language any` disables the language rule);
//! - the PR title carries the same summary language (it needs no type prefix).
//!
//! Exempt, and counted as `exempt_commits`: merge commits (`--no-merges` already drops them), a
//! subject produced by `git revert`, and host automation authors (`[bot]`, dependabot, renovate) —
//! their messages are not written by the project's agents.
//!
//! Merge commits are excluded from the range, and `revert` subjects are exempt, because the host
//! writes them, not the author. Everything else is a failure with a way out (rewrite the subject;
//! the branch is rebase-only, so the history is the author's).
//!
//! The mode has no Python counterpart: `crafty check`'s `repo`/`pr`/`state`/`ledger` modes are the
//! ported contract, this one is a 3.3.0 addition.

use std::path::Path;
use std::process::Command;

use serde_json::Value;

use super::config;
use super::json::Json;
use super::Report;

/// The language rule: the script a commit summary (and the PR title) must contain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Language {
    /// No language rule (`--language any`, or a project without `language.business`).
    Any,
    Chinese,
    English,
}

/// `--language` override or the recorded `.crafty.json` `language.business`.
fn resolve_language(argument: Option<&str>, cfg: Option<&Value>) -> Result<Language, String> {
    let configured = project_language(cfg);
    let value = match argument.map(str::trim).filter(|value| !value.is_empty()) {
        Some(value) => value.to_lowercase(),
        None => configured.clone().unwrap_or_default(),
    };
    match value.as_str() {
        "" | "any" => Ok(Language::Any),
        "zh" => Ok(Language::Chinese),
        "en" => Ok(Language::English),
        "project" => match configured.as_deref() {
            Some("zh") => Ok(Language::Chinese),
            Some("en") => Ok(Language::English),
            _ => Ok(Language::Any),
        },
        other => Err(format!(
            "unknown --language {other:?}: use `project`, `zh`, `en` or `any`"
        )),
    }
}

/// `.crafty.json` `language.business` (`zh`/`en`; any other recorded language leaves the rule off).
fn project_language(cfg: Option<&Value>) -> Option<String> {
    let language = config::get(cfg, "language")?;
    let business = language.get("business")?.as_str()?.trim().to_lowercase();
    if business.is_empty() {
        None
    } else {
        Some(business)
    }
}

/// `.crafty.json` `hosting.default_branch`, defaulting to `main` like the templates do.
fn default_branch(cfg: Option<&Value>) -> String {
    config::get(cfg, "hosting")
        .and_then(|hosting| hosting.get("default_branch"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|branch| !branch.is_empty())
        .unwrap_or("main")
        .to_string()
}

/// Run one `git` command in `root`; a non-zero exit is a mode-level error (the caller prints it as
/// `crafty_check: <message>`, exit 2 — the same shape the other modes use for setup problems).
fn git(root: &Path, arguments: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .args(arguments)
        .current_dir(root)
        .output()
        .map_err(|error| format!("cannot run git {}: {error}", arguments.join(" ")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let detail = if stderr.is_empty() {
            String::new()
        } else {
            format!(": {stderr}")
        };
        return Err(format!("git {} failed{detail}", arguments.join(" ")));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Resolve a revision to a full commit id (fail closed: an unknown `--base`/`--head` is an error,
/// never an empty range that reports clean).
fn resolve_commit(root: &Path, revision: &str) -> Result<String, String> {
    if revision.starts_with('-') {
        return Err(format!(
            "refusing a revision that starts with `-`: {revision:?}"
        ));
    }
    let output = git(
        root,
        &["rev-parse", "--verify", &format!("{revision}^{{commit}}")],
    )?;
    Ok(output.trim().to_string())
}

/// The PR range's base when `--base` is absent: the merge base of the default branch and `--head`.
fn merge_base(root: &Path, base: &str, head: &str) -> Result<String, String> {
    let output = git(root, &["merge-base", base, head])?;
    let value = output.trim().to_string();
    if value.is_empty() {
        return Err(format!("`{base}` and `{head}` share no merge base"));
    }
    Ok(value)
}

fn default_base(root: &Path, cfg: Option<&Value>, head: &str) -> Result<String, String> {
    let branch = default_branch(cfg);
    let mut problems = Vec::new();
    for candidate in [format!("origin/{branch}"), branch.clone()] {
        if resolve_commit(root, &candidate).is_err() {
            problems.push(format!("`{candidate}` is not a fetched commit"));
            continue;
        }
        match merge_base(root, &candidate, head) {
            Ok(base) => return Ok(base),
            Err(error) => problems.push(error),
        }
    }
    Err(format!(
        "cannot find the default branch `{branch}` to compute the range ({}): pass --base, or fetch it (`git fetch origin {branch}`) and retry",
        problems.join("; ")
    ))
}

/// The commits in `<base>..<head>`, oldest first, merge commits dropped.
fn commit_hashes(root: &Path, base: &str, head: &str) -> Result<Vec<String>, String> {
    let range = format!("{base}..{head}");
    let output = git(root, &["rev-list", "--no-merges", "--reverse", &range])?;
    Ok(output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect())
}

/// `author name`, `author email` and the subject of one commit.
fn commit_fields(root: &Path, sha: &str) -> Result<(String, String, String), String> {
    let output = git(
        root,
        &["show", "--no-patch", "--format=%an%x00%ae%x00%s", sha],
    )?;
    let mut fields = output.trim_end_matches(['\n', '\r']).split('\u{0}');
    let author = fields.next().unwrap_or_default().to_string();
    let email = fields.next().unwrap_or_default().to_string();
    let subject = fields.next().unwrap_or_default().to_string();
    Ok((author, email, subject))
}

/// A short display id for `commit:<sha>` and the info entries.
fn short(sha: &str) -> String {
    sha.chars().take(8).collect()
}

/// Why a commit does not need a language/conventional check (host-written or automated message).
fn exemption(subject: &str, author: &str, email: &str) -> Option<&'static str> {
    let subject = subject.trim_start();
    if subject.starts_with("Revert ") || subject.starts_with("Revert:") {
        return Some("git revert subject");
    }
    if subject.starts_with("Merge ") {
        return Some("merge commit");
    }
    let author = author.to_lowercase();
    let email = email.to_lowercase();
    if author.ends_with("[bot]")
        || email.ends_with("[bot]")
        || author.contains("dependabot")
        || email.contains("dependabot")
        || author.contains("renovate")
        || email.contains("renovate")
    {
        return Some("host automation author");
    }
    None
}

/// Conventional-commit parsing: `type(scope): summary` with an optional `!`. Returns the summary
/// when the shape holds; the type/scope tokens are English, so the parser only accepts ASCII.
fn conventional_summary(subject: &str) -> Option<&str> {
    let subject = subject.trim();
    let (prefix, rest) = subject.split_once(':')?;
    if !rest.starts_with(' ') {
        return None;
    }
    let summary = rest.trim();
    if summary.is_empty() {
        return None;
    }
    let mut characters = prefix.chars();
    let first = characters.next()?;
    if !first.is_ascii_lowercase() {
        return None;
    }
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum State {
        Type,
        Scope,
        Done,
    }
    let mut state = State::Type;
    let mut scope_length = 0usize;
    let mut breaking = false;
    for character in characters {
        match state {
            State::Type => match character {
                '(' => state = State::Scope,
                '!' => {
                    breaking = true;
                    state = State::Done;
                }
                c if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' => {}
                _ => return None,
            },
            State::Scope => match character {
                ')' => {
                    if scope_length == 0 {
                        return None;
                    }
                    state = State::Done;
                }
                c if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '-') => {
                    scope_length += 1;
                }
                _ => return None,
            },
            State::Done => {
                if character == '!' && !breaking {
                    breaking = true;
                    continue;
                }
                return None;
            }
        }
    }
    if state == State::Scope {
        return None;
    }
    Some(summary)
}

fn has_cjk(text: &str) -> bool {
    text.chars().any(|character| {
        let code = character as u32;
        (0x3400..=0x4dbf).contains(&code)
            || (0x4e00..=0x9fff).contains(&code)
            || (0xf900..=0xfaff).contains(&code)
    })
}

fn has_latin_letter(text: &str) -> bool {
    text.chars()
        .any(|character| character.is_ascii_alphabetic())
}

fn language_ok(language: Language, text: &str) -> bool {
    match language {
        Language::Any => true,
        Language::Chinese => has_cjk(text),
        Language::English => has_latin_letter(text),
    }
}

fn language_label(language: Language) -> &'static str {
    match language {
        Language::Any => "any",
        Language::Chinese => "zh",
        Language::English => "en",
    }
}

/// The mode entry point: build the report for the range and, when given, the PR title.
///
/// `Err` is a setup problem (bad revision, missing git history, unknown `--language`): the caller
/// prints it as `crafty_check: <message>` with exit 2. Violations are report errors (exit 1).
pub(crate) fn commit_check(
    root: &Path,
    cfg: Option<&Value>,
    base: Option<&str>,
    head: Option<&str>,
    title: Option<&str>,
    language: Option<&str>,
    conventional: bool,
) -> Result<Report, String> {
    let language = resolve_language(language, cfg)?;
    let head = match head.map(str::trim).filter(|value| !value.is_empty()) {
        Some(revision) => resolve_commit(root, revision)?,
        None => resolve_commit(root, "HEAD")?,
    };
    let base = match base.map(str::trim).filter(|value| !value.is_empty()) {
        Some(revision) => resolve_commit(root, revision)?,
        None => default_base(root, cfg, &head)?,
    };
    let hashes = commit_hashes(root, &base, &head)?;

    let mut report = Report::new();
    report.info_set(
        "language",
        Json::String(language_label(language).to_string()),
    );
    report.info_set(
        "range",
        Json::String(format!("{}..{}", short(&base), short(&head))),
    );
    let mut checked = 0usize;
    let mut exempt = 0usize;
    for sha in &hashes {
        let (author, email, subject) = commit_fields(root, sha)?;
        if let Some(reason) = exemption(&subject, &author, &email) {
            report.info_array("exempt_commits").push(Json::Object(vec![
                ("commit".to_string(), Json::String(short(sha))),
                ("reason".to_string(), Json::String(reason.to_string())),
            ]));
            exempt += 1;
            continue;
        }
        checked += 1;
        if conventional {
            let Some(summary) = conventional_summary(&subject) else {
                report.error(
                    format!("commit:{}", short(sha)),
                    format!(
                        "subject `{subject}` is not a Conventional Commit: keep the type/scope tokens in English (`type(scope): summary`) and write the summary after `: ` (docs/spec/workflow.md, \"Commit subjects and PR titles\")"
                    ),
                );
                continue;
            };
            if !language_ok(language, summary) {
                report.error(
                    format!("commit:{}", short(sha)),
                    format!(
                        "summary `{summary}` is not in the project language ({}): write the summary in the project language after the English type/scope tokens; rewrite this commit's subject (the branch is rebase-only) (docs/spec/workflow.md, \"Commit subjects and PR titles\")",
                        language_label(language)
                    ),
                );
            }
            continue;
        }
        if !language_ok(language, &subject) {
            report.error(
                format!("commit:{}", short(sha)),
                format!(
                    "subject `{subject}` is not in the project language ({}): write the subject in the project language; rewrite this commit's subject (docs/spec/workflow.md, \"Commit subjects and PR titles\")",
                    language_label(language)
                ),
            );
        }
    }
    if let Some(title) = title.map(str::trim).filter(|title| !title.is_empty()) {
        if !language_ok(language, title) {
            report.error(
                "pr-title",
                format!(
                    "the PR title `{title}` is not in the project language ({}): write the title summary in the project language (the type/scope tokens stay English) (docs/spec/workflow.md, \"Commit subjects and PR titles\")",
                    language_label(language)
                ),
            );
        }
    }
    report.info_set("commits_checked", Json::int(checked));
    report.info_set("commits_exempt", Json::int(exempt));
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conventional_subjects_parse() {
        for (subject, summary) in [
            ("feat(sim): 黄金场景", "黄金场景"),
            ("fix: 修复越界", "修复越界"),
            ("chore(framework)!: 提升到 3.3.0", "提升到 3.3.0"),
            (
                "test(sim/core): covers the save roundtrip",
                "covers the save roundtrip",
            ),
            ("ci(a-b_c.d): 多语言 scope", "多语言 scope"),
        ] {
            assert_eq!(conventional_summary(subject), Some(summary), "{subject}");
        }
    }

    #[test]
    fn non_conventional_subjects_are_rejected() {
        for subject in [
            "add a cache",
            "Feat(sim): upper-case type",
            "feat (sim): space before scope",
            "feat(): empty scope",
            "feat(sim):",
            "feat(sim):no space after colon",
            "feat(sim) extra: text",
            "feat(sim):!",
        ] {
            assert_eq!(conventional_summary(subject), None, "{subject}");
        }
    }

    #[test]
    fn language_detection() {
        assert!(has_cjk("提交摘要"));
        assert!(has_cjk("feat: 中文"));
        assert!(!has_cjk("English only"));
        assert!(has_latin_letter("English only"));
        assert!(!has_latin_letter("中文摘要"));
        assert!(language_ok(Language::Chinese, "中文"));
        assert!(!language_ok(Language::Chinese, "English"));
        assert!(language_ok(Language::English, "English"));
        assert!(!language_ok(Language::English, "中文"));
        assert!(language_ok(Language::Any, "anything"));
    }

    #[test]
    fn host_written_messages_are_exempt() {
        assert_eq!(
            exemption("Revert \"feat: x\"", "cailei", "cailei@example.com"),
            Some("git revert subject")
        );
        assert_eq!(
            exemption("Merge branch 'main'", "cailei", "cailei@example.com"),
            Some("merge commit")
        );
        assert_eq!(
            exemption(
                "chore(deps): bump x",
                "dependabot[bot]",
                "49699333+dependabot[bot]@users.noreply.github.com"
            ),
            Some("host automation author")
        );
        assert_eq!(
            exemption(
                "chore(deps): bump x",
                "Renovate Bot",
                "renovate@example.com"
            ),
            Some("host automation author")
        );
        assert_eq!(exemption("feat: ok", "cailei", "cailei@example.com"), None);
    }

    #[test]
    fn language_resolution_uses_the_recorded_business_language() {
        let zh = serde_json::json!({"language": {"business": "zh"}});
        let en = serde_json::json!({"language": {"business": "en"}});
        let none = serde_json::json!({});
        assert_eq!(resolve_language(None, Some(&zh)), Ok(Language::Chinese));
        assert_eq!(resolve_language(None, Some(&en)), Ok(Language::English));
        assert_eq!(resolve_language(None, Some(&none)), Ok(Language::Any));
        assert_eq!(
            resolve_language(Some("en"), Some(&zh)),
            Ok(Language::English)
        );
        assert_eq!(resolve_language(Some("any"), Some(&zh)), Ok(Language::Any));
        assert_eq!(
            resolve_language(Some("project"), Some(&zh)),
            Ok(Language::Chinese)
        );
        assert!(resolve_language(Some("fr"), Some(&zh)).is_err());
    }

    fn run_git(directory: &Path, arguments: &[&str]) {
        let status = Command::new("git")
            .args(arguments)
            .current_dir(directory)
            .status()
            .expect("git is required for this test");
        assert!(status.success(), "git {} failed", arguments.join(" "));
    }

    fn scratch_repository(subject: &str) -> Option<std::path::PathBuf> {
        if Command::new("git")
            .arg("--version")
            .output()
            .map(|output| !output.status.success())
            .unwrap_or(true)
        {
            return None;
        }
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let directory = std::env::temp_dir().join(format!(
            "crafty-check-commit-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir_all(&directory).expect("create scratch repo");
        run_git(&directory, &["init", "-q", "-b", "main"]);
        run_git(&directory, &["config", "user.name", "Test"]);
        run_git(&directory, &["config", "user.email", "test@example.com"]);
        std::fs::write(directory.join("a.txt"), "base\n").expect("write base file");
        run_git(&directory, &["add", "."]);
        run_git(&directory, &["commit", "-q", "-m", "chore: 初始化"]);
        std::fs::write(directory.join("a.txt"), format!("{subject}\n")).expect("write file");
        run_git(&directory, &["add", "."]);
        run_git(&directory, &["commit", "-q", "-m", subject]);
        Some(directory)
    }

    #[test]
    fn a_temp_repository_reports_the_contract() {
        let Some(root) = scratch_repository("feat(sim): 中文摘要") else {
            return;
        };
        let cfg = serde_json::json!({"language": {"business": "zh"}});
        let clean = commit_check(
            &root,
            Some(&cfg),
            Some("HEAD~1"),
            Some("HEAD"),
            Some("sim：中文标题"),
            None,
            true,
        )
        .expect("clean run");
        assert!(clean.ok(), "{:?}", clean.errors);
        assert_eq!(
            clean
                .info
                .iter()
                .find(|(key, _)| key == "commits_checked")
                .map(|(_, value)| value.clone()),
            Some(Json::Int(1))
        );

        let english = scratch_repository("feat(sim): english summary").expect("second repo");
        let report = commit_check(
            &english,
            Some(&cfg),
            Some("HEAD~1"),
            Some("HEAD"),
            Some("feat(sim): english title"),
            None,
            true,
        )
        .expect("run");
        assert!(!report.ok());
        assert_eq!(report.errors.len(), 2, "{:?}", report.errors);
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&english);
    }
}
