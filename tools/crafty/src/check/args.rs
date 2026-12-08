//! `--flag` parsing for `crafty check`, following the Python tool's `argparse` contract.
//!
//! Same option names, defaults, mode choices, long-option abbreviation, `--flag=value` form and
//! error wording as `crafty_check.py`'s parser. The Python program name (`crafty_check.py`) is
//! replaced by `crafty check`; the differential harness compares the `: error:` line after that
//! substitution (the documented divergence in `check::mod`).

use crate::pyjson::py_str_repr;

/// Python `choices=("repo", "pr", "state", "ledger")`, plus the 3.3.0 `commit` mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Repo,
    Pr,
    State,
    Ledger,
    Commit,
}

impl Mode {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "repo" => Some(Mode::Repo),
            "pr" => Some(Mode::Pr),
            "state" => Some(Mode::State),
            "ledger" => Some(Mode::Ledger),
            "commit" => Some(Mode::Commit),
            _ => None,
        }
    }
}

/// The parsed invocation.
#[derive(Debug, Clone)]
pub(crate) struct Args {
    pub mode: Mode,
    pub root: String,
    pub body_file: Option<String>,
    pub changed_files: Option<String>,
    pub report: Option<String>,
    pub baseline: Option<String>,
    pub write_baseline: Option<String>,
    pub json: bool,
    pub quiet: bool,
    pub self_test: bool,
    pub write: bool,
    pub skill_dir: Option<String>,
    pub skill_version: Option<String>,
    pub strict: bool,
    /// `commit` mode: the range (defaults: HEAD, and the merge base of the default branch).
    pub base: Option<String>,
    pub head: Option<String>,
    /// `commit` mode: the PR title to check alongside the commits.
    pub title: Option<String>,
    /// `commit` mode: `project` (default), `zh`, `en` or `any`.
    pub language: Option<String>,
    /// `commit` mode: Conventional Commit shape required (default on; `--no-conventional` off).
    pub conventional: bool,
}

impl Default for Args {
    fn default() -> Self {
        Args {
            mode: Mode::Repo,
            root: ".".to_string(),
            body_file: None,
            changed_files: None,
            report: None,
            baseline: None,
            write_baseline: None,
            json: false,
            quiet: false,
            self_test: false,
            write: false,
            skill_dir: None,
            skill_version: None,
            strict: false,
            base: None,
            head: None,
            title: None,
            language: None,
            conventional: true,
        }
    }
}

#[derive(Debug)]
pub(crate) enum Parsed {
    Help(String),
    /// Boxed: the commit mode's range/title/language fields make `Args` too large for the small
    /// `Help` variant (clippy::large_enum_variant).
    Run(Box<Args>),
}

/// A usage error: argparse prints the usage block and `prog: error: <message>` (exit 2).
#[derive(Debug)]
pub(crate) struct ParseError {
    pub message: String,
}

impl ParseError {
    pub(crate) fn render(&self) -> String {
        format!("{}\ncrafty check: error: {}\n", usage_line(), self.message)
    }
}

fn usage_line() -> String {
    "usage: crafty check [-h] [--root ROOT] [--body-file BODY_FILE]\n\
     \x20                   [--changed-files CHANGED_FILES] [--report REPORT]\n\
     \x20                   [--baseline BASELINE] [--write-baseline WRITE_BASELINE]\n\
     \x20                   [--base BASE] [--head HEAD] [--title TITLE]\n\
     \x20                   [--language LANGUAGE] [--no-conventional] [--json]\n\
     \x20                   [--quiet] [--self-test] [--write] [--skill-dir SKILL_DIR]\n\
     \x20                   [--skill-version SKILL_VERSION] [--strict]\n\
     \x20                   [{repo,pr,state,ledger,commit}]"
        .to_string()
}

