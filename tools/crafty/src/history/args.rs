//! `--flag` parsing for `crafty history`, following `check_pr_history.py`'s `argparse` contract.
//!
//! Same option names, defaults and required set as the Python tool; the program name in the usage /
//! help text is `crafty history` instead of `check_pr_history.py` (documented in `history::mod`).
//! The Python tool calls `parser.error("--base and --head are required")` when the SHA options are
//! missing, so that message keeps argparse's usage-block shape.

use crate::argparse::{
    ambiguous_message, expected_one_argument, ignored_explicit_argument, is_value, resolve,
    split_long, unrecognized, ParseError, Resolution,
};

#[derive(Debug, Clone)]
pub(crate) struct Args {
    pub base: Option<String>,
    pub head: Option<String>,
    pub base_ref: String,
    pub body_file: Option<String>,
    pub default_tip: String,
    pub root: String,
    pub self_test: bool,
}

impl Default for Args {
    fn default() -> Self {
        Args {
            base: None,
            head: None,
            base_ref: String::new(),
            body_file: None,
            default_tip: String::new(),
            root: ".".to_string(),
            self_test: false,
        }
    }
}

#[derive(Debug)]
pub(crate) enum Parsed {
    Help(String),
    Run(Args),
}

pub(crate) const MAIN_USAGE: &str = "\
usage: crafty history [-h] [--base BASE] [--head HEAD] [--base-ref BASE_REF]
                      [--body-file BODY_FILE] [--default-tip DEFAULT_TIP]
                      [--root ROOT] [--self-test]
";

const MAIN_HELP: &str = "\
usage: crafty history [-h] [--base BASE] [--head HEAD] [--base-ref BASE_REF]
                      [--body-file BODY_FILE] [--default-tip DEFAULT_TIP]
                      [--root ROOT] [--self-test]

Enforce the branch-topology contract for a pull request.

A PR branch forks from the default branch and synchronises with it by rebase; it never merges another
branch (the default branch or another feature branch) into itself. A dependent PR may target its
parent branch temporarily and declares ``Stacked on #N`` in the PR body.

options:
  -h, --help            show this help message and exit
  --base BASE           the PR base commit SHA
  --head HEAD           the PR head commit SHA
  --base-ref BASE_REF   the PR base branch name
  --body-file BODY_FILE
                        file holding the PR body (for `Stacked on #N`)
  --default-tip DEFAULT_TIP
                        tip SHA of the default branch (defaults to origin/<default-branch>)
  --root ROOT           repository root (default: current directory)
  --self-test           run the offline self-test
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flag {
    Help,
    Base,
    Head,
    BaseRef,
    BodyFile,
    DefaultTip,
    Root,
    SelfTest,
}

const FLAGS: [(&str, Flag); 8] = [
    ("--help", Flag::Help),
    ("--base", Flag::Base),
    ("--head", Flag::Head),
    ("--base-ref", Flag::BaseRef),
    ("--body-file", Flag::BodyFile),
    ("--default-tip", Flag::DefaultTip),
    ("--root", Flag::Root),
    ("--self-test", Flag::SelfTest),
];

fn error(message: String) -> ParseError {
    ParseError {
        usage: MAIN_USAGE,
        program: "crafty history".to_string(),
        message,
    }
}

fn take_value(
    canonical: &'static str,
    inline: Option<&str>,
    arguments: &[String],
    index: &mut usize,
) -> Result<String, ParseError> {
    match inline {
        Some(value) => Ok(value.to_string()),
        None => {
            let Some(candidate) = arguments.get(*index) else {
                return Err(error(expected_one_argument(canonical)));
            };
            if !is_value(candidate) {
                return Err(error(expected_one_argument(canonical)));
            }
            *index += 1;
            Ok(candidate.clone())
        }
    }
}

pub(crate) fn parse_args(arguments: &[String]) -> Result<Parsed, ParseError> {
    let mut args = Args::default();
    let mut extras: Vec<String> = Vec::new();
    let mut index = 0;
    while index < arguments.len() {
        let token = &arguments[index];
        index += 1;
        if token == "-h" || token == "--help" {
            return Ok(Parsed::Help(MAIN_HELP.to_string()));
        }
        if token == "--" {
            extras.push(token.clone());
            extras.extend(arguments[index..].iter().cloned());
            index = arguments.len();
            continue;
        }
        if !token.starts_with("--") {
            extras.push(token.clone());
            continue;
        }
        let (name, inline) = split_long(token);
        let (flag, canonical) = match resolve(&FLAGS, name) {
            Resolution::Known(flag, canonical) => (flag, canonical),
            Resolution::Unknown => {
                extras.push(token.clone());
                continue;
            }
            Resolution::Ambiguous => {
                return Err(error(ambiguous_message(name, &FLAGS)));
            }
        };
        match flag {
            Flag::Help => {
                if let Some(value) = inline {
                    return Err(error(ignored_explicit_argument(canonical, value)));
                }
                return Ok(Parsed::Help(MAIN_HELP.to_string()));
            }
            Flag::SelfTest => {
                if let Some(value) = inline {
                    return Err(error(ignored_explicit_argument(canonical, value)));
                }
                args.self_test = true;
            }
            Flag::Base => args.base = Some(take_value(canonical, inline, arguments, &mut index)?),
            Flag::Head => args.head = Some(take_value(canonical, inline, arguments, &mut index)?),
            Flag::BaseRef => {
                args.base_ref = take_value(canonical, inline, arguments, &mut index)?;
            }
            Flag::BodyFile => {
                args.body_file = Some(take_value(canonical, inline, arguments, &mut index)?);
            }
            Flag::DefaultTip => {
                args.default_tip = take_value(canonical, inline, arguments, &mut index)?;
            }
            Flag::Root => args.root = take_value(canonical, inline, arguments, &mut index)?,
        }
    }
    if let Some(message) = unrecognized(&extras) {
        return Err(error(message));
    }
    Ok(Parsed::Run(args))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(arguments: &[&str]) -> Result<Parsed, String> {
        let arguments: Vec<String> = arguments
            .iter()
            .map(|argument| (*argument).to_string())
            .collect();
        parse_args(&arguments).map_err(|error| error.stderr())
    }

    #[test]
    fn parses_history_options_with_python_defaults() {
        let Parsed::Run(parsed) = parse(&["--base", "a", "--head", "b"]).expect("parses") else {
            panic!("expected run");
        };
        assert_eq!(parsed.base.as_deref(), Some("a"));
        assert_eq!(parsed.head.as_deref(), Some("b"));
        assert_eq!(parsed.base_ref, "");
        assert_eq!(parsed.body_file, None);
        assert_eq!(parsed.default_tip, "");
        assert_eq!(parsed.root, ".");
        assert!(!parsed.self_test);
        let Parsed::Run(parsed) = parse(&[
            "--base=a",
            "--head=b",
            "--base-ref",
            "release",
            "--body-file=body.md",
            "--default-tip=tip",
            "--root=/tmp/repo",
        ])
        .expect("parses") else {
            panic!("expected run");
        };
        assert_eq!(parsed.base_ref, "release");
        assert_eq!(parsed.body_file.as_deref(), Some("body.md"));
        assert_eq!(parsed.default_tip, "tip");
        assert_eq!(parsed.root, "/tmp/repo");
    }

    #[test]
    fn usage_errors_match_argparse() {
        let failure = parse(&["--bad"]).expect_err("unknown");
        assert!(failure.ends_with("crafty history: error: unrecognized arguments: --bad\n"));
        let failure = parse(&["--base"]).expect_err("missing value");
        assert!(
            failure.ends_with("crafty history: error: argument --base: expected one argument\n")
        );
        let failure = parse(&["--b", "x"]).expect_err("ambiguous");
        assert!(failure.ends_with(
            "crafty history: error: ambiguous option: --b could match --base, --base-ref, --body-file\n"
        ));
        let failure = parse(&["--self-test=yes"]).expect_err("explicit");
        assert!(failure.ends_with(
            "crafty history: error: argument --self-test: ignored explicit argument 'yes'\n"
        ));
    }

    #[test]
    fn help_is_printed_for_h() {
        let Parsed::Help(text) = parse(&["-h"]).expect("help") else {
            panic!("expected help");
        };
        assert!(text.starts_with("usage: crafty history"));
        assert!(text.contains("--body-file BODY_FILE"));
    }
}