fn help_text() -> String {
    format!(
        "{usage}\n\n\
         Drift check for a crafty agent framework.\n\n\
         positional arguments:\n\
         \x20 {{repo,pr,state,ledger,commit}}\n\n\
         options:\n\
         \x20 -h, --help            show this help message and exit\n\
         \x20 --root ROOT           repository root (default: cwd)\n\
         \x20 --body-file BODY_FILE\n\
         \x20                       PR body file for `pr` mode ('-' reads stdin)\n\
         \x20 --changed-files CHANGED_FILES\n\
         \x20                       file listing the PR's changed paths, one per line\n\
         \x20 --report REPORT       JUnit XML report for the ledger mode\n\
         \x20 --baseline BASELINE   repo mode: JSON baseline of known errors; only new\n\
         \x20                       errors fail\n\
         \x20 --write-baseline WRITE_BASELINE\n\
         \x20                       repo mode: write the current errors to this baseline\n\
         \x20                       file and exit 0\n\
         \x20 --base BASE           commit mode: the range start (default: the merge\n\
         \x20                       base of the default branch and --head)\n\
         \x20 --head HEAD           commit mode: the range end (default: HEAD)\n\
         \x20 --title TITLE         commit mode: the PR title to check with the commits\n\
         \x20 --language LANGUAGE   commit mode: `project` (default), `zh`, `en` or `any`\n\
         \x20 --no-conventional     commit mode: do not require the Conventional Commit\n\
         \x20                       shape\n\
         \x20 --json                machine-readable output\n\
         \x20 --quiet               print nothing when clean\n\
         \x20 --self-test           run the built-in fixture test\n\
         \x20 --write               state mode: record the current tree into .crafty.json\n\
         \x20 --skill-dir SKILL_DIR\n\
         \x20                       state mode: the crafty skill directory, for the\n\
         \x20                       contract fingerprint\n\
         \x20 --skill-version SKILL_VERSION\n\
         \x20                       state mode: the skill version to record\n\
         \x20 --strict              state mode: fail when a managed or framework file was\n\
         \x20                       edited\n",
        usage = usage_line()
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OptionKind {
    Help,
    Value,
    Flag,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OptionId {
    Help,
    Root,
    BodyFile,
    ChangedFiles,
    Report,
    Baseline,
    WriteBaseline,
    Json,
    Quiet,
    SelfTest,
    Write,
    SkillDir,
    SkillVersion,
    Strict,
    Base,
    Head,
    Title,
    Language,
    NoConventional,
}

/// The option table in argparse definition order (drives the ambiguity message).
const OPTIONS: [(&str, OptionId, OptionKind); 20] = [
    ("-h", OptionId::Help, OptionKind::Help),
    ("--help", OptionId::Help, OptionKind::Help),
    ("--root", OptionId::Root, OptionKind::Value),
    ("--body-file", OptionId::BodyFile, OptionKind::Value),
    ("--changed-files", OptionId::ChangedFiles, OptionKind::Value),
    ("--report", OptionId::Report, OptionKind::Value),
    ("--baseline", OptionId::Baseline, OptionKind::Value),
    (
        "--write-baseline",
        OptionId::WriteBaseline,
        OptionKind::Value,
    ),
    ("--base", OptionId::Base, OptionKind::Value),
    ("--head", OptionId::Head, OptionKind::Value),
    ("--title", OptionId::Title, OptionKind::Value),
    ("--language", OptionId::Language, OptionKind::Value),
    (
        "--no-conventional",
        OptionId::NoConventional,
        OptionKind::Flag,
    ),
    ("--json", OptionId::Json, OptionKind::Flag),
    ("--quiet", OptionId::Quiet, OptionKind::Flag),
    ("--self-test", OptionId::SelfTest, OptionKind::Flag),
    ("--write", OptionId::Write, OptionKind::Flag),
    ("--skill-dir", OptionId::SkillDir, OptionKind::Value),
    ("--skill-version", OptionId::SkillVersion, OptionKind::Value),
    ("--strict", OptionId::Strict, OptionKind::Flag),
];

fn canonical_name(id: OptionId) -> &'static str {
    match id {
        OptionId::Help => "--help",
        OptionId::Root => "--root",
        OptionId::BodyFile => "--body-file",
        OptionId::ChangedFiles => "--changed-files",
        OptionId::Report => "--report",
        OptionId::Baseline => "--baseline",
        OptionId::WriteBaseline => "--write-baseline",
        OptionId::Json => "--json",
        OptionId::Quiet => "--quiet",
        OptionId::SelfTest => "--self-test",
        OptionId::Write => "--write",
        OptionId::SkillDir => "--skill-dir",
        OptionId::SkillVersion => "--skill-version",
        OptionId::Strict => "--strict",
        OptionId::Base => "--base",
        OptionId::Head => "--head",
        OptionId::Title => "--title",
        OptionId::Language => "--language",
        OptionId::NoConventional => "--no-conventional",
    }
}

/// Resolve a long option token (`--xyz`), allowing argparse's unambiguous abbreviations.
fn resolve_long(token: &str) -> Result<Option<(OptionId, OptionKind)>, ParseError> {
    if let Some((_, id, kind)) = OPTIONS.iter().find(|(name, _, _)| *name == token) {
        return Ok(Some((*id, *kind)));
    }
    let mut matches: Vec<(&str, OptionId, OptionKind)> = OPTIONS
        .iter()
        .filter(|(name, _, _)| name.starts_with(token))
        .map(|(name, id, kind)| (*name, *id, *kind))
        .collect();
    if matches.is_empty() {
        return Ok(None);
    }
    if matches.len() > 1 {
        let names: Vec<String> = matches
            .iter()
            .map(|(name, _, _)| (*name).to_string())
            .collect();
        return Err(ParseError {
            message: format!("ambiguous option: {token} could match {}", names.join(", ")),
        });
    }
    let (_, id, kind) = matches.remove(0);
    Ok(Some((id, kind)))
}

pub(crate) fn parse(arguments: &[String]) -> Result<Parsed, ParseError> {
    let mut args = Args::default();
    let mut mode_given: Option<String> = None;
    let mut unrecognized: Vec<String> = Vec::new();
    let mut index = 0;
    let mut after_terminator = false;
    while index < arguments.len() {
        let token = &arguments[index];
        index += 1;
        if !after_terminator && token == "--" {
            after_terminator = true;
            continue;
        }
        if !after_terminator && token.starts_with("--") && token.len() > 2 {
            let (name, explicit) = match token.split_once('=') {
                Some((name, value)) => (name, Some(value.to_string())),
                None => (token.as_str(), None),
            };
            let Some((id, kind)) = resolve_long(name)? else {
                unrecognized.push(token.clone());
                continue;
            };
            if id == OptionId::Help {
                return Ok(Parsed::Help(help_text()));
            }
            if let Some(value) = explicit {
                match kind {
                    OptionKind::Flag => {
                        return Err(ParseError {
                            message: format!(
                                "argument {}: ignored explicit argument {}",
                                canonical_name(id),
                                py_str_repr(&value)
                            ),
                        });
                    }
                    _ => assign(&mut args, id, Some(value))?,
                }
                continue;
            }
            match kind {
                OptionKind::Flag => assign(&mut args, id, None)?,
                _ => {
                    let Some(value) = next_value(arguments, &mut index) else {
                        return Err(ParseError {
                            message: format!(
                                "argument {}: expected one argument",
                                canonical_name(id)
                            ),
                        });
                    };
                    assign(&mut args, id, Some(value))?;
                }
            }
            continue;
        }
        if !after_terminator && token.starts_with('-') && token.len() > 1 {
            if token == "-h" {
                return Ok(Parsed::Help(help_text()));
            }
            unrecognized.push(token.clone());
            continue;
        }
        // A positional token: the optional `mode` slot, then unrecognised extras.
        if mode_given.is_none() {
            let Some(mode) = Mode::parse(token) else {
                return Err(ParseError {
                    message: format!(
                        "argument mode: invalid choice: {} (choose from 'repo', 'pr', 'state', 'ledger', 'commit')",
                        py_str_repr(token)
                    ),
                });
            };
            mode_given = Some(token.clone());
            args.mode = mode;
        } else {
            unrecognized.push(token.clone());
        }
    }
    if !unrecognized.is_empty() {
        return Err(ParseError {
            message: format!("unrecognized arguments: {}", unrecognized.join(" ")),
        });
    }
    Ok(Parsed::Run(Box::new(args)))
}

fn next_value(arguments: &[String], index: &mut usize) -> Option<String> {
    let candidate = arguments.get(*index)?;
    if candidate.starts_with('-') && candidate != "-" {
        return None;
    }
    *index += 1;
    Some(candidate.clone())
}

fn assign(args: &mut Args, id: OptionId, value: Option<String>) -> Result<(), ParseError> {
    let value = value.unwrap_or_default();
    match id {
        OptionId::Help => unreachable!("help returned before assignment"),
        OptionId::Root => args.root = value,
        OptionId::BodyFile => args.body_file = Some(value),
        OptionId::ChangedFiles => args.changed_files = Some(value),
        OptionId::Report => args.report = Some(value),
        OptionId::Baseline => args.baseline = Some(value),
        OptionId::WriteBaseline => args.write_baseline = Some(value),
        OptionId::Json => args.json = true,
        OptionId::Quiet => args.quiet = true,
        OptionId::SelfTest => args.self_test = true,
        OptionId::Write => args.write = true,
        OptionId::SkillDir => args.skill_dir = Some(value),
        OptionId::SkillVersion => args.skill_version = Some(value),
        OptionId::Strict => args.strict = true,
        OptionId::Base => args.base = Some(value),
        OptionId::Head => args.head = Some(value),
        OptionId::Title => args.title = Some(value),
        OptionId::Language => args.language = Some(value),
        OptionId::NoConventional => args.conventional = false,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_args(arguments: &[&str]) -> Result<Parsed, ParseError> {
        parse(
            &arguments
                .iter()
                .map(|argument| (*argument).to_string())
                .collect::<Vec<_>>(),
        )
    }

    #[test]
    fn defaults_and_modes_match_argparse() {
        let Parsed::Run(args) = parse_args(&[]).expect("defaults") else {
            panic!("expected run");
        };
        assert_eq!(args.mode, Mode::Repo);
        assert_eq!(args.root, ".");
        assert!(
            args.conventional,
            "the Conventional Commit shape is required by default"
        );
        let Parsed::Run(args) = parse_args(&["--root", "x", "state", "--write"]).expect("state")
        else {
            panic!("expected run");
        };
        assert_eq!(args.mode, Mode::State);
        assert_eq!(args.root, "x");
        assert!(args.write);
        let Parsed::Run(args) = parse_args(&["--roo=x", "--js"]).expect("abbreviated flags") else {
            panic!("expected run");
        };
        assert_eq!(args.root, "x");
        assert!(args.json);
    }

    #[test]
    fn commit_mode_parses_its_range_title_and_language() {
        let Parsed::Run(args) = parse_args(&[
            "commit",
            "--base",
            "origin/main",
            "--head",
            "HEAD",
            "--title",
            "sim：读档后首 tick 不再双重推进（#123）",
            "--language",
            "project",
            "--no-conventional",
        ])
        .expect("commit mode") else {
            panic!("expected run");
        };
        assert_eq!(args.mode, Mode::Commit);
        assert_eq!(args.base.as_deref(), Some("origin/main"));
        assert_eq!(args.head.as_deref(), Some("HEAD"));
        assert_eq!(
            args.title.as_deref(),
            Some("sim：读档后首 tick 不再双重推进（#123）")
        );
        assert_eq!(args.language.as_deref(), Some("project"));
        assert!(!args.conventional);
    }

    #[test]
    fn help_flags_exit_the_parser() {
        for token in ["-h", "--help"] {
            assert!(matches!(
                parse_args(&[token]).expect("help"),
                Parsed::Help(_)
            ));
        }
        assert!(matches!(
            parse_args(&["repo", "--help"]).expect("help"),
            Parsed::Help(_)
        ));
        // `--h` is now ambiguous between --help and --head (argparse reports it).
        assert_eq!(
            parse_args(&["--h"])
                .expect_err("ambiguous help prefix")
                .message,
            "ambiguous option: --h could match --help, --head"
        );
    }

    #[test]
    fn usage_errors_match_python_wording() {
        let error = parse_args(&["--bad"]).expect_err("unknown");
        assert_eq!(error.message, "unrecognized arguments: --bad");
        let error = parse_args(&["x"]).expect_err("invalid mode");
        assert_eq!(
            error.message,
            "argument mode: invalid choice: 'x' (choose from 'repo', 'pr', 'state', 'ledger', 'commit')"
        );
        let error = parse_args(&["repo", "extra"]).expect_err("extra");
        assert_eq!(error.message, "unrecognized arguments: extra");
        let error = parse_args(&["--root"]).expect_err("missing value");
        assert_eq!(error.message, "argument --root: expected one argument");
        let error = parse_args(&["--json=1"]).expect_err("explicit flag value");
        assert_eq!(
            error.message,
            "argument --json: ignored explicit argument '1'"
        );
        let error = parse_args(&["--s"]).expect_err("ambiguous");
        assert_eq!(
            error.message,
            "ambiguous option: --s could match --self-test, --skill-dir, --skill-version, --strict"
        );
        let error = parse_args(&["--write-b"]).expect_err("prefix value missing");
        assert_eq!(
            error.message,
            "argument --write-baseline: expected one argument"
        );
        let error = parse_args(&["--root", "--json"]).expect_err("option-like value");
        assert_eq!(error.message, "argument --root: expected one argument");
        let Parsed::Run(args) = parse_args(&["--root", "-"]).expect("single dash is a value")
        else {
            panic!("expected run");
        };
        assert_eq!(args.root, "-");
        let Parsed::Run(args) = parse_args(&["--root="]).expect("empty value") else {
            panic!("expected run");
        };
        assert_eq!(args.root, "");
        let Parsed::Run(args) = parse_args(&["--", "repo"]).expect("terminator") else {
            panic!("expected run");
        };
        assert_eq!(args.mode, Mode::Repo);
        assert!(matches!(
            parse_args(&["--self-test", "extra"]).expect_err("invalid mode"),
            ParseError { .. }
        ));
    }

    #[test]
    fn rendered_usage_has_the_argparse_shape() {
        let error = parse_args(&["--bad"]).expect_err("unknown");
        let rendered = error.render();
        assert!(rendered.starts_with("usage: crafty check "));
        assert!(rendered.ends_with("crafty check: error: unrecognized arguments: --bad\n"));
    }
}
